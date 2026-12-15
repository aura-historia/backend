//! What a crawl visits besides the links it finds from its root, and what it leaves unvisited
//! (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
//!
//! Link discovery from the root stays the authority on what a shop lists. Seeds, the URLs an
//! earlier cut-short crawl left unvisited, only extend it: they are fetched, filtered and stored
//! like found links, within the same crawl budget. A frontier larger than one batch of seeds is
//! kept, not dropped: its pages are seeded before the query variants of pages, the oldest first,
//! the rest in later batches while the crawl has budget, and what it does not reach is carried
//! over to a later crawl.

use regex::{Regex, RegexSet};
use serde::{Deserialize, Serialize};
use spider::CaseInsensitiveString;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use url::Url;

use super::link_path::is_followed_path;
use super::robots::CrawlRobots;
use super::url_shape::{ShapeYields, url_shape};
use super::website_spider::{CrawlBudgetScale, CrawlPace};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::utils::url::CrawledUrl;

mod found_links;
#[cfg(test)]
mod test_support;

pub(super) use found_links::FoundLinks;
pub use found_links::FrontierYieldCounts;

/// Most URLs one batch of a crawl hands Spider as seeds. Spider keeps at most 25,000 seed links
/// in memory.
pub const MAX_SEED_URLS: usize = 20_000;

/// Most URLs one batch of the [unproductive tier](FrontierPriority::Unproductive) holds. A crawl
/// rarely finishes the tier, so the pages of other shapes its pages link are visited after the
/// batch that found them, before the rest of the tier.
const MAX_UNPRODUCTIVE_BATCH_URLS: usize = 100;

/// Most URLs a crawl leaves for the next ones, which bounds a ListingSource's stored frontier: a
/// crawl seeds them in batches of at most [`MAX_SEED_URLS`] by [priority](FrontierPriority).
pub const MAX_FRONTIER_URLS: usize = 100_000;

/// Most distinct links one crawl remembers having found, which bounds the frontier it can
/// compute, and most distinct links beyond them it counts as unrecorded.
const MAX_FOUND_LINKS: usize = 200_000;

/// Which crawl of its schedule a ListingSource runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CrawlKind {
    /// Discovers the whole shop: every page the crawl reaches is fetched, and its last full crawl
    /// is recorded when nothing is left unvisited.
    #[default]
    Full,
    /// Rediscovers new product URLs between full crawls: listing and category pages are fetched
    /// again, product pages the ListingSource already stores are not.
    Incremental,
}

impl CrawlKind {
    /// Stable label for logs; not persisted.
    pub const fn as_str(self) -> &'static str {
        match self {
            CrawlKind::Full => "full",
            CrawlKind::Incremental => "incremental",
        }
    }
}

impl std::fmt::Display for CrawlKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a crawl starts from besides its root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrawlSeeds {
    /// URLs the ListingSource's previous crawls found or were seeded with but did not visit, the
    /// longest-waiting first.
    pub frontier: Vec<Url>,
    /// URLs the crawl does not fetch: the product URLs an incremental crawl already knows.
    pub known: Vec<Url>,
    /// URLs the crawl does not fetch either, as the crawler retired them as duplicates of
    /// another; unlike `known`, never counted as product pages the crawl found linked.
    pub retired: Vec<Url>,
    /// Whether `known` holds the product pages the ListingSource stores, as it does for a crawl
    /// that skips them. Only such a crawl can tell a new product page from a stored one, so only
    /// it judges what the pages of each URL shape lead to.
    pub knows_stored_products: bool,
    /// What the pages of each URL shape led the ListingSource's earlier crawls to: the URLs of an
    /// [unproductive](ShapeYields::is_unproductive) shape are visited after every other one.
    pub shape_yields: ShapeYields,
}

/// One crawl of a ListingSource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrawlRequest {
    pub crawl_root_url: String,
    /// Which crawl of its schedule the ListingSource runs; it bounds how long a crawl with seeds
    /// walks from the root before it turns to them.
    pub kind: CrawlKind,
    pub pace: CrawlPace,
    pub budget: CrawlBudgetScale,
    pub seeds: CrawlSeeds,
    /// The ListingSource's product URL pattern: the pages its sitemaps list that the pattern
    /// takes are stored without a fetch, and the crawl does not fetch them
    /// (`docs/crawler/networking.md#sitemaps`).
    pub product_pattern: Option<ProductUrlPattern>,
}

impl CrawlRequest {
    /// A crawl from the root alone, as the first crawl of a ListingSource runs.
    pub fn from_root(crawl_root_url: impl Into<String>, pace: CrawlPace) -> Self {
        Self {
            crawl_root_url: crawl_root_url.into(),
            kind: CrawlKind::Full,
            pace,
            budget: CrawlBudgetScale::STANDARD,
            seeds: CrawlSeeds::default(),
            product_pattern: None,
        }
    }
}

/// What an ended crawl left for the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrawlDiscovery {
    /// URLs the crawl carried over, found or was seeded with but did not visit, at most
    /// [`MAX_FRONTIER_URLS`], by [priority](FrontierPriority): within one, the frontier it was
    /// given first, then what it found.
    pub frontier: Vec<Url>,
    /// Unvisited URLs beyond [`MAX_FRONTIER_URLS`] that the crawl found and could not keep.
    pub dropped: usize,
    /// Distinct links the crawl found beyond the most it remembers, which its frontier lacks
    /// unless Spider visited them, counted up to that bound again.
    pub unrecorded: usize,
    /// Of `unrecorded`, the links not of an [unproductive](FrontierPriority::Unproductive) URL
    /// shape, which a complete crawl would not set aside: they keep the crawl from counting as
    /// complete. Once the crawl cannot count further links, one more stands for those of them not
    /// of an unproductive shape.
    pub unrecorded_productive: usize,
    /// Of `frontier`, the URLs of [unproductive](FrontierPriority::Unproductive) URL shapes,
    /// which come last.
    pub unproductive: usize,
    /// URLs of unproductive shapes a complete crawl left unvisited and did not carry over
    /// ([`Self::set_aside_unproductive`]).
    pub set_aside: usize,
    /// The pages the crawl judged that it visited from the URLs of unproductive shapes, after
    /// every other URL: none of them led to a new product page often enough to keep its shape's
    /// URLs ahead.
    pub demoted_pages_judged: usize,
    /// Of `unproductive`, the URLs of shapes the crawl [confirmed](ShapeYields::confirms_unproductive)
    /// unproductive itself, by the pages it visited from such URLs: earlier crawls may have judged
    /// a shape by other pages than the ones this crawl carries.
    pub confirmed_unproductive: usize,
    /// What the pages this crawl visited from its frontier led to, by URL shape, when it could
    /// tell a new product page ([`CrawlSeeds::knows_stored_products`]); added to the
    /// ListingSource's yields.
    pub shape_yields: ShapeYields,
}

impl CrawlDiscovery {
    /// Whether the crawl left URLs unvisited besides those of unproductive shapes.
    pub fn has_productive_urls_left(&self) -> bool {
        self.frontier.len() > self.unproductive
    }

    /// Whether everything the crawl left unvisited is of unproductive shapes, and it knows so:
    /// it remembered every link it found of another shape, and found each of those shapes
    /// unproductive itself ([`Self::confirmed_unproductive`]).
    pub fn left_only_unproductive_urls(&self) -> bool {
        self.unproductive > 0
            && !self.has_productive_urls_left()
            && self.unrecorded_productive == 0
            && self.confirmed_unproductive == self.unproductive
    }

    /// Whether the crawl found more links than its frontier keeps that a next crawl would visit:
    /// one that completed, setting aside the URLs of unproductive shapes, lost only such URLs,
    /// which come last and are dropped first.
    pub fn lost_links_to_carry_over(&self) -> bool {
        self.set_aside == 0 && (self.dropped > 0 || self.unrecorded > 0)
    }

    /// Drops the URLs of unproductive shapes from the frontier of a crawl that completed: like the
    /// pages a sitemap lists, they are visited with the time a crawl has left and never keep it
    /// from completing, and a full crawl that leaves no frontier fetches the shop's product
    /// pages again, so their removal is noticed.
    pub fn set_aside_unproductive(&mut self) {
        let kept = self.frontier.len() - self.unproductive;
        self.frontier.truncate(kept);
        self.set_aside += self.unproductive;
        self.unproductive = 0;
        self.confirmed_unproductive = 0;
    }
}

/// The frontier figures of one spider run, which its logs carry so an operator can tell from one
/// continuation to the next whether a large shop's frontier shrinks, and which the scheduler reads
/// to tell a shop too large for one crawl.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontierProgress {
    /// The stored frontier the crawl continued.
    pub carried: usize,
    /// Of `carried`, the URLs beyond the crawl's first batch of seeds, which it seeds in later
    /// batches only while it has time and pages left.
    pub deferred: usize,
    /// The URLs the crawl left unvisited for the next one; `None` when the crawl could not tell,
    /// in which case the previously stored frontier is kept.
    pub left: Option<usize>,
    /// Unvisited URLs beyond [`MAX_FRONTIER_URLS`] the crawl could not keep.
    pub dropped: usize,
    /// Distinct links the crawl found beyond the most it remembers, which the frontier may lack.
    pub unrecorded: usize,
    /// Of `left`, the URLs of unproductive URL shapes.
    pub unproductive: usize,
    /// URLs of unproductive URL shapes the crawl completed without and did not carry over.
    pub set_aside: usize,
    /// The pages the crawl judged that it visited from URLs of unproductive URL shapes
    /// ([`CrawlDiscovery::demoted_pages_judged`]).
    pub demoted_pages_judged: usize,
}

impl FrontierProgress {
    /// The figures of a crawl that continued `seeded` URLs in its first batch of seeds and
    /// `deferred` beyond it, and left `discovery`, or could not tell its frontier.
    pub fn after(seeded: usize, deferred: usize, discovery: Option<&CrawlDiscovery>) -> Self {
        Self {
            carried: seeded + deferred,
            deferred,
            left: discovery.map(|discovery| discovery.frontier.len()),
            dropped: discovery.map_or(0, |discovery| discovery.dropped),
            unrecorded: discovery.map_or(0, |discovery| discovery.unrecorded),
            unproductive: discovery.map_or(0, |discovery| discovery.unproductive),
            set_aside: discovery.map_or(0, |discovery| discovery.set_aside),
            demoted_pages_judged: discovery.map_or(0, |discovery| discovery.demoted_pages_judged),
        }
    }

    /// Whether the crawl left URLs unvisited.
    pub fn has_urls_left(&self) -> bool {
        self.left.is_some_and(|left| left > 0)
    }
}

/// The links Spider follows, in the spelling it requests them: on the crawl root's host alone
/// (its host whitelist), under the root's scheme, in the spelling the crawler stores, refused
/// by neither the URL blacklist nor Spider's deny list, and with a [path](is_followed_path) that
/// neither nests itself nor goes deeper than the library follows. A link Spider would not request
/// can never be visited, so it must never be carried over.
pub(super) struct FollowRules {
    root: Url,
    host_whitelist: Regex,
    deny_list: Arc<RegexSet>,
}

impl FollowRules {
    pub(super) fn new(root: Url, host_whitelist: Regex, deny_list: Arc<RegexSet>) -> Self {
        Self {
            root,
            host_whitelist,
            deny_list,
        }
    }

    /// `url` as Spider requests it, when Spider follows it. Spider moves every link it finds
    /// to the root's scheme.
    pub(super) fn followed(&self, mut url: Url) -> Option<CrawledUrl> {
        if matches!(url.scheme(), "http" | "https") && url.scheme() != self.root.scheme() {
            url.set_scheme(self.root.scheme()).ok()?;
        }
        let stored = CrawledUrl::new(url);
        let spelling = stored.as_url().as_str();
        let followed = self.host_whitelist.is_match(spelling)
            && !stored.is_blacklisted()
            && !self.deny_list.is_match(spelling)
            && is_followed_path(stored.as_url());
        followed.then_some(stored)
    }
}

/// How early a crawl visits an unvisited URL. Shops link each listing page under many query
/// variants (sort orders, page sizes, views, filters) that combine on every further page, so a
/// large shop's frontier is mostly such variants of pages it already lists; visited in the order
/// they were found, they take a crawl's pages and every new product page waits behind them
/// (`docs/crawler/scheduling-and-retries.md#frontier-priority`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FrontierPriority {
    /// A URL without a query string, or one the ListingSource's product pattern takes.
    Page,
    /// A URL with this many query parameters, which the product pattern does not take: one
    /// parameter, such as a page number, is visited before two, which combine others.
    QueryVariant(usize),
    /// A URL the product pattern does not take whose [shape](url_shape) the ListingSource's
    /// crawls found unproductive: its pages led to no new product page, as a crawler trap's
    /// do. It is visited only once nothing else is left, and a crawl that leaves only such URLs
    /// is complete (`docs/crawler/scheduling-and-retries.md#unproductive-url-shapes`).
    Unproductive,
}

/// A URL in the spelling Spider requests it, with its priority, judged once.
type RankedUrl = (FrontierPriority, String);

/// The order in which a crawl visits the URLs it left unvisited and which of them it keeps.
#[derive(Debug, Clone, Default)]
pub(super) struct FrontierOrder {
    product_pattern: Option<ProductUrlPattern>,
    /// What the pages of each URL shape led the ListingSource's earlier crawls to.
    shape_yields: ShapeYields,
    /// Whether any of those shapes is unproductive, so a found link's shape is worth computing.
    demotes_shapes: bool,
}

impl FrontierOrder {
    pub(super) fn new(
        product_pattern: Option<ProductUrlPattern>,
        shape_yields: ShapeYields,
    ) -> Self {
        Self {
            demotes_shapes: shape_yields.unproductive_count() > 0,
            product_pattern,
            shape_yields,
        }
    }

    /// The priority of `url`, in the spelling Spider requests it ([`Self::judge`]).
    fn priority(&self, url: &str) -> FrontierPriority {
        self.judge(url, false).priority
    }

    /// The priority of `url`, in the spelling Spider requests it, and, when the crawl is
    /// `judging` pages by the product pages they lead to, whether the product pattern takes it;
    /// otherwise the pattern is matched only where it decides the priority. A URL that does not
    /// parse is never followed and goes after every query variant. Without a product pattern no
    /// page can be told to lead to a product page, so no shape is unproductive.
    fn judge(&self, url: &str, judging: bool) -> JudgedLink {
        let Ok(url) = Url::parse(url) else {
            return JudgedLink::other(FrontierPriority::QueryVariant(usize::MAX));
        };
        let has_query = url.query().is_some_and(|query| !query.is_empty());
        if (judging || self.demotes_shapes || has_query) && self.takes_product(&url) {
            return JudgedLink {
                priority: FrontierPriority::Page,
                product: true,
            };
        }
        if self.demotes_shapes
            && self.product_pattern.is_some()
            && self.shape_yields.is_unproductive(&url_shape(&url))
        {
            return JudgedLink::other(FrontierPriority::Unproductive);
        }
        JudgedLink::other(query_priority(&url))
    }

    /// Whether the ListingSource's product pattern takes `url`.
    fn takes_product(&self, url: &Url) -> bool {
        self.product_pattern
            .as_ref()
            .is_some_and(|pattern| CrawledUrl::new(url.clone()).matches_pattern(pattern))
    }

    /// `urls` with their priority, by priority, each priority in the order given.
    fn ranked(&self, urls: Vec<String>) -> Vec<RankedUrl> {
        let mut ranked: Vec<RankedUrl> = urls
            .into_iter()
            .map(|url| (self.priority(&url), url))
            .collect();
        sort_by_priority(&mut ranked);
        ranked
    }
}

/// The priority of `url`, which the product pattern does not take, by its query alone: a page
/// without one, otherwise a variant by its number of parameters.
fn query_priority(url: &Url) -> FrontierPriority {
    match url.query().filter(|query| !query.is_empty()) {
        None => FrontierPriority::Page,
        Some(_) => FrontierPriority::QueryVariant(url.query_pairs().count()),
    }
}

/// A found link's priority and whether the product pattern takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JudgedLink {
    priority: FrontierPriority,
    product: bool,
}

impl JudgedLink {
    const fn other(priority: FrontierPriority) -> Self {
        Self {
            priority,
            product: false,
        }
    }
}

/// Sorts `urls` by priority, keeping their order within one.
fn sort_by_priority(urls: &mut [RankedUrl]) {
    urls.sort_by_key(|(priority, _)| *priority);
}

/// The next batch of seeds with its priority: at most `limit` of the `candidates` of the highest
/// priority among them, in their order. Spider visits a batch in no order of its own, so a batch
/// that mixed priorities would spend the crawl on query variants as much as on pages; one
/// priority per batch visits each before the next. A batch of the unproductive tier holds at most
/// [`MAX_UNPRODUCTIVE_BATCH_URLS`]: while the crawl has not confirmed each of the tier's shapes
/// unproductive by its `judged` pages, only URLs of those it has not, [shared among those
/// shapes](interleave_by_shape), then the others in their order. A crawl that leaves the tier completes only once it
/// [confirmed](ShapeYields::confirms_unproductive) each of its shapes, so the pages it visits from
/// the tier go to every shape it has yet to confirm, not to the busiest one, and a shape it finds
/// late, such as a pagination whose pages each link only the next, waits for no batch of the shapes
/// it confirmed. A shape the crawl cannot confirm, such as one whose pages lead to new products,
/// so keeps the tier's batches small until the crawl ends, carrying its URLs over.
fn next_batch(
    candidates: Vec<RankedUrl>,
    limit: usize,
    judged: impl FnOnce() -> ShapeYields,
) -> Option<(FrontierPriority, Vec<String>)> {
    let highest = candidates.iter().map(|(priority, _)| *priority).min()?;
    let limit = batch_limit(highest, limit);
    let of_highest = candidates
        .into_iter()
        .filter(|(priority, _)| *priority == highest)
        .map(|(_, url)| url);
    let batch = match highest {
        FrontierPriority::Page | FrontierPriority::QueryVariant(_) => {
            of_highest.take(limit).collect()
        }
        FrontierPriority::Unproductive => {
            let judged = judged();
            let shaped: Vec<ShapedUrl> = of_highest
                .map(|url| {
                    let shape =
                        Url::parse(&url).map_or_else(|_| String::new(), |url| url_shape(&url));
                    (shape, url)
                })
                .collect();
            let shapes = distinct_shapes(shaped.iter().map(|(shape, _)| shape.as_str()));
            let (confirmed, unconfirmed): (Vec<ShapedUrl>, Vec<ShapedUrl>) = shaped
                .into_iter()
                .partition(|(shape, _)| judged.confirms_unproductive(shape, shapes));
            if unconfirmed.is_empty() {
                confirmed
                    .into_iter()
                    .map(|(_, url)| url)
                    .take(limit)
                    .collect()
            } else {
                interleave_by_shape(unconfirmed, |shape| judged.judged_pages(shape))
                    .take(limit)
                    .collect()
            }
        }
    };
    Some((highest, batch))
}

/// A URL's [shape](url_shape) and the URL; a URL that does not parse has the empty shape.
type ShapedUrl = (String, String);

/// How many distinct shapes `shapes` holds.
pub(super) fn distinct_shapes<'a>(shapes: impl IntoIterator<Item = &'a str>) -> usize {
    shapes.into_iter().collect::<HashSet<_>>().len()
}

/// The `urls`, each with its shape, one of each shape in turn, each shape's in their order, the
/// shapes with the fewest `judged_pages` first: a batch of them gives each shape an equal share,
/// however many URLs a busier one has, and one that holds fewer URLs than there are shapes goes to
/// the shapes the crawl has judged least, not to the same ones each time.
fn interleave_by_shape(
    urls: Vec<ShapedUrl>,
    judged_pages: impl Fn(&str) -> u32,
) -> impl Iterator<Item = String> {
    let mut shapes: Vec<(String, VecDeque<String>)> = Vec::new();
    let mut shape_index: HashMap<String, usize> = HashMap::new();
    for (shape, url) in urls {
        let index = *shape_index.entry(shape.clone()).or_insert_with(|| {
            shapes.push((shape, VecDeque::new()));
            shapes.len() - 1
        });
        shapes[index].1.push_back(url);
    }
    shapes.sort_by_cached_key(|(shape, _)| judged_pages(shape));
    let mut shapes: Vec<VecDeque<String>> = shapes.into_iter().map(|(_, urls)| urls).collect();
    let mut next = 0;
    std::iter::from_fn(move || {
        while !shapes.is_empty() {
            next %= shapes.len();
            if let Some(url) = shapes[next].pop_front() {
                next += 1;
                return Some(url);
            }
            shapes.remove(next);
        }
        None
    })
}

/// Most URLs of `priority` one batch holds, within `limit`.
fn batch_limit(priority: FrontierPriority, limit: usize) -> usize {
    match priority {
        FrontierPriority::Page | FrontierPriority::QueryVariant(_) => limit,
        FrontierPriority::Unproductive => limit.min(MAX_UNPRODUCTIVE_BATCH_URLS),
    }
}

/// The stored frontier a crawl continues, in the spelling Spider requests it, by
/// [priority](FrontierPriority) and within one the longest-waiting first.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FrontierSeeds {
    ranked: Vec<RankedUrl>,
    /// How many of `ranked` the crawl's first batch of seeds holds.
    first_batch: usize,
}

impl FrontierSeeds {
    /// `frontier`, longest-waiting first, whose first batch of seeds holds at most `seed_limit`
    /// ([of the unproductive tier](batch_limit) fewer).
    fn split(frontier: Vec<String>, order: &FrontierOrder, seed_limit: usize) -> Self {
        let ranked = order.ranked(frontier);
        let first_batch = ranked.first().map_or(0, |(highest, _)| {
            ranked
                .iter()
                .take(batch_limit(*highest, seed_limit))
                .take_while(|(priority, _)| priority == highest)
                .count()
        });
        Self {
            ranked,
            first_batch,
        }
    }

    /// The longest-waiting URLs of the highest priority, as many as the crawl's first batch of
    /// seeds holds. A batch of the unproductive tier [shares its URLs among their
    /// shapes](interleave_by_shape), so it may hold other URLs of the tier, never more.
    pub(super) fn seeded(&self) -> impl ExactSizeIterator<Item = &String> {
        self.ranked[..self.first_batch].iter().map(|(_, url)| url)
    }

    /// How many URLs lie beyond the first batch, seeded in later batches while the crawl has
    /// budget and carried over to the next crawl when it does not reach them.
    pub(super) fn deferred_count(&self) -> usize {
        self.ranked.len() - self.first_batch
    }

    fn carried(&self) -> impl Iterator<Item = (FrontierPriority, &String)> {
        self.ranked.iter().map(|(priority, url)| (*priority, url))
    }
}

/// Seeds a crawl may hand Spider: links Spider [follows](FollowRules) that robots.txt allows.
pub(super) struct SeedAdmission<'a> {
    pub(super) rules: &'a FollowRules,
    pub(super) robots: &'a CrawlRobots,
}

impl SeedAdmission<'_> {
    pub(super) fn admit(&self, url: &Url) -> Option<CrawledUrl> {
        self.rules
            .followed(url.clone())
            .filter(|stored| self.robots.allows(stored.as_url()))
    }

    /// The admitted seeds, each once and never the root itself, at most `limit`.
    pub(super) fn admit_up_to<'u>(
        &self,
        urls: impl IntoIterator<Item = &'u Url>,
        limit: usize,
    ) -> Vec<String> {
        let mut seen = HashSet::new();
        seen.insert(self.rules.root.as_str().to_string());
        urls.into_iter()
            .filter_map(|url| self.admit(url))
            .map(|stored| stored.as_url().as_str().to_string())
            .filter(|stored| seen.insert(stored.clone()))
            .take(limit)
            .collect()
    }

    /// The admitted part of the stored `frontier`, longest-waiting first, in `order`'s first
    /// batch of at most `seed_limit` and the rest.
    pub(super) fn frontier_seeds(
        &self,
        frontier: &[Url],
        order: &FrontierOrder,
        seed_limit: usize,
    ) -> FrontierSeeds {
        FrontierSeeds::split(
            self.admit_up_to(frontier, MAX_FRONTIER_URLS),
            order,
            seed_limit,
        )
    }
}

/// The candidates whose `url` `is_visited` does not know, each URL once, at most `limit`. Spider
/// compares links case-insensitively, so this does too.
fn unvisited<T>(
    candidates: impl IntoIterator<Item = T>,
    url: impl Fn(&T) -> &str,
    is_visited: impl Fn(&CaseInsensitiveString) -> bool,
    limit: usize,
) -> Vec<T> {
    let mut kept = HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| !is_visited(&CaseInsensitiveString::from(url(candidate))))
        .filter(|candidate| kept.insert(url(candidate).to_ascii_lowercase()))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::network::robots::{DenyList, RobotsRules};

    fn robots(body: &str) -> CrawlRobots {
        let rules = RobotsRules::parse(body);
        CrawlRobots {
            deny_list: DenyList::default(),
            crawl_delay: None,
            rules: Some(rules),
            policy: "rules",
        }
    }

    #[test]
    fn should_admit_seeds_spider_follows_on_the_root_host_that_robots_allows() {
        let robots = robots("User-agent: *\nDisallow: /private\n");
        let rules = follow_rules(r"/denied");
        let admission = SeedAdmission {
            rules: &rules,
            robots: &robots,
        };
        let seeds = [
            url("/product/1?utm_source=newsletter"),
            url("/product/1"),
            Url::parse("http://shop.example/product/6").unwrap(),
            Url::parse("https://www.shop.example/product/2").unwrap(),
            Url::parse("https://other.example/product/3").unwrap(),
            url("/private/4"),
            url("/denied/5"),
            url("/cart"),
            url("/"),
        ];

        assert_eq!(
            seeded(&admission.frontier_seeds(&seeds, &FrontierOrder::default(), MAX_SEED_URLS)),
            [
                "https://shop.example/product/1",
                "https://shop.example/product/6"
            ]
        );
    }

    #[test]
    fn should_drop_self_nesting_urls_from_the_carried_frontier_when_an_earlier_crawl_kept_them() {
        let robots = robots("");
        let rules = follow_rules(r"/denied");
        let admission = SeedAdmission {
            rules: &rules,
            robots: &robots,
        };
        let frontier = [
            url("/tische/impressum/"),
            url("/tische/impressum/wegbeschreibung/impressum/"),
            url("/tische/impressum/wegbeschreibung/impressum/wegbeschreibung/"),
            url("/tische/eichentisch-123/"),
        ];

        assert_eq!(
            seeded(&admission.frontier_seeds(&frontier, &FrontierOrder::default(), MAX_SEED_URLS)),
            spellings(&[
                "/tische/impressum/",
                "/tische/impressum/wegbeschreibung/impressum/",
                "/tische/eichentisch-123/"
            ])
        );
    }

    #[test]
    fn should_seed_the_longest_waiting_frontier_urls_and_defer_the_rest() {
        let frontier = spellings(&["/old/1", "/old/2", "/new/1"]);

        let limited = FrontierSeeds::split(frontier.clone(), &FrontierOrder::default(), 2);
        assert_eq!(seeded(&limited), spellings(&["/old/1", "/old/2"]));
        assert_eq!(deferred(&limited), spellings(&["/new/1"]));
        assert_eq!(limited.deferred_count(), 1);
        let whole = FrontierSeeds::split(frontier.clone(), &FrontierOrder::default(), 5);
        assert_eq!(seeded(&whole), frontier);
        assert_eq!(whole.deferred_count(), 0);
    }

    /// antiker-beschlag.de links each category under its sort orders, page sizes and views, which
    /// combine on the next page; soumei.biz numbers an artist's list pages and filters them by
    /// price. Their product pages wait behind those variants unless pages go first.
    #[test]
    fn should_seed_pages_before_query_variants_and_fewer_parameters_first() {
        let order = FrontierOrder::new(
            Some(ProductUrlPattern::parse(r"/item\.php\?id=").unwrap()),
            ShapeYields::default(),
        );
        let frontier = spellings(&[
            "/Tuergriffe?Sortierung=1&af=10",
            "/Tuergriffe?Sortierung=1",
            "/item.php?id=7",
            "/kawasehasui?page=2&price=10000",
            "/kawasehasui?page=2",
            "/product-page/C27217",
            "/Tuergriffe",
        ]);

        let seeds = FrontierSeeds::split(frontier, &order, MAX_SEED_URLS);

        assert_eq!(
            seeded(&seeds),
            spellings(&["/item.php?id=7", "/product-page/C27217", "/Tuergriffe"]),
            "one batch holds one priority, the product pattern's query pages with the pages"
        );
        assert_eq!(
            deferred(&seeds),
            spellings(&[
                "/Tuergriffe?Sortierung=1",
                "/kawasehasui?page=2",
                "/Tuergriffe?Sortierung=1&af=10",
                "/kawasehasui?page=2&price=10000",
            ])
        );
    }

    #[test]
    fn should_leave_out_visited_links_in_any_letter_case_and_bound_the_rest() {
        let visited: HashSet<CaseInsensitiveString> =
            [CaseInsensitiveString::from("https://shop.example/A")]
                .into_iter()
                .collect();
        let candidates = [
            "https://shop.example/a".to_string(),
            "https://shop.example/b".to_string(),
            "https://shop.example/B".to_string(),
            "https://shop.example/c".to_string(),
        ];

        let unvisited_up_to = |limit| {
            unvisited(
                &candidates,
                |candidate| candidate.as_str(),
                |link| visited.contains(link),
                limit,
            )
        };

        assert_eq!(
            unvisited_up_to(10),
            [&candidates[1], &candidates[3]],
            "each URL once, in any letter case"
        );
        assert_eq!(unvisited_up_to(1).len(), 1);
    }

    /// gillmark.com opens each item of a category on every page of its listing, a crawler trap
    /// without a query string: its URLs come after every other one, even query variants.
    #[test]
    fn should_visit_the_urls_of_unproductive_shapes_after_every_other_url() {
        let order = order_demoting(&["/map/{x}/{n}/{x}/", "/product/{x}/"]);
        let frontier = spellings(&[
            "/map/africa-20/1472/page-2/",
            "/map/africa-20/page-3/",
            "/map/africa-20/list?sort=name&view=grid",
            "/product/john-bartholomew-8900/",
            "/map/africa-20/1472/page-9/",
        ]);

        let seeds = FrontierSeeds::split(frontier, &order, MAX_SEED_URLS);

        let ranked: Vec<(FrontierPriority, String)> = seeds
            .carried()
            .map(|(priority, url)| (priority, url.clone()))
            .collect();
        assert_eq!(
            ranked,
            [
                (
                    FrontierPriority::Page,
                    url("/map/africa-20/page-3/").to_string()
                ),
                (
                    FrontierPriority::Page,
                    url("/product/john-bartholomew-8900/").to_string()
                ),
                (
                    FrontierPriority::QueryVariant(2),
                    url("/map/africa-20/list?sort=name&view=grid").to_string()
                ),
                (
                    FrontierPriority::Unproductive,
                    url("/map/africa-20/1472/page-2/").to_string()
                ),
                (
                    FrontierPriority::Unproductive,
                    url("/map/africa-20/1472/page-9/").to_string()
                ),
            ],
            "a product page stays a page whatever its shape"
        );
    }

    #[test]
    fn should_demote_no_shape_without_a_product_pattern() {
        let mut order = order_demoting(&["/map/{x}/{n}/{x}/"]);
        order.product_pattern = None;

        assert_eq!(
            order.priority(url("/map/africa-20/1472/page-2/").as_str()),
            FrontierPriority::Page
        );
    }

    /// A stored frontier of only unproductive URLs is seeded in a batch of the tier's size, the
    /// rest deferred.
    #[test]
    fn should_seed_a_frontier_of_unproductive_urls_in_a_batch_of_the_tier_size() {
        let tier: Vec<String> = (1..=300)
            .map(|item| url(&format!("/map/a-1/{item}/page-2/")).to_string())
            .collect();

        let seeds =
            FrontierSeeds::split(tier, &order_demoting(&["/map/{x}/{n}/{x}/"]), MAX_SEED_URLS);

        assert_eq!(
            (seeds.seeded().len(), seeds.deferred_count()),
            (MAX_UNPRODUCTIVE_BATCH_URLS, 200)
        );
    }

    /// A trap of 25 shapes, five of which this crawl already judged their share of 40 pages of:
    /// those are confirmed, so the batch goes only to the twenty the crawl has yet to confirm,
    /// where needing fifty pages of each would share it among all 25.
    #[test]
    fn should_count_a_shape_of_a_trap_split_into_many_confirmed_by_its_share_of_the_pages() {
        let countries: Vec<String> = (b'a'..=b'y')
            .map(|letter| format!("c{}", letter as char))
            .collect();
        let shape = |country: &str| format!("/country/{country}/?price&type");
        let candidates: Vec<RankedUrl> = countries
            .iter()
            .flat_map(|country| {
                (1..=4).map(move |price| {
                    (
                        FrontierPriority::Unproductive,
                        url(&format!("/country/{country}/?price={price}&type=maps")).to_string(),
                    )
                })
            })
            .collect();
        let judged = || -> ShapeYields {
            countries
                .iter()
                .enumerate()
                .map(|(index, country)| {
                    let pages = if index < 5 { 40 } else { 10 };
                    let yields = crate::spider::discovery::url_shape::ShapeYield {
                        pages,
                        productive_pages: 0,
                    };
                    (shape(country), yields)
                })
                .collect()
        };

        let (priority, batch) = next_batch(candidates, MAX_SEED_URLS, judged).unwrap();

        assert_eq!(priority, FrontierPriority::Unproductive);
        assert_eq!(batch.len(), 80, "{batch:?}");
        assert!(
            batch.iter().all(|url| countries[5..]
                .iter()
                .any(|country| url.contains(&format!("/{country}/")))),
            "{batch:?}"
        );
    }

    /// A pagination found late, whose pages each link only the next, beside price filters the
    /// crawl confirmed: the batch holds its one URL alone, and the filters once it is confirmed.
    #[test]
    fn should_hold_only_the_urls_of_unconfirmed_shapes_while_there_are_any() {
        let page_shape = "/era/gilded-age/?page&price&type";
        let candidates = |page: u32| -> Vec<RankedUrl> {
            (1..=150)
                .map(|price| format!("/state/utah/?price={price}&type=maps"))
                .chain(std::iter::once(format!(
                    "/era/gilded-age/?page={page}&price=1&type=maps"
                )))
                .map(|path| (FrontierPriority::Unproductive, url(&path).to_string()))
                .collect()
        };
        let judged = |paginated_pages: u32| {
            move || -> ShapeYields {
                [
                    ("/state/utah/?price&type", 50),
                    (page_shape, paginated_pages),
                ]
                .into_iter()
                .map(|(shape, pages)| {
                    let yields = crate::spider::discovery::url_shape::ShapeYield {
                        pages,
                        productive_pages: 0,
                    };
                    (shape.to_owned(), yields)
                })
                .collect()
            }
        };

        let (_, late) = next_batch(candidates(7), MAX_SEED_URLS, judged(6)).unwrap();
        let (_, confirmed) = next_batch(candidates(60), MAX_SEED_URLS, judged(59)).unwrap();

        assert_eq!(
            late,
            [url("/era/gilded-age/?page=7&price=1&type=maps").to_string()]
        );
        assert_eq!(
            confirmed.len(),
            MAX_UNPRODUCTIVE_BATCH_URLS,
            "{confirmed:?}"
        );
    }

    #[test]
    fn should_interleave_the_urls_of_each_shape_in_turn_the_least_judged_shapes_first() {
        let urls = || -> Vec<ShapedUrl> {
            [
                ("a", "a1"),
                ("a", "a2"),
                ("a", "a3"),
                ("b", "b1"),
                ("c", "c1"),
                ("c", "c2"),
            ]
            .into_iter()
            .map(|(shape, url)| (shape.to_owned(), url.to_owned()))
            .collect()
        };
        let judged = |shape: &str| match shape {
            "a" => 2,
            "b" => 1,
            _ => 0,
        };

        let unjudged: Vec<String> = interleave_by_shape(urls(), |_| 0).collect();
        let least_judged_first: Vec<String> = interleave_by_shape(urls(), judged).collect();

        assert_eq!(unjudged, ["a1", "b1", "c1", "a2", "c2", "a3"]);
        assert_eq!(least_judged_first, ["c1", "b1", "a1", "c2", "a2", "a3"]);
    }

    /// A trap larger than the frontier's cap: a crawl that completed setting it aside lost only
    /// the trap's URLs beyond the cap, which it would have set aside too.
    #[test]
    fn should_tell_a_frontier_that_lost_links_only_when_it_carries_them_over() {
        let beyond_cap = CrawlDiscovery {
            frontier: vec![url("/map/a-1/1/page-2/")],
            unproductive: 1,
            confirmed_unproductive: 1,
            dropped: 5,
            unrecorded: 3,
            ..CrawlDiscovery::default()
        };
        assert!(beyond_cap.lost_links_to_carry_over());
        assert!(
            CrawlDiscovery {
                dropped: 0,
                ..beyond_cap.clone()
            }
            .lost_links_to_carry_over()
        );

        let mut set_aside = beyond_cap;
        set_aside.set_aside_unproductive();
        assert!(!set_aside.lost_links_to_carry_over(), "{set_aside:?}");
    }
}
