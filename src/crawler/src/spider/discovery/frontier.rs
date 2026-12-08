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
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use url::Url;

use super::known_pages::{KnownPage, KnownPageAnswers, KnownPages};
use super::page_base::link_base;
use super::page_sources::page_sources;
use super::redirects::is_redirect;
use super::robots::CrawlRobots;
use super::url_shape::{ShapeYields, url_shape};
use super::website_spider::{CrawlBudgetScale, CrawlPace};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::utils::url::CrawledUrl;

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
    /// Of `unproductive`, the URLs of shapes the crawl found [unproductive](ShapeYields::is_unproductive)
    /// itself, by the pages it visited from such URLs: earlier crawls may have judged a shape by
    /// other pages than the ones this crawl carries.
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
/// (its host whitelist), under the root's scheme, in the spelling the crawler stores and refused
/// by neither the URL blacklist nor Spider's deny list. A link Spider would not request can never
/// be visited, so it must never be carried over.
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
            && !self.deny_list.is_match(spelling);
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

/// Ranks the URLs of an unproductive shape [by their query](query_priority) again when this
/// crawl's own pages of the shape [led to new product pages](ShapeYields::leads_to_new_products), either all of them or
/// those it visited from the shape's URLs after every other URL, which its root walk does not
/// dilute: what the shape led earlier crawls to no longer holds, and its URLs are no reason to
/// complete the crawl without them.
fn promote_shapes_leading_to_new_products(urls: &mut [RankedUrl], judged: &JudgedYields) {
    for (priority, url) in urls {
        if *priority == FrontierPriority::Unproductive
            && let Ok(url) = Url::parse(url)
            && judged.lead_to_new_products(&url_shape(&url))
        {
            *priority = query_priority(&url);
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
/// [`MAX_UNPRODUCTIVE_BATCH_URLS`], those whose shape the crawl has not `confirmed` unproductive
/// first, [shared among those shapes](interleave_by_shape): a crawl that leaves the tier
/// completes only once it confirmed each of its shapes, so the pages it visits from the tier go to
/// every shape it has yet to confirm, not to the busiest one.
fn next_batch(
    candidates: Vec<RankedUrl>,
    limit: usize,
    confirmed: impl FnOnce() -> ShapeYields,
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
            let judged = confirmed();
            let (confirmed, unconfirmed): (Vec<ShapedUrl>, Vec<ShapedUrl>) = of_highest
                .map(|url| {
                    let shape =
                        Url::parse(&url).map_or_else(|_| String::new(), |url| url_shape(&url));
                    (shape, url)
                })
                .partition(|(shape, _)| judged.is_unproductive(shape));
            interleave_by_shape(unconfirmed, |shape| judged.judged_pages(shape))
                .chain(confirmed.into_iter().map(|(_, url)| url))
                .take(limit)
                .collect()
        }
    };
    Some((highest, batch))
}

/// A URL's [shape](url_shape) and the URL; a URL that does not parse has the empty shape.
type ShapedUrl = (String, String);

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

/// The links on the pages a crawl delivered, in the spelling the crawler stores, so what the
/// crawl did not reach can carry over. Spider reports a page's links with the page; it hands its
/// link callback only the links it goes on to fetch.
#[derive(Clone)]
pub(super) struct FoundLinks {
    rules: Arc<FollowRules>,
    order: Arc<FrontierOrder>,
    links: Arc<Mutex<RecordedLinks>>,
    /// The pages Spider delivered. Spider counts a link visited once it starts
    /// the fetch, also when its crawl ended before the page arrived.
    delivered: Arc<Mutex<HashSet<CaseInsensitiveString>>>,
    /// Set once the crawl turns to the sitemap seeds ([`Self::stop_recording`]).
    recording_stopped: Arc<AtomicBool>,
    /// The product pages the ListingSource stores, when the crawl knows them and so judges what
    /// the pages of each URL shape lead to ([`CrawlSeeds::knows_stored_products`]).
    stored_products: Option<Arc<KnownPageAnswers>>,
    /// The product pages the crawl carries in its frontier, which an earlier crawl found
    /// ([`Self::found_before`]).
    carried_products: Arc<HashSet<String>>,
    /// The judged pages, by the order the crawl judged them in: each one's shape and whether it
    /// led to a new product page, or `None` once it linked more than the crawl could record.
    judged: Arc<Mutex<Vec<Option<JudgedPage>>>>,
    /// The seeds of the batches of [unproductive](FrontierPriority::Unproductive) URLs, which the
    /// crawl visits after every other URL.
    demoted_seeds: Arc<Mutex<HashSet<CaseInsensitiveString>>>,
    /// Set while the crawl walks from the root ([`Self::walking_from_root`]).
    walking_from_root: Arc<AtomicBool>,
    /// The followed redirects the crawl judges by what their target led to
    /// ([`Self::judge_redirect`]).
    redirects: Arc<Mutex<JudgedRedirects>>,
}

/// A delivered page the crawl judged: its URL shape, whether it led to a new product page,
/// whether the crawl visited it on its walk from the root, and whether it visited it from the
/// URLs of unproductive shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JudgedPage {
    shape: String,
    productive: bool,
    from_root_walk: bool,
    demoted: bool,
}

/// Most distinct URLs that redirect to one page whose redirects the crawl judges: a shop
/// spells one page under a few sort and page-size variants, but one that turns the crawler away
/// to its home, login or block page redirects every URL there, and those redirects say nothing
/// of the pages their URLs name.
const MAX_REDIRECTS_TO_ONE_PAGE: usize = 100;

/// A followed redirect the crawl judges under its own shape by what its target led to
/// ([`FoundLinks::judge_redirect`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct JudgedRedirect {
    /// The redirecting URL, as a judged page that has yet to learn whether it was productive.
    page: JudgedPage,
    /// The page the redirect, or the chain it starts, ends on.
    target: CaseInsensitiveString,
    /// Whether that page has the redirecting URL's own shape: the redirect leads to a page the
    /// crawl judges itself.
    ends_on_own_shape: bool,
    led_to: RedirectLead,
}

/// What a followed redirect led the crawl to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirectLead {
    /// A page the crawl had found before, linked or delivered: the redirect led it nowhere new.
    FoundPage,
    /// A page the crawl has yet to deliver.
    Awaited,
    /// The page at this place among the judged pages: the redirect is judged however the crawl
    /// finally judges that page, which a later link of the page, such as a redirect it links to
    /// a new product page, can still credit.
    JudgedPage(usize),
    /// A page the crawl delivered without judging it, such as an error.
    UnjudgedPage,
}

/// The followed redirects a crawl judges, and the targets they wait for.
#[derive(Debug, Default)]
struct JudgedRedirects {
    judged: Vec<JudgedRedirect>,
    /// The targets the crawl has yet to deliver, each with the places of the redirects that led
    /// to it among the judged ones.
    awaiting: HashMap<CaseInsensitiveString, Vec<usize>>,
    /// How many followed redirects led to each target, judged or not.
    redirects_to: HashMap<CaseInsensitiveString, usize>,
}

impl JudgedRedirects {
    /// Starts judging the redirecting URL `page` and returns its place, unless the crawl judges
    /// as many redirects as it remembers links.
    fn open(&mut self, page: JudgedPage) -> Option<usize> {
        if self.judged.len() >= MAX_FOUND_LINKS {
            return None;
        }
        self.judged.push(JudgedRedirect {
            page,
            target: CaseInsensitiveString::default(),
            ends_on_own_shape: false,
            led_to: RedirectLead::Awaited,
        });
        Some(self.judged.len() - 1)
    }

    /// Counts a followed redirect to `target`, and has the `redirects` end on it.
    fn redirect_to(&mut self, target: &Url, redirects: &[usize]) {
        let shape = url_shape(target);
        let target = CaseInsensitiveString::from(target.as_str());
        for &redirect in redirects {
            if let Some(redirect) = self.judged.get_mut(redirect) {
                redirect.target = target.clone();
                redirect.ends_on_own_shape = redirect.page.shape == shape;
            }
        }
        if self.redirects_to.len() < MAX_FOUND_LINKS || self.redirects_to.contains_key(&target) {
            *self.redirects_to.entry(target).or_default() += 1;
        }
    }

    /// Whether more URLs than a shop spells one page under redirect to `target`
    /// ([`MAX_REDIRECTS_TO_ONE_PAGE`]).
    fn turns_away(&self, target: &CaseInsensitiveString) -> bool {
        self.redirects_to
            .get(target)
            .is_some_and(|redirects| *redirects > MAX_REDIRECTS_TO_ONE_PAGE)
    }

    /// The places of the redirects that wait for `target`, which no longer waits for them.
    fn take_awaiting(&mut self, target: &str) -> Vec<usize> {
        self.awaiting
            .remove(&CaseInsensitiveString::from(target))
            .unwrap_or_default()
    }

    /// Lets the `redirects` wait for `target`, as many targets as the crawl remembers links.
    fn wait_for(&mut self, target: &str, redirects: Vec<usize>) {
        let target = CaseInsensitiveString::from(target);
        if self.awaiting.len() < MAX_FOUND_LINKS || self.awaiting.contains_key(&target) {
            self.awaiting.entry(target).or_default().extend(redirects);
        }
    }

    /// Records that the `redirects` led to `led_to`.
    fn lead(&mut self, redirects: &[usize], led_to: RedirectLead) {
        for &redirect in redirects {
            if let Some(redirect) = self.judged.get_mut(redirect) {
                redirect.led_to = led_to;
            }
        }
    }

    /// The redirects judged by what they led to, given the judged `pages`: those that led to a
    /// page the crawl has yet to deliver or did not judge, or that [turns the crawler
    /// away](Self::turns_away), are not judged.
    fn judged_pages<'a>(
        &'a self,
        pages: &'a [Option<JudgedPage>],
    ) -> impl Iterator<Item = JudgedPage> + 'a {
        self.judged.iter().filter_map(|redirect| {
            if redirect.ends_on_own_shape || self.turns_away(&redirect.target) {
                return None;
            }
            let productive = match redirect.led_to {
                RedirectLead::FoundPage => false,
                RedirectLead::JudgedPage(page) => pages.get(page)?.as_ref()?.productive,
                RedirectLead::Awaited | RedirectLead::UnjudgedPage => return None,
            };
            Some(JudgedPage {
                productive,
                ..redirect.page.clone()
            })
        })
    }
}

/// What the pages a crawl judged led to, by URL shape, uncut: all of them, those it visited from
/// its frontier, which it records, and those it visited from the URLs of unproductive shapes.
#[derive(Debug, Default)]
struct JudgedYields {
    all: ShapeYields,
    frontier: ShapeYields,
    demoted: ShapeYields,
    demoted_pages: usize,
}

impl JudgedYields {
    /// Whether the judged pages of `shape`, all of them or those visited from the URLs of
    /// unproductive shapes, [led to new product pages](ShapeYields::leads_to_new_products).
    fn lead_to_new_products(&self, shape: &str) -> bool {
        self.all.leads_to_new_products(shape) || self.demoted.leads_to_new_products(shape)
    }
}

/// What [`FoundLinks::remember`] made of a page's links.
#[derive(Debug, Default)]
struct Remembered {
    /// The links the crawl had not found before, each with whether the product pattern takes it.
    first_found: Vec<(String, bool)>,
    /// Whether a link the product pattern takes went uncounted, beyond the most links the crawl
    /// counts, so it may have been a new product page.
    uncounted_product: bool,
    /// Whether any link went uncounted, so the crawl cannot tell whether it found it first.
    uncounted: bool,
    /// Whether the crawl had stopped recording links, so none of them was.
    recording_stopped: bool,
}

impl FoundLinks {
    /// Records the links Spider follows by `rules`, to visit and keep them in `order`, and what
    /// the delivered pages led to when the crawl knows the `stored_products`.
    pub(super) fn new(
        rules: Arc<FollowRules>,
        order: FrontierOrder,
        stored_products: Option<Arc<KnownPageAnswers>>,
    ) -> Self {
        Self::bounded(rules, order, stored_products, MAX_FOUND_LINKS)
    }

    /// Records at most `max_links` distinct links, and counts at most as many beyond them.
    fn bounded(
        rules: Arc<FollowRules>,
        order: FrontierOrder,
        stored_products: Option<Arc<KnownPageAnswers>>,
        max_links: usize,
    ) -> Self {
        Self {
            rules,
            order: Arc::new(order),
            links: Arc::new(Mutex::new(RecordedLinks::new(max_links))),
            delivered: Arc::default(),
            recording_stopped: Arc::default(),
            stored_products,
            carried_products: Arc::default(),
            judged: Arc::default(),
            demoted_seeds: Arc::default(),
            walking_from_root: Arc::default(),
            redirects: Arc::default(),
        }
    }

    /// Takes the product pages among the `carried` frontier for found before this crawl: an
    /// earlier crawl found them, so a page that links one leads to no new product page.
    pub(super) fn found_before(mut self, carried: &FrontierSeeds) -> Self {
        if self.stored_products.is_some() {
            self.carried_products = Arc::new(
                carried
                    .carried()
                    .map(|(_, url)| url)
                    .filter(|url| self.order.judge(url, true).product)
                    .cloned()
                    .collect(),
            );
        }
        self
    }

    /// Starts the crawl with its walk from the root, whose pages are judged only to rank the URLs
    /// it leaves: every crawl walks the same pages near the root, such as a large shop's first
    /// listing pages, whose products are stored, and recording what they led to would demote the
    /// deep pages of the same shapes the crawl carries. The walk ends with the first
    /// [batch](Self::next_batch), which the crawl takes once it relayed the walk's pages.
    pub(super) fn walking_from_root(self) -> Self {
        self.walking_from_root.store(true, Ordering::Relaxed);
        self
    }

    pub(super) fn record_delivered(&self, page_url: &str) {
        let mut delivered = self
            .delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if delivered.len() < MAX_FOUND_LINKS {
            delivered.insert(CaseInsensitiveString::from(page_url));
        }
    }

    /// The next batch of seeds: of the carried frontier and the found links whose page the crawl
    /// neither delivered nor `visited` counts, each once, at most `limit` of the highest
    /// [priority](FrontierPriority), the carried frontier first; of the unproductive tier fewer,
    /// those of shapes the crawl has not confirmed unproductive first ([`next_batch`]). A page
    /// arrives in the spelling the crawler stores, which differs from the link Spider counts
    /// visited when the link carried parameters that do not identify the page. A batch of unproductive URLs is
    /// remembered, so the crawl tells the pages it visits from them.
    pub(super) fn next_batch(
        &self,
        carried: &FrontierSeeds,
        visited: impl Fn(&CaseInsensitiveString) -> bool,
        limit: usize,
    ) -> Vec<String> {
        self.walking_from_root.store(false, Ordering::Relaxed);
        let Some((priority, batch)) =
            next_batch(self.unvisited_ranked(carried, visited), limit, || {
                self.judged_yields().demoted
            })
        else {
            return Vec::new();
        };
        if priority == FrontierPriority::Unproductive {
            let mut demoted = self
                .demoted_seeds
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let room = MAX_FOUND_LINKS.saturating_sub(demoted.len());
            demoted.extend(
                batch
                    .iter()
                    .take(room)
                    .map(|seed| CaseInsensitiveString::from(seed.as_str())),
            );
        }
        batch
    }

    /// The `candidates` whose page the crawl neither delivered nor `visited` counts, each once,
    /// at most `limit`.
    pub(super) fn unvisited_among<'a>(
        &self,
        candidates: impl IntoIterator<Item = &'a String>,
        visited: impl Fn(&CaseInsensitiveString) -> bool,
        limit: usize,
    ) -> Vec<String> {
        let delivered = self.delivered();
        unvisited(
            candidates,
            |candidate| candidate.as_str(),
            |link| delivered.contains(link) || visited(link),
            limit,
        )
        .into_iter()
        .cloned()
        .collect()
    }

    /// The carried frontier and the found links whose page the crawl neither delivered nor
    /// `visited` counts, each once with its priority, the carried frontier first.
    fn unvisited_ranked(
        &self,
        carried: &FrontierSeeds,
        visited: impl Fn(&CaseInsensitiveString) -> bool,
    ) -> Vec<RankedUrl> {
        let delivered = self.delivered();
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let found = links
            .kept
            .iter()
            .map(|(url, link)| (link.found.priority, url));
        unvisited(
            carried.carried().chain(found),
            |(_, url)| url.as_str(),
            |link| delivered.contains(link) || visited(link),
            usize::MAX,
        )
        .into_iter()
        .map(|(priority, url)| (priority, url.clone()))
        .collect()
    }

    fn delivered(&self) -> HashSet<CaseInsensitiveString> {
        self.delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops recording links: what the crawl finds from now on, while it visits the sitemap
    /// seeds in its leftover time, is no frontier for the next crawl.
    pub(super) fn stop_recording(&self) {
        self.recording_stopped.store(true, Ordering::Relaxed);
    }

    /// The carried frontier and the found links whose page the crawl neither delivered nor
    /// already knew, at most [`MAX_FRONTIER_URLS`].
    pub(super) fn frontier(&self, carried: &FrontierSeeds, known: &KnownPages) -> CrawlDiscovery {
        self.frontier_within(carried, known, MAX_FRONTIER_URLS)
    }

    /// The frontier, at most `limit` URLs, by [priority](FrontierPriority): within one, what the
    /// crawl was given keeps its place ahead of what it found, so beyond `limit` the URLs of
    /// unproductive shapes are dropped first, then the query variants with the most parameters,
    /// and within each the newest found links. What the judged pages led to ranks the URLs before
    /// it is [cut](ShapeYields::keep_busiest) to the shapes the crawl records, so a shape judged
    /// on few pages among many busier ones is still ranked by them.
    fn frontier_within(
        &self,
        carried: &FrontierSeeds,
        known: &KnownPages,
        limit: usize,
    ) -> CrawlDiscovery {
        let mut left = self.unvisited_ranked(carried, |link| {
            Url::parse(link.inner()).is_ok_and(|url| known.page_of(&url).is_some())
        });
        let mut judged = self.judged_yields();
        promote_shapes_leading_to_new_products(&mut left, &judged);
        judged.frontier.keep_busiest();
        sort_by_priority(&mut left);
        let dropped = left.len().saturating_sub(limit);
        left.truncate(limit);
        let frontier: Vec<(FrontierPriority, Url)> = left
            .iter()
            .filter_map(|(priority, url)| Some((*priority, Url::parse(url).ok()?)))
            .collect();
        let unproductive: Vec<&Url> = frontier
            .iter()
            .filter(|(priority, _)| *priority == FrontierPriority::Unproductive)
            .map(|(_, url)| url)
            .collect();
        CrawlDiscovery {
            unproductive: unproductive.len(),
            confirmed_unproductive: unproductive
                .iter()
                .filter(|url| judged.demoted.is_unproductive(&url_shape(url)))
                .count(),
            frontier: frontier.into_iter().map(|(_, url)| url).collect(),
            dropped,
            unrecorded: self.unrecorded(),
            unrecorded_productive: self.unrecorded_productive(),
            set_aside: 0,
            demoted_pages_judged: judged.demoted_pages,
            shape_yields: judged.frontier,
        }
    }

    /// What the judged pages led to, by URL shape. A crawl whose product pattern took no link it found
    /// judged nothing by it: the pattern no longer describes the shop's product pages, and every
    /// page would look unproductive.
    fn judged_yields(&self) -> JudgedYields {
        let took_product = self
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .took_product;
        if !took_product {
            return JudgedYields::default();
        }
        let judged = self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        let redirects = self
            .redirects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut yields = JudgedYields::default();
        let redirect_pages: Vec<JudgedPage> = redirects.judged_pages(&judged).collect();
        for page in judged.iter().flatten().chain(&redirect_pages) {
            yields.all.record(page.shape.clone(), page.productive);
            if !page.from_root_walk {
                yields.frontier.record(page.shape.clone(), page.productive);
            }
            if page.demoted {
                yields.demoted.record(page.shape.clone(), page.productive);
                yields.demoted_pages += 1;
            }
        }
        yields
    }

    /// How many known product pages the delivered pages link that the crawl did not deliver,
    /// each page once whatever its trailing slash.
    pub(super) fn skipped_known(&self, known: &KnownPages) -> usize {
        let delivered = self.delivered();
        let is_delivered = |url: &str| delivered.contains(&CaseInsensitiveString::from(url));
        self.snapshot()
            .keys()
            .filter(|link| !is_delivered(link))
            .filter_map(|link| Url::parse(link).ok())
            .filter_map(|url| known.page_of(&url))
            .filter(|(page, kind)| *kind == KnownPage::Product && !is_delivered(page.as_str()))
            .map(|(page, _)| page)
            .collect::<HashSet<_>>()
            .len()
    }

    /// Records the links of the page fetched as `page_url`, answered with `status_code` and body
    /// `html`, written as the page writes them: Spider reports them unresolved. Each is resolved
    /// where Spider resolves it, against the page's [link base](link_base), so a relative link on
    /// a page whose `<base>` names the shop's root is recorded as the page Spider requests. The
    /// page's [frames and refresh target](page_sources), which Spider does not extract, are
    /// recorded as its links too. A page the crawl [judges](Self::judges) is recorded with
    /// whether it led to a new product page.
    pub(super) fn record<'a>(
        &self,
        page_url: &str,
        status_code: u16,
        html: &[u8],
        page_links: impl IntoIterator<Item = &'a CaseInsensitiveString>,
    ) {
        let Ok(page_url) = Url::parse(page_url) else {
            return;
        };
        let base = link_base(&page_url, html);
        let sources = page_sources(html);
        let stored: Vec<String> = page_links
            .into_iter()
            .map(|link| link.inner().as_str())
            .chain(sources.iter().map(String::as_str))
            .filter_map(|link| self.stored_spelling(&base, link))
            .collect();
        let judged_page = self
            .judges(&page_url, status_code)
            .then(|| self.open_judgement(&page_url));
        let remembered = self.remember(stored, judged_page);
        if let Some(judged_page) = judged_page {
            self.close_judgement(judged_page, &remembered);
        }
        if !is_redirect(status_code) {
            self.settle_redirects_to(&page_url, judged_page);
        }
    }

    /// Lets the redirects that waited on the page fetched as `page_url` be judged as the page at
    /// `judged_page` is, or not at all when the crawl did not judge the page. A page that
    /// redirects passes them on to its own target instead ([`Self::judge_redirect`]).
    fn settle_redirects_to(&self, page_url: &Url, judged_page: Option<usize>) {
        let mut redirects = self
            .redirects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let waiting = redirects.take_awaiting(page_url.as_str());
        let led_to = judged_page.map_or(RedirectLead::UnjudgedPage, RedirectLead::JudgedPage);
        redirects.lead(&waiting, led_to);
    }

    /// Whether the crawl judges the page fetched as `page_url` and answered with `status_code` by
    /// whether it leads to a new product page: a page the shop answered as itself, not an error
    /// or a redirect, which the product pattern does not take, in a crawl that knows the stored
    /// product pages and has a pattern, before it turned to the sitemap seeds.
    fn judges(&self, page_url: &Url, status_code: u16) -> bool {
        (200..300).contains(&status_code) && self.judges_url(page_url)
    }

    /// Whether the crawl judges what the URL `page_url` leads to, whatever the shop answered it
    /// with: it is no product page, and the crawl knows the stored product pages, has a pattern
    /// and has not turned to the sitemap seeds.
    fn judges_url(&self, page_url: &Url) -> bool {
        self.stored_products.is_some()
            && self.order.product_pattern.is_some()
            && !self.recording_stopped.load(Ordering::Relaxed)
            && !self.order.takes_product(page_url)
    }

    /// Starts judging the page fetched as `page_url`, as unproductive until a new product page it
    /// leads to credits it, and returns its place among the judged pages.
    fn open_judgement(&self, page_url: &Url) -> usize {
        let page = self.unjudged_page(page_url);
        let mut judged = self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        judged.push(Some(page));
        judged.len() - 1
    }

    /// The page fetched as `page_url` as the crawl starts judging it: unproductive, visited on
    /// the walk from the root while the crawl walks it, and from the URLs of unproductive shapes
    /// when it is one of their batch's seeds.
    fn unjudged_page(&self, page_url: &Url) -> JudgedPage {
        let demoted = self
            .demoted_seeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&CaseInsensitiveString::from(page_url.as_str()));
        JudgedPage {
            shape: url_shape(page_url),
            productive: false,
            from_root_walk: self.walking_from_root.load(Ordering::Relaxed),
            demoted,
        }
    }

    /// Judges the page at `judged_page` by the links it led the crawl to first: productive when
    /// one is a new product page, not judged at all when a product link went uncounted, or the
    /// crawl stopped recording links, since such a link could have been one.
    fn close_judgement(&self, judged_page: usize, remembered: &Remembered) {
        let productive = remembered
            .first_found
            .iter()
            .any(|(link, product)| *product && self.is_new_product(link));
        let mut judged = self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(page) = judged.get_mut(judged_page) else {
            return;
        };
        if remembered.uncounted_product || remembered.recording_stopped {
            *page = None;
        } else if productive && let Some(page) = page {
            page.productive = true;
        }
    }

    /// Whether `link`, which the product pattern takes, is a product page that the ListingSource
    /// does not store and the crawl does not carry over from an earlier one.
    fn is_new_product(&self, link: &str) -> bool {
        !self.carried_products.contains(link)
            && self.stored_products.as_ref().is_some_and(|stored| {
                Url::parse(link).is_ok_and(|link| stored.known().page_of(&link).is_none())
            })
    }

    /// The redirect target `resolved` as Spider requests it, when Spider follows it.
    pub(super) fn redirect_target(&self, resolved: Url) -> Option<CrawledUrl> {
        self.rules.followed(resolved)
    }

    /// Records a followed redirect target of the page fetched as `page_url` as a found link, so a
    /// crawl that ends before fetching it carries it over. A redirect is no page of its own: its
    /// target counts as a link of the judged page that linked the redirect.
    pub(super) fn record_redirect_target(&self, page_url: &str, target: &CrawledUrl) {
        self.inherit_demotion(page_url, target);
        let linked_on = self
            .links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .found_on(page_url);
        let remembered = self.remember([target.as_url().as_str().to_string()], linked_on);
        // A redirect followed after the crawl stopped recording, from a sitemap seed, leaves the
        // page that linked it judged by its own links.
        if let Some(linked_on) = linked_on
            && !remembered.recording_stopped
        {
            self.close_judgement(linked_on, &remembered);
        }
        self.judge_redirect(page_url, target, &remembered);
    }

    /// Judges the URL `page_url`, which redirects to `target`, and the redirects that waited on
    /// it, by what `target` leads to: a shop can link the same page under endlessly many URLs that
    /// redirect to it, such as its sort variants, and only their own shape lets the crawl tell
    /// them apart. As a page is credited only for a product page it found first, a redirect is
    /// credited only for a target it led the crawl to first: a page the crawl had already found
    /// or delivered is unproductive, and a page the redirect found first waits until the crawl
    /// delivers it ([`Self::settle_redirects_to`]), then is judged however the crawl finally
    /// judges it. A redirect to a product page is not judged.
    fn judge_redirect(&self, page_url: &str, target: &CrawledUrl, remembered: &Remembered) {
        let Ok(redirecting) = Url::parse(page_url) else {
            return;
        };
        let target = target.as_url();
        // A redirect to a product page stands for that one product, as an alias the shop links
        // it under: the page that linked the alias is credited for it instead.
        let to_product = self.order.takes_product(target);
        let led_to = if to_product || remembered.uncounted {
            None
        } else if remembered.first_found.is_empty()
            || self
                .delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&CaseInsensitiveString::from(target.as_str()))
        {
            Some(RedirectLead::FoundPage)
        } else {
            Some(RedirectLead::Awaited)
        };
        // A redirect to a page of its own shape, such as its spelling with a trailing slash, is
        // that page, which the crawl judges itself.
        let unjudged = (self.judges_url(&redirecting)
            && !to_product
            && url_shape(&redirecting) != url_shape(target))
        .then(|| self.unjudged_page(&redirecting));
        let mut redirects = self
            .redirects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut leading = redirects.take_awaiting(redirecting.as_str());
        if remembered.recording_stopped {
            return;
        }
        leading.extend(unjudged.and_then(|page| redirects.open(page)));
        redirects.redirect_to(target, &leading);
        match led_to {
            Some(RedirectLead::Awaited) => redirects.wait_for(target.as_str(), leading),
            Some(led_to) => redirects.lead(&leading, led_to),
            None => redirects.lead(&leading, RedirectLead::UnjudgedPage),
        }
    }

    /// Marks the redirect `target` of a URL the crawl visits from the URLs of unproductive shapes
    /// as one of them: Spider fetches the target in the same batch, and the page it answers with
    /// is the one the crawl visited from those URLs.
    fn inherit_demotion(&self, page_url: &str, target: &CrawledUrl) {
        let mut demoted = self
            .demoted_seeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if demoted.len() < MAX_FOUND_LINKS
            && demoted.contains(&CaseInsensitiveString::from(page_url))
        {
            demoted.insert(CaseInsensitiveString::from(target.as_url().as_str()));
        }
    }

    /// Records the `stored` links, those not found before as found on the judged page
    /// `found_on`, and returns what became of them.
    fn remember(
        &self,
        stored: impl IntoIterator<Item = String>,
        found_on: Option<usize>,
    ) -> Remembered {
        let mut remembered = Remembered::default();
        if self.recording_stopped.load(Ordering::Relaxed) {
            remembered.recording_stopped = true;
            return remembered;
        }
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        for link in stored {
            match links.record(&link, &self.order, found_on, self.stored_products.is_some()) {
                LinkRecord::FirstFound { product } => {
                    remembered.first_found.push((link, product));
                }
                LinkRecord::Known => {}
                LinkRecord::Uncounted { product } => {
                    remembered.uncounted_product |= product;
                    remembered.uncounted = true;
                }
            }
        }
        remembered
    }

    /// The found links, each with its priority.
    pub(super) fn snapshot(&self) -> HashMap<String, FrontierPriority> {
        self.links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kept
            .iter()
            .map(|(url, link)| (url.clone(), link.found.priority))
            .collect()
    }

    /// Distinct links found beyond the most the crawl remembers.
    fn unrecorded(&self) -> usize {
        self.links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unrecorded
            .len()
    }

    /// Of the [unrecorded](Self::unrecorded) links, those not of an unproductive shape, and one
    /// more for those beyond what the crawl counts.
    fn unrecorded_productive(&self) -> usize {
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.unrecorded_productive + usize::from(links.uncounted)
    }

    /// The link, resolved against `base`, as Spider would request it (`FoundLinkDecoder`), when
    /// Spider follows it.
    fn stored_spelling(&self, base: &Url, link: &str) -> Option<String> {
        let decoded = html_escape::decode_html_entities(link);
        let resolved = base.join(decoded.trim()).ok()?;
        let stored = self.rules.followed(resolved)?;
        Some(stored.as_url().as_str().to_string())
    }
}

/// The distinct links a crawl found, at most `max_links`, each with its priority, judged once when
/// first found, and those beyond them, which are not kept but counted by their hash, so a crawl
/// whose links exceed the bound says so in bounded memory.
struct RecordedLinks {
    max_links: usize,
    kept: HashMap<String, KeptLink>,
    unrecorded: HashSet<u64>,
    /// Of `unrecorded`, the links not of an unproductive shape.
    unrecorded_productive: usize,
    /// Whether a link not of an unproductive shape went uncounted, beyond the most `unrecorded`
    /// counts.
    uncounted: bool,
    hasher: RandomState,
    /// Whether the product pattern took a kept link.
    took_product: bool,
}

/// A kept link: how it was judged when first found, and the judged page that linked it first.
#[derive(Debug, Clone, Copy)]
struct KeptLink {
    found: JudgedLink,
    found_on: Option<usize>,
}

/// What [`RecordedLinks::record`] made of a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkRecord {
    /// A link the crawl had not found before, kept or, beyond the most it remembers, counted.
    FirstFound { product: bool },
    /// Found before.
    Known,
    /// Beyond the most links the crawl counts, so it cannot tell whether it found it before.
    Uncounted { product: bool },
}

impl RecordedLinks {
    fn new(max_links: usize) -> Self {
        Self {
            max_links,
            kept: HashMap::new(),
            unrecorded: HashSet::new(),
            unrecorded_productive: 0,
            uncounted: false,
            hasher: RandomState::new(),
            took_product: false,
        }
    }

    /// Records `link`, found on the judged page `found_on` of a crawl that is `judging` pages.
    fn record(
        &mut self,
        link: &str,
        order: &FrontierOrder,
        found_on: Option<usize>,
        judging: bool,
    ) -> LinkRecord {
        if self.kept.contains_key(link) {
            return LinkRecord::Known;
        }
        if self.kept.len() < self.max_links {
            let found = order.judge(link, judging);
            self.took_product |= found.product;
            self.kept
                .insert(link.to_owned(), KeptLink { found, found_on });
            return LinkRecord::FirstFound {
                product: found.product,
            };
        }
        let hash = self.hasher.hash_one(link);
        if self.unrecorded.contains(&hash) {
            return LinkRecord::Known;
        }
        let found = order.judge(link, judging);
        let productive = found.priority != FrontierPriority::Unproductive;
        if self.unrecorded.len() < self.max_links {
            self.unrecorded.insert(hash);
            self.unrecorded_productive += usize::from(productive);
            self.took_product |= found.product;
            return LinkRecord::FirstFound {
                product: found.product,
            };
        }
        self.uncounted |= productive;
        LinkRecord::Uncounted {
            product: found.product,
        }
    }

    /// The judged page that linked the kept `link` first.
    fn found_on(&self, link: &str) -> Option<usize> {
        self.kept.get(link).and_then(|kept| kept.found_on)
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
    use super::*;
    use crate::network::robots::{DenyList, RobotsRules};
    use crate::spider::discovery::website_spider::configured_host_whitelist;

    fn url(path: &str) -> Url {
        Url::parse(&format!("https://shop.example{path}")).unwrap()
    }

    /// The rules Spider follows links by on a crawl of `https://shop.example/`.
    fn follow_rules(deny: &str) -> FollowRules {
        let root = url("/");
        let host_whitelist = Regex::new(&configured_host_whitelist(&root).unwrap()).unwrap();
        FollowRules::new(
            root,
            host_whitelist,
            Arc::new(RegexSet::new([deny]).unwrap()),
        )
    }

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

    fn spellings(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| url(path).to_string()).collect()
    }

    /// The carried frontier `paths`, longest-waiting first.
    fn carried(paths: &[&str]) -> FrontierSeeds {
        FrontierSeeds::split(spellings(paths), &FrontierOrder::default(), MAX_SEED_URLS)
    }

    fn seeded(seeds: &FrontierSeeds) -> Vec<String> {
        seeds.seeded().cloned().collect()
    }

    fn deferred(seeds: &FrontierSeeds) -> Vec<String> {
        seeds
            .carried()
            .skip(seeds.seeded().len())
            .map(|(_, url)| url.clone())
            .collect()
    }

    fn found_link_urls(found: &FoundLinks) -> HashSet<String> {
        found.snapshot().into_keys().collect()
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

    /// A frameset page has no anchor; its frames on the crawl's host are its links, under the
    /// same rules, and those Spider would not follow are not.
    #[test]
    fn should_record_the_frames_of_a_page_as_its_links_by_the_same_rules() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let html = br#"<html><head><base href="https://shop.example/frames/"></head>
            <frameset cols="20%,*"><frame src="navigation.htm"><frame src="/denied/inhalt.htm">
            <frame src="katalog.php?a=1&amp;amp;b=2">
            <frame src="https://antiquariat.example/shop.jsp"></frameset></html>"#;
        let framed =
            br#"<html><body><iframe src="../katalog/inhalt_1.htm"></iframe></body></html>"#;

        found.record("https://shop.example/", 200, html, &[]);
        found.record(
            "https://shop.example/frames/navigation.htm",
            200,
            framed,
            &[],
        );

        let mut recorded: Vec<String> = found.snapshot().into_keys().collect();
        recorded.sort();
        assert_eq!(
            recorded,
            spellings(&[
                "/frames/katalog.php?a=1&amp;b=2",
                "/frames/navigation.htm",
                "/katalog/inhalt_1.htm"
            ]),
            "resolved against the base, entities decoded once; neither the denied nor the other \
             host's frame"
        );
    }

    #[test]
    fn should_seed_the_next_priority_once_the_crawl_visited_the_pages() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let links: Vec<CaseInsensitiveString> = [
            "/category",
            "/category?Sortierung=2&af=20",
            "/category?Sortierung=2",
        ]
        .into_iter()
        .map(CaseInsensitiveString::from)
        .collect();
        found.record("https://shop.example/", 200, b"", &links);
        let carried = carried(&["/old", "/old?Sortierung=1"]);

        let first = found.next_batch(&carried, |_| false, MAX_SEED_URLS);
        let visited: HashSet<CaseInsensitiveString> = first
            .iter()
            .map(|url| CaseInsensitiveString::from(url.as_str()))
            .collect();
        let second = found.next_batch(&carried, |link| visited.contains(link), MAX_SEED_URLS);

        assert_eq!(first, spellings(&["/old", "/category"]));
        assert_eq!(
            second,
            spellings(&["/old?Sortierung=1", "/category?Sortierung=2"])
        );
    }

    /// A shop whose variants exceed the cap keeps its pages and drops the variants that combine
    /// the most parameters, even those it carried over from earlier crawls.
    #[test]
    fn should_drop_the_query_variants_with_the_most_parameters_first_beyond_the_cap() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let links: Vec<CaseInsensitiveString> = ["/new-category", "/category?page=2"]
            .into_iter()
            .map(CaseInsensitiveString::from)
            .collect();
        found.record("https://shop.example/", 200, b"", &links);
        let carried = carried(&["/category?Sortierung=1&af=10", "/category?Sortierung=1"]);
        let known = KnownPages::new(&url("/"), &CrawlSeeds::default());

        let discovery = found.frontier_within(&carried, &known, 3);

        assert_eq!(
            discovery.frontier,
            [
                url("/new-category"),
                url("/category?Sortierung=1"),
                url("/category?page=2")
            ],
            "{discovery:?}"
        );
        assert_eq!(discovery.dropped, 1, "{discovery:?}");
    }

    /// A frontier larger than one crawl's seeds is carried over whole, ahead of the links the
    /// crawl found; only what exceeds the cap is dropped, and counted.
    #[test]
    fn should_carry_deferred_urls_over_ahead_of_found_links_and_count_what_exceeds_the_cap() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let links: Vec<CaseInsensitiveString> = ["/found/1", "/found/2", "/found/3", "/seed/2"]
            .into_iter()
            .map(CaseInsensitiveString::from)
            .collect();
        found.record("https://shop.example/", 200, b"", &links);
        found.record_delivered("https://shop.example/seed/1");
        let carried = carried(&["/seed/1", "/seed/2", "/deferred/1"]);
        let known = KnownPages::new(&url("/"), &CrawlSeeds::default());

        let discovery = found.frontier_within(&carried, &known, 3);

        assert_eq!(
            discovery.frontier[..2],
            [url("/seed/2"), url("/deferred/1")],
            "{discovery:?}"
        );
        assert!(discovery.frontier[2].path().starts_with("/found/"));
        assert_eq!(discovery.dropped, 2, "{discovery:?}");
        let whole = found.frontier_within(&carried, &known, 10);
        assert_eq!(whole.frontier.len(), 5, "{whole:?}");
        assert_eq!(whole.dropped, 0);
    }

    /// Links beyond the most a crawl remembers are not kept but counted, each once, so the
    /// frontier they are missing from does not shrink silently.
    #[test]
    fn should_count_the_distinct_links_found_beyond_the_most_a_crawl_remembers() {
        let found = FoundLinks::bounded(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
            2,
        );
        let links: Vec<CaseInsensitiveString> = [
            "/found/1",
            "/found/2",
            "/found/3",
            "/found/1",
            "/found/4",
            "/found/3",
            "/denied/1",
        ]
        .into_iter()
        .map(CaseInsensitiveString::from)
        .collect();
        found.record("https://shop.example/", 200, b"", &links);
        let known = KnownPages::new(&url("/"), &CrawlSeeds::default());

        let discovery = found.frontier(&FrontierSeeds::default(), &known);

        let mut frontier = discovery.frontier.clone();
        frontier.sort();
        assert_eq!(
            frontier,
            [url("/found/1"), url("/found/2")],
            "{discovery:?}"
        );
        assert_eq!(discovery.unrecorded, 2, "{discovery:?}");
        assert_eq!(discovery.dropped, 0, "{discovery:?}");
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

    #[test]
    fn should_record_page_links_spider_follows_in_the_spelling_it_requests() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let links: Vec<CaseInsensitiveString> = [
            "item.php?id=1&amp;utm_source=x",
            "http://shop.example/product/5",
            "https://www.shop.example/product/2",
            "https://other.example/product/3",
            "https://shop.example/denied/4",
            "https://shop.example/cart",
            "mailto:shop@shop.example",
        ]
        .into_iter()
        .map(CaseInsensitiveString::from)
        .collect();

        found.record("https://shop.example/catalogue/", 200, b"", &links);

        assert_eq!(
            found_link_urls(&found),
            [
                "https://shop.example/catalogue/item.php?id=1".to_string(),
                "https://shop.example/product/5".to_string()
            ]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn should_count_each_known_product_page_linked_but_not_delivered_once() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        let links: Vec<CaseInsensitiveString> = [
            "/product/1",
            "/product/1/",
            "/product/2",
            "/product/3",
            "/category/1",
            "/old/1",
        ]
        .into_iter()
        .map(CaseInsensitiveString::from)
        .collect();
        found.record("https://shop.example/", 200, b"", &links);
        found.record_delivered("https://shop.example/product/2");
        let known = KnownPages::new(
            &url("/"),
            &CrawlSeeds {
                known: vec![url("/product/1"), url("/product/2"), url("/product/9")],
                retired: vec![url("/old/1")],
                ..CrawlSeeds::default()
            },
        );

        assert_eq!(found.skipped_known(&known), 1);
    }

    /// marrisantiqueglass.com: a nested listing page whose `<base>` names the shop's root links
    /// its products relatively from there.
    const NESTED_LISTING: &str = "https://shop.example/en-GB/latest-items_pg_904/page_904";
    const ROOT_BASE: &str =
        r#"<html><head><base href="https://shop.example/"></head><body></body></html>"#;

    fn nested_listing_links() -> Vec<CaseInsensitiveString> {
        ["en-GB/glass/vase/prod_13036", "en-GB/glass/bowl/prod_13037"]
            .into_iter()
            .map(CaseInsensitiveString::from)
            .collect()
    }

    #[test]
    fn should_resolve_links_against_the_page_base_when_counting_and_carrying_them_over() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        found.record_delivered(NESTED_LISTING);
        found.record(
            NESTED_LISTING,
            200,
            ROOT_BASE.as_bytes(),
            &nested_listing_links(),
        );
        let known = KnownPages::new(
            &url("/"),
            &CrawlSeeds {
                known: vec![url("/en-GB/glass/vase/prod_13036")],
                ..CrawlSeeds::default()
            },
        );

        assert_eq!(found.skipped_known(&known), 1);
        assert_eq!(
            found.frontier(&FrontierSeeds::default(), &known).frontier,
            [url("/en-GB/glass/bowl/prod_13037")]
        );
    }

    #[test]
    fn should_resolve_the_links_of_a_page_without_a_base_against_the_page_url() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            FrontierOrder::default(),
            None,
        );
        found.record(
            NESTED_LISTING,
            200,
            b"<html><head><title>Latest</title></head><body></body></html>",
            &nested_listing_links(),
        );

        assert_eq!(
            found_link_urls(&found),
            [
                "https://shop.example/en-GB/latest-items_pg_904/en-GB/glass/vase/prod_13036"
                    .to_string(),
                "https://shop.example/en-GB/latest-items_pg_904/en-GB/glass/bowl/prod_13037"
                    .to_string(),
            ]
            .into_iter()
            .collect()
        );
    }

    /// The order of a ListingSource whose product pages match `/product/` and whose earlier crawls
    /// found the pages of `unproductive` shapes leading to no new product page.
    fn order_demoting(unproductive: &[&str]) -> FrontierOrder {
        FrontierOrder::new(
            Some(ProductUrlPattern::parse(r"/product/").unwrap()),
            unproductive
                .iter()
                .map(|shape| {
                    let yields = crate::spider::discovery::url_shape::ShapeYield {
                        pages: 500,
                        productive_pages: 0,
                    };
                    ((*shape).to_owned(), yields)
                })
                .collect(),
        )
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

    /// A ListingSource storing `/product/stored-1/` whose crawl finds it first on a page linking
    /// no other product page, then `/product/new-1/` on its listing page first, and then on a
    /// trap page that opens an item on that listing.
    fn record_listing_then_trap_page(stored_products: bool) -> CrawlDiscovery {
        let known = || {
            KnownPages::new(
                &url("/"),
                &CrawlSeeds {
                    known: vec![url("/product/stored-1/")],
                    ..CrawlSeeds::default()
                },
            )
        };
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            order_demoting(&[]),
            stored_products.then(|| Arc::new(KnownPageAnswers::new(known()))),
        );
        let links = |paths: &[&str]| -> Vec<CaseInsensitiveString> {
            paths
                .iter()
                .map(|path| CaseInsensitiveString::from(*path))
                .collect()
        };
        found.record(
            "https://shop.example/maps/",
            200,
            b"",
            &links(&["/product/stored-1/"]),
        );
        found.record(
            "https://shop.example/map/africa-20/page-2/",
            200,
            b"",
            &links(&[
                "/product/new-1/",
                "/product/stored-1/",
                "/map/africa-20/1472/page-2/",
            ]),
        );
        found.record(
            "https://shop.example/map/africa-20/1472/page-2/",
            200,
            b"",
            &links(&[
                "/product/new-1/",
                "/product/stored-1/",
                "/map/africa-20/1472/page-3/",
            ]),
        );
        found.record(
            "https://shop.example/product/new-1/",
            200,
            b"",
            &links(&["/product/new-2/"]),
        );
        found.frontier(&FrontierSeeds::default(), &known())
    }

    #[test]
    fn should_judge_a_page_productive_only_when_it_links_a_product_page_found_first_and_not_stored()
    {
        let discovery = record_listing_then_trap_page(true);

        let mut judged: Vec<_> = discovery.shape_yields.iter().collect();
        judged.sort_by_key(|(shape, _)| *shape);
        let yields = |pages, productive_pages| crate::spider::discovery::url_shape::ShapeYield {
            pages,
            productive_pages,
        };
        assert_eq!(
            judged,
            [
                ("/map/{x}/{n}/{x}/", yields(1, 0)),
                ("/map/{x}/{x}/", yields(1, 1)),
                ("/maps/", yields(1, 0))
            ],
            "a stored product page is no new one, and the product page is judged by the pattern, \
             not by what it links"
        );
    }

    #[test]
    fn should_judge_no_page_when_the_crawl_does_not_know_the_stored_products() {
        assert!(record_listing_then_trap_page(false).shape_yields.is_empty());
    }

    fn page_links(paths: &[&str]) -> Vec<CaseInsensitiveString> {
        paths
            .iter()
            .map(|path| CaseInsensitiveString::from(*path))
            .collect()
    }

    /// The stored product pages of a ListingSource storing `/product/stored-1/`.
    fn stored_product_pages() -> KnownPages {
        KnownPages::new(
            &url("/"),
            &CrawlSeeds {
                known: vec![url("/product/stored-1/")],
                ..CrawlSeeds::default()
            },
        )
    }

    /// The found links of a crawl that knows the [stored product pages](stored_product_pages)
    /// and remembers at most `max_links` links.
    fn judging_found_links(max_links: usize) -> FoundLinks {
        judging_found_links_in(order_demoting(&[]), max_links)
    }

    fn judging_found_links_in(order: FrontierOrder, max_links: usize) -> FoundLinks {
        FoundLinks::bounded(
            Arc::new(follow_rules(r"/denied")),
            order,
            Some(Arc::new(KnownPageAnswers::new(stored_product_pages()))),
            max_links,
        )
    }

    /// What the crawl of `found` judged, by shape.
    fn judged_shapes(found: &FoundLinks) -> Vec<(String, u32, u32)> {
        let discovery = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
        let mut judged: Vec<_> = discovery
            .shape_yields
            .iter()
            .map(|(shape, yields)| (shape.to_owned(), yields.pages, yields.productive_pages))
            .collect();
        judged.sort();
        judged
    }

    #[test]
    fn should_judge_no_page_answered_with_an_error_or_a_redirect() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        found.record(
            "https://shop.example/list/page-2/",
            404,
            b"",
            &page_links(&["/list/page-3/"]),
        );
        found.record(
            "https://shop.example/list/page-4/",
            503,
            b"",
            &page_links(&["/list/page-5/"]),
        );
        found.record("https://shop.example/p/7", 301, b"", &[]);

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A shop that links its products through short URLs that redirect to the product page.
    #[test]
    fn should_credit_the_page_that_linked_a_redirect_to_a_new_product_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/list/page-2/",
            200,
            b"",
            &page_links(&["/p/7", "/product/stored-1/"]),
        );
        found.record("https://shop.example/p/7", 301, b"", &[]);
        let target = found.redirect_target(url("/product/new-7/")).unwrap();
        found.record_redirect_target("https://shop.example/p/7", &target);

        assert_eq!(judged_shapes(&found), [("/list/{x}/".to_owned(), 1, 1)]);
    }

    /// Records the page fetched as `page` redirecting to `target`, as the relay does.
    fn follow_redirect(found: &FoundLinks, page: &str, target: &str) {
        let page = format!("https://shop.example{page}");
        found.record_delivered(&page);
        found.record(&page, 302, b"", &[]);
        let target = found.redirect_target(url(target)).unwrap();
        found.record_redirect_target(&page, &target);
    }

    /// antiquariatkurz.de: every sort and page-size variant of a keyword page redirects to the
    /// keyword page, which the crawl already visited.
    #[test]
    fn should_judge_a_redirect_to_a_page_the_crawl_delivered_by_its_own_shape_as_unproductive() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record_delivered("https://shop.example/keyword/1/");
        found.record(
            "https://shop.example/keyword/1/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/keyword/1/?sort=year"]),
        );
        follow_redirect(&found, "/keyword/1/?sort=year", "/keyword/1/");

        assert_eq!(
            judged_shapes(&found),
            [
                ("/keyword/{n}/".to_owned(), 1, 0),
                ("/keyword/{n}/?sort".to_owned(), 1, 0)
            ]
        );
    }

    /// A shop that links its listing pages through URLs of an older scheme, which redirect to
    /// them: a redirect leads to what its target leads to.
    #[test]
    fn should_judge_a_redirect_as_the_page_it_leads_to_once_the_crawl_delivers_that_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        follow_redirect(&found, "/index.php?cat=2", "/category/2/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 2, 1),
                ("/index.php/?cat".to_owned(), 2, 1)
            ]
        );
    }

    /// A listing page the crawl credits only once a short URL it links redirects to a new
    /// product page credits the redirect that led to it too.
    #[test]
    fn should_judge_a_redirect_by_its_target_as_the_crawl_finally_judges_the_target() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/p/7", "/product/stored-1/"]),
        );
        follow_redirect(&found, "/p/7", "/product/new-7/");

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 1, 1),
                ("/index.php/?cat".to_owned(), 1, 1)
            ]
        );
    }

    /// As a page is credited only for a product page it found first, only the redirect that led
    /// the crawl to a page first is judged by it: the others led to a page already found.
    #[test]
    fn should_judge_only_the_redirect_that_found_its_target_first_by_the_target() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/index.php?cat=1", "/category/1/");
        follow_redirect(&found, "/cat.php?id=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/cat.php/?id".to_owned(), 1, 0),
                ("/category/{n}/".to_owned(), 1, 1),
                ("/index.php/?cat".to_owned(), 1, 1)
            ]
        );
    }

    /// A shop that answers a listing page's spelling without its trailing slash with a redirect
    /// to the slashed one: the redirect is the page itself, under the same shape, and judging
    /// it too would count the page twice or as unproductive.
    #[test]
    fn should_not_judge_a_redirect_to_a_page_of_its_own_shape() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/category/1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            200,
            b"",
            &page_links(&["/product/new-2/"]),
        );
        follow_redirect(&found, "/category/2", "/category/2/");

        assert_eq!(judged_shapes(&found), [("/category/{n}/".to_owned(), 2, 2)]);
    }

    /// A shop that turns the crawler away by redirecting every URL to its home page: the
    /// redirects say nothing of the pages their URLs name, and judged they would demote the
    /// shop's listing pages.
    #[test]
    fn should_not_judge_the_redirects_to_a_page_more_urls_redirect_to_than_a_shop_spells_one_page()
    {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record_delivered("https://shop.example/");
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        for index in 1..=MAX_REDIRECTS_TO_ONE_PAGE {
            follow_redirect(&found, &format!("/category/{index}/?page=2"), "/");
        }
        let pages = u32::try_from(MAX_REDIRECTS_TO_ONE_PAGE).unwrap();
        assert_eq!(
            judged_shapes(&found),
            [
                ("/".to_owned(), 1, 0),
                ("/category/{n}/?page".to_owned(), pages, 0)
            ],
            "a shop may spell one page under as many URLs"
        );

        follow_redirect(&found, "/category/0/?page=2", "/");

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A shop that links its products through aliases that redirect to the product page: an
    /// alias stands for one product, which in a grown catalogue is nearly always stored, so
    /// judging the aliases would demote the ones that lead to its new products too.
    #[test]
    fn should_not_judge_a_redirect_to_a_product_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        let aliases: Vec<String> = (1..=60).map(|id| format!("/item.php?id={id}")).collect();
        let links: Vec<&str> = aliases.iter().map(String::as_str).collect();
        found.record("https://shop.example/list/", 200, b"", &page_links(&links));
        for alias in &aliases {
            follow_redirect(&found, alias, "/product/stored-1/");
        }

        assert_eq!(judged_shapes(&found), [("/list/".to_owned(), 1, 0)]);
    }

    /// A chain that ends on a page of the first URL's own shape, such as a consent page that
    /// returns to the URL that redirected to it, leads to that page, which the crawl judges
    /// itself.
    #[test]
    fn should_not_judge_a_redirect_whose_chain_ends_on_a_page_of_its_own_shape() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/category/1", "/category.php?id=1");
        follow_redirect(&found, "/category.php?id=1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category.php/?id".to_owned(), 1, 1),
                ("/category/{n}/".to_owned(), 1, 1)
            ]
        );
    }

    #[test]
    fn should_judge_each_redirect_of_a_chain_as_the_page_it_ends_on() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/old/1", "/older/1");
        follow_redirect(&found, "/older/1", "/category/1/");
        found.record_delivered("https://shop.example/category/1/");
        found.record(
            "https://shop.example/category/1/",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [
                ("/category/{n}/".to_owned(), 1, 1),
                ("/old/{n}/".to_owned(), 1, 1),
                ("/older/{n}/".to_owned(), 1, 1)
            ]
        );
    }

    /// A redirect the crawl ended before following, or whose target answered with an error,
    /// led nowhere the crawl could tell.
    #[test]
    fn should_not_judge_a_redirect_whose_target_the_crawl_did_not_judge() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        follow_redirect(&found, "/old/1", "/category/1/");
        follow_redirect(&found, "/old/2", "/category/2/");
        found.record_delivered("https://shop.example/category/2/");
        found.record(
            "https://shop.example/category/2/",
            404,
            b"",
            &page_links(&["/product/new-2/"]),
        );

        assert_eq!(judged_shapes(&found), []);
    }

    /// Spelled with letters only, `index` names a listing page of a shape of its own.
    fn letters(mut index: usize) -> String {
        let mut name = String::new();
        loop {
            name.push(char::from(b'a' + u8::try_from(index % 26).unwrap()));
            index /= 26;
            if index == 0 {
                return name;
            }
        }
    }

    #[test]
    fn should_record_the_shapes_the_crawl_judged_most_pages_of_when_it_judged_too_many() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        for index in 0..2_000 {
            found.record(
                &format!("https://shop.example/artist-{}/", letters(index)),
                200,
                b"",
                &page_links(&["/product/stored-1/"]),
            );
        }
        for page in 0..60 {
            found.record(
                &format!("https://shop.example/map/africa-20/1472/page-{page}/"),
                200,
                b"",
                &page_links(&["/product/stored-1/"]),
            );
        }

        let judged = judged_shapes(&found);
        assert_eq!(judged.len(), 2_000);
        assert!(
            judged.contains(&("/map/{x}/{n}/{x}/".to_owned(), 60, 0)),
            "the trap judged last is kept"
        );
    }

    /// A large shop's pagination: every crawl walks its first pages from the root, whose products
    /// are stored, which would demote the deep pages of the same shape a crawl carries, where the
    /// shop's unstored products are; only the pages a crawl visits from its frontier count.
    #[test]
    fn should_record_what_only_the_pages_a_crawl_visited_from_its_frontier_led_to() {
        let carried = FrontierSeeds::split(
            spellings(&["/shop/page/501/"]),
            &order_demoting(&[]),
            MAX_SEED_URLS,
        );
        let found = judging_found_links(MAX_FOUND_LINKS)
            .found_before(&carried)
            .walking_from_root();
        for page in 1..=60 {
            let shallow = format!("https://shop.example/shop/page/{page}/");
            found.record_delivered(&shallow);
            found.record(&shallow, 200, b"", &page_links(&["/product/stored-1/"]));
        }
        let products = |link: &CaseInsensitiveString| link.inner().contains("/product/");
        let deep = found.next_batch(&carried, products, 1);
        assert_eq!(deep, spellings(&["/shop/page/501/"]));
        found.record_delivered(&deep[0]);
        found.record(&deep[0], 200, b"", &page_links(&["/product/stored-1/"]));

        assert_eq!(
            judged_shapes(&found),
            [("/shop/page/{n}/".to_owned(), 1, 0)]
        );
    }

    /// gillmark.com: products found late wait in the frontier behind older trap URLs; a trap page
    /// linking one leads to no new product page, an earlier crawl found it.
    #[test]
    fn should_judge_a_page_linking_only_carried_product_pages_unproductive() {
        let carried = FrontierSeeds::split(
            spellings(&["/product/carried-1/", "/map/africa-20/1472/page-2/"]),
            &order_demoting(&[]),
            MAX_SEED_URLS,
        );
        let found = judging_found_links(MAX_FOUND_LINKS).found_before(&carried);
        found.record(
            "https://shop.example/map/africa-20/1472/page-2/",
            200,
            b"",
            &page_links(&["/product/carried-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [("/map/{x}/{n}/{x}/".to_owned(), 1, 0)]
        );
    }

    /// A large shop's deep pagination, demoted by incremental crawls that walk only its first
    /// pages, whose products are all stored: a continuation whose pages of it lead to new products
    /// keeps the rest of it.
    #[test]
    fn should_not_rank_last_a_shape_whose_pages_this_crawl_found_new_products_on() {
        let order = || order_demoting(&["/c/deep/page/{n}/"]);
        let carried = FrontierSeeds::split(
            spellings(&["/c/deep/page/8", "/c/deep/page/9"]),
            &order(),
            MAX_SEED_URLS,
        );
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        found.record_delivered("https://shop.example/c/deep/page/7");
        found.record(
            "https://shop.example/c/deep/page/7",
            200,
            b"",
            &page_links(&["/product/new-7/", "/product/stored-1/"]),
        );

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.unproductive, 0, "{discovery:?}");
        assert!(!discovery.left_only_unproductive_urls());
        assert_eq!(
            discovery.frontier,
            [
                url("/c/deep/page/8"),
                url("/c/deep/page/9"),
                url("/product/new-7/")
            ]
        );
    }

    /// A shop's deep pagination, demoted by root walks that reach only its shallow pages, whose
    /// products are stored: the continuation judges hundreds of shallow pages again, then visits
    /// two deep pages from the unproductive tier, which lead to new products, so it keeps the rest
    /// of the shape however many shallow pages it judged.
    #[test]
    fn should_keep_a_demoted_shape_whose_pages_visited_from_its_tier_led_to_new_products() {
        let order = || order_demoting(&["/shop/page/{n}/"]);
        let carried = FrontierSeeds::split(
            spellings(&["/shop/page/501/", "/shop/page/502/", "/shop/page/503/"]),
            &order(),
            MAX_SEED_URLS,
        );
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        for page in 1..=300 {
            let shallow = format!("https://shop.example/shop/page/{page}/");
            found.record_delivered(&shallow);
            found.record(&shallow, 200, b"", &page_links(&["/product/stored-1/"]));
        }
        let products = |link: &CaseInsensitiveString| link.inner().contains("/product/");
        let tier = found.next_batch(&carried, products, 2);
        assert_eq!(tier, spellings(&["/shop/page/501/", "/shop/page/502/"]));
        for (page, product) in tier.iter().zip(["/product/new-501/", "/product/new-502/"]) {
            found.record_delivered(page);
            found.record(page, 200, b"", &page_links(&[product]));
            found.record_delivered(url(product).as_str());
        }

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.frontier, [url("/shop/page/503/")]);
        assert_eq!(discovery.unproductive, 0, "{discovery:?}");
        assert!(!discovery.left_only_unproductive_urls());
    }

    /// antiquariatkurz.de: a continuation whose unproductive tier holds the sort variants of
    /// keyword pages, which redirect to the keyword pages, confirms their shape from the
    /// redirects it visits from the tier and leaves only unproductive URLs.
    #[test]
    fn should_confirm_a_demoted_shape_from_the_redirects_the_crawl_visits_from_its_tier() {
        let order = || order_demoting(&["/keyword/{n}/?sort"]);
        let tier: Vec<String> = (1..=70)
            .map(|keyword| url(&format!("/keyword/{keyword}/?sort=year")).to_string())
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        let products = |link: &CaseInsensitiveString| link.inner().contains("/product/");
        let batch = found.next_batch(&carried, products, 60);
        assert_eq!(batch.len(), 60);
        for variant in &batch {
            let variant = Url::parse(variant).unwrap();
            let keyword = variant.path();
            let query = variant.query().unwrap();
            follow_redirect(&found, &format!("{keyword}?{query}"), keyword);
            let keyword = url(keyword).to_string();
            found.record_delivered(&keyword);
            found.record(&keyword, 200, b"", &page_links(&["/product/stored-1/"]));
        }

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.unproductive, 10, "{discovery:?}");
        assert!(discovery.left_only_unproductive_urls(), "{discovery:?}");
    }

    /// A continuation that ran out of time before it reached its unproductive tier knows of the
    /// tier only the pages earlier crawls sampled, maybe a trap's and not a deep pagination's: it
    /// leaves only unproductive URLs once it found each shape among them unproductive itself, from
    /// enough pages it visited from those URLs.
    #[test]
    fn should_leave_only_unproductive_urls_once_the_crawl_found_each_of_their_shapes_unproductive()
    {
        let order = || order_demoting(&["/map/{x}/{n}/{x}/", "/shop/page/{n}/"]);
        let mut tier: Vec<String> = (1..=60)
            .map(|item| url(&format!("/map/a-1/{item}/page-2/")).to_string())
            .collect();
        tier.extend(spellings(&["/shop/page/501/"]));
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        let visit = |skipped: &str, limit: usize| {
            let skip = |link: &CaseInsensitiveString| {
                link.inner().contains("/product/") || link.inner().contains(skipped)
            };
            for page in found.next_batch(&carried, skip, limit) {
                found.record_delivered(&page);
                found.record(&page, 200, b"", &page_links(&["/product/stored-1/"]));
            }
            found.frontier(&carried, &stored_product_pages())
        };

        let not_reached = found.frontier(&carried, &stored_product_pages());
        assert_eq!(not_reached.unproductive, 61, "{not_reached:?}");
        assert!(!not_reached.left_only_unproductive_urls());

        let too_few = visit("/shop/", 49);
        assert_eq!(too_few.unproductive, 12, "{too_few:?}");
        assert!(!too_few.left_only_unproductive_urls(), "{too_few:?}");

        let trap_found = visit("/shop/", 1);
        assert_eq!(trap_found.unproductive, 11, "{trap_found:?}");
        assert!(
            !trap_found.left_only_unproductive_urls(),
            "the pagination's page is of a shape the crawl did not judge"
        );

        let pagination_visited = visit("/map/", 1);
        assert_eq!(
            pagination_visited.unproductive, 10,
            "{pagination_visited:?}"
        );
        assert!(
            pagination_visited.left_only_unproductive_urls(),
            "{pagination_visited:?}"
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

    /// A crawl completes only once it confirmed each shape it leaves unproductive itself, so the
    /// tier hands out the URLs of shapes it has not confirmed yet first: the atlas pages the map
    /// pages of a trap link are visited before the rest of the maps, whose shape the crawl
    /// confirmed, and are reached in the same crawl.
    #[test]
    fn should_hand_out_the_unproductive_urls_of_shapes_the_crawl_has_not_confirmed_first() {
        let order = || order_demoting(&["/map/{x}/{n}/{x}/", "/atlas/{n}/"]);
        let tier: Vec<String> = (1..=300)
            .map(|item| url(&format!("/map/a-1/{item}/page-2/")).to_string())
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        let mut visited = HashSet::new();
        let mut visit = || {
            let skip = |link: &CaseInsensitiveString| {
                link.inner().contains("/product/") || visited.contains(link)
            };
            let batch = found.next_batch(&carried, skip, MAX_SEED_URLS);
            for page in &batch {
                let mut links = vec!["/product/stored-1/".to_owned()];
                if let Some(map) = page.strip_prefix("https://shop.example/map/a-1/") {
                    links.push(format!("/atlas/{}", map.replace("page-2/", "")));
                }
                let links: Vec<&str> = links.iter().map(String::as_str).collect();
                found.record_delivered(page);
                found.record(page, 200, b"", &page_links(&links));
                visited.insert(CaseInsensitiveString::from(page.as_str()));
            }
            batch
        };

        let first = visit();
        assert!(first.iter().all(|page| page.contains("/map/")), "{first:?}");
        let second = visit();

        assert!(
            second.iter().all(|page| page.contains("/atlas/")),
            "{second:?}"
        );
        let discovery = found.frontier(&carried, &stored_product_pages());
        assert_eq!(discovery.unproductive, 200, "{discovery:?}");
        assert!(discovery.left_only_unproductive_urls(), "{discovery:?}");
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

    /// A trap of more shapes than a batch holds: the next batch starts with the shapes the crawl
    /// judged fewest pages of, so a shape the last batch had no room for is not left waiting
    /// behind the ones it served.
    #[test]
    fn should_start_each_unproductive_batch_with_the_shapes_the_crawl_judged_fewest_pages_of() {
        let order = || order_demoting(&["/map/{x}/{n}/{x}/", "/plate/{n}/", "/atlas/{n}/"]);
        let tier: Vec<String> = ["/map/a-1/{}/page-2/", "/plate/{}/", "/atlas/{}/"]
            .iter()
            .flat_map(|path| (1..=3).map(move |item| url(&path.replace("{}", &item.to_string()))))
            .map(|url| url.to_string())
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        let first = found.next_batch(&carried, |_| false, 2);
        for page in &first {
            found.record_delivered(page);
            found.record(page, 200, b"", &page_links(&["/product/stored-1/"]));
        }
        let visited: HashSet<CaseInsensitiveString> = first
            .iter()
            .map(|page| CaseInsensitiveString::from(page.as_str()))
            .collect();

        let skip = |link: &CaseInsensitiveString| {
            link.inner().contains("/product/") || visited.contains(link)
        };

        let second = found.next_batch(&carried, skip, 2);

        assert_eq!(first, spellings(&["/map/a-1/1/page-2/", "/plate/1/"]));
        assert_eq!(second[0], url("/atlas/1/").to_string());
    }

    /// A trap of one busy shape and smaller ones behind it, as a bookshop's author pages and their
    /// sort and page-size variants (antiquariatkurz.de): each batch shares its URLs among the
    /// shapes the crawl has not confirmed yet, so the crawl confirms every shape in the pages each
    /// needs instead of spending them on the busiest one.
    #[test]
    fn should_share_each_unproductive_batch_among_the_shapes_the_crawl_has_not_confirmed() {
        let order = || order_demoting(&["/map/{x}/{n}/{x}/", "/plate/{n}/", "/atlas/{n}/"]);
        let mut tier: Vec<String> = (1..=300)
            .map(|item| url(&format!("/map/a-1/{item}/page-2/")).to_string())
            .collect();
        tier.extend((1..=60).map(|item| url(&format!("/plate/{item}/")).to_string()));
        tier.extend((1..=60).map(|item| url(&format!("/atlas/{item}/")).to_string()));
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        let mut visited = HashSet::new();
        for _ in 0..2 {
            let skip = |link: &CaseInsensitiveString| {
                link.inner().contains("/product/") || visited.contains(link)
            };
            for page in found.next_batch(&carried, skip, MAX_SEED_URLS) {
                found.record_delivered(&page);
                found.record(&page, 200, b"", &page_links(&["/product/stored-1/"]));
                visited.insert(CaseInsensitiveString::from(page.as_str()));
            }
        }

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.unproductive, 220, "{discovery:?}");
        assert!(discovery.left_only_unproductive_urls(), "{discovery:?}");
    }

    /// A crawl rarely finishes its unproductive tier: handed out in small batches, a listing page a
    /// trap page links is visited after the batch that found it, not after the whole tier, so it
    /// does not keep the crawl from completing.
    #[test]
    fn should_hand_out_the_unproductive_tier_in_batches_after_which_the_pages_it_links_come_first()
    {
        let order = || order_demoting(&["/map/{x}/{n}/{x}/"]);
        let tier: Vec<String> = (1..=300)
            .map(|item| url(&format!("/map/a-1/{item}/page-2/")).to_string())
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);

        let first = found.next_batch(&carried, |_| false, MAX_SEED_URLS);
        assert_eq!(first.len(), MAX_UNPRODUCTIVE_BATCH_URLS);
        found.record_delivered(&first[0]);
        found.record(&first[0], 200, b"", &page_links(&["/map/c-3/page-1/"]));
        let visited: HashSet<CaseInsensitiveString> = first
            .iter()
            .map(|page| CaseInsensitiveString::from(page.as_str()))
            .collect();

        let second = found.next_batch(&carried, |link| visited.contains(link), MAX_SEED_URLS);
        assert_eq!(second, spellings(&["/map/c-3/page-1/"]));
    }

    /// An art dealer whose artist pages are each a shape of their own: a demoted shape whose page
    /// this crawl found a new product through is kept, however many busier shapes the crawl
    /// judged beyond the most it records.
    #[test]
    fn should_keep_a_demoted_shape_that_led_to_new_products_beyond_the_shapes_a_crawl_records() {
        let order = || order_demoting(&["/c/deep/page/{n}/"]);
        let carried = FrontierSeeds::split(spellings(&["/c/deep/page/9"]), &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        for index in 0..2_000 {
            let artist = format!("https://shop.example/artist-{}/", letters(index));
            for _ in 0..2 {
                found.record(&artist, 200, b"", &page_links(&["/product/stored-1/"]));
            }
        }
        found.record_delivered("https://shop.example/c/deep/page/7");
        found.record(
            "https://shop.example/c/deep/page/7",
            200,
            b"",
            &page_links(&["/product/new-7/"]),
        );
        found.record_delivered(url("/product/new-7/").as_str());

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.frontier, [url("/c/deep/page/9")]);
        assert_eq!(discovery.unproductive, 0, "{discovery:?}");
        assert_eq!(discovery.shape_yields.len(), 2_000);
    }

    /// A sort order demoted by earlier crawls whose pages lead this crawl to new products again:
    /// its URLs are ranked as the query variants they are, not ahead of them.
    #[test]
    fn should_rank_the_query_urls_of_a_shape_this_crawl_found_new_products_through_as_variants() {
        let order = || order_demoting(&["/c/list/?sort"]);
        let carried = FrontierSeeds::split(
            spellings(&["/c/b", "/c/c?page=2", "/c/list?sort=price"]),
            &order(),
            MAX_SEED_URLS,
        );
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        found.record_delivered("https://shop.example/c/list?sort=name");
        found.record(
            "https://shop.example/c/list?sort=name",
            200,
            b"",
            &page_links(&["/product/new-1/"]),
        );
        found.record_delivered(url("/product/new-1/").as_str());

        let discovery = found.frontier(&carried, &stored_product_pages());

        assert_eq!(discovery.unproductive, 0, "{discovery:?}");
        assert_eq!(
            discovery.frontier,
            [url("/c/b"), url("/c/c?page=2"), url("/c/list?sort=price")]
        );
    }

    /// A trap larger than the crawl's memory: links of its shape beyond that memory would only be
    /// set aside, so they do not keep the crawl from completing; any other link does.
    #[test]
    fn should_count_the_unrecorded_links_of_shapes_that_are_not_unproductive() {
        let found = judging_found_links_in(order_demoting(&["/map/{x}/{n}/{x}/"]), 2);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/map/africa-20/1472/page-2/"]),
        );
        found.record(
            "https://shop.example/map/africa-20/1472/page-2/",
            200,
            b"",
            &page_links(&["/map/africa-20/1472/page-3/"]),
        );

        let mut trap_only = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
        trap_only.confirmed_unproductive = trap_only.unproductive;
        assert_eq!(
            (trap_only.unrecorded, trap_only.unrecorded_productive),
            (1, 0)
        );
        assert!(trap_only.left_only_unproductive_urls(), "{trap_only:?}");

        found.record(
            "https://shop.example/map/africa-20/1472/page-3/",
            200,
            b"",
            &page_links(&["/map/africa-20/page-3/"]),
        );
        let listing_unrecorded = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
        assert_eq!(
            (
                listing_unrecorded.unrecorded,
                listing_unrecorded.unrecorded_productive
            ),
            (2, 1)
        );
        assert!(!listing_unrecorded.left_only_unproductive_urls());

        found.record(
            "https://shop.example/map/africa-20/1472/page-4/",
            200,
            b"",
            &page_links(&["/map/africa-20/1472/page-5/"]),
        );
        let trap_uncounted = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
        assert_eq!(
            (
                trap_uncounted.unrecorded,
                trap_uncounted.unrecorded_productive
            ),
            (2, 1),
            "a trap link beyond what the crawl counts would only be set aside"
        );

        found.record(
            "https://shop.example/map/africa-20/1472/page-5/",
            200,
            b"",
            &page_links(&["/map/europe-31/page-2/"]),
        );
        let listing_uncounted = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
        assert_eq!(
            (
                listing_uncounted.unrecorded,
                listing_uncounted.unrecorded_productive
            ),
            (2, 2),
            "one more stands for the other links beyond what the crawl counts"
        );
    }

    /// The relay judges a page while the crawl turns to the sitemap seeds, after which it records
    /// no link: the page's links are unknown, not unproductive.
    #[test]
    fn should_judge_no_page_whose_links_came_after_the_crawl_stopped_recording() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/"]),
        );
        let page = found.open_judgement(&url("/list/page-2/"));
        found.stop_recording();
        let remembered = found.remember(vec![url("/product/new-1/").to_string()], Some(page));
        found.close_judgement(page, &remembered);

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A sitemap seed the crawl visits after it stopped recording redirects: the page that linked
    /// the seed was judged by its own links, which a redirect it does not record cannot change.
    #[test]
    fn should_keep_the_judgement_of_a_page_whose_link_redirected_after_the_crawl_stopped_recording()
    {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/old-1/"]),
        );
        found.stop_recording();
        let target = found
            .redirect_target(url("/product/new-1/"))
            .expect("Spider follows the target");
        found.record_redirect_target("https://shop.example/old-1/", &target);

        assert_eq!(judged_shapes(&found), [("/".to_owned(), 1, 0)]);
    }

    /// A trap larger than the crawl's memory: a page linking siblings beyond it is still judged,
    /// since a link the product pattern does not take is no new product page, and a new product
    /// page the crawl counted beyond its memory credits the page that linked it first.
    #[test]
    fn should_judge_a_page_whose_links_beyond_the_crawls_memory_it_counted() {
        let found = judging_found_links(2);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/list/page-2/"]),
        );
        found.record(
            "https://shop.example/list/page-2/",
            200,
            b"",
            &page_links(&["/list/page-3/", "/product/new-1/"]),
        );
        found.record(
            "https://shop.example/list/page-3/",
            200,
            b"",
            &page_links(&["/list/page-4/", "/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [("/".to_owned(), 1, 0), ("/list/{x}/".to_owned(), 2, 1)]
        );
    }

    /// A redirect is no page of its own: a target beyond what the crawl counts may be a new
    /// product page of the page that linked the redirect, which is not judged then.
    #[test]
    fn should_judge_no_page_whose_redirect_led_beyond_what_the_crawl_counts() {
        let found = judging_found_links(2);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/old-1/"]),
        );
        found.record(
            "https://shop.example/other/",
            200,
            b"",
            &page_links(&["/a-1/", "/b-1/"]),
        );
        let target = found
            .redirect_target(url("/product/new-1/"))
            .expect("Spider follows the target");
        found.record_redirect_target("https://shop.example/old-1/", &target);

        assert_eq!(
            judged_shapes(&found),
            [("/other/".to_owned(), 1, 0)],
            "the root's redirect led to a product page the crawl could not count"
        );
    }

    #[test]
    fn should_judge_no_page_that_linked_a_product_page_beyond_what_the_crawl_counts() {
        let found = judging_found_links(2);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/product/stored-1/", "/list/page-2/"]),
        );
        found.record(
            "https://shop.example/list/page-2/",
            200,
            b"",
            &page_links(&["/list/page-3/", "/list/page-4/", "/product/new-1/"]),
        );

        assert_eq!(
            judged_shapes(&found),
            [("/".to_owned(), 1, 0)],
            "the listing page's new product page went uncounted"
        );
    }

    /// A shop that changed its URL scheme: the stored pattern takes none of the crawl's links,
    /// which would make every page look unproductive.
    #[test]
    fn should_judge_nothing_when_the_product_pattern_took_no_link_the_crawl_found() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        found.record(
            "https://shop.example/",
            200,
            b"",
            &page_links(&["/list/page-2/", "/item/new-1/"]),
        );
        found.record(
            "https://shop.example/list/page-2/",
            200,
            b"",
            &page_links(&["/item/new-2/"]),
        );

        assert_eq!(judged_shapes(&found), []);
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

    #[test]
    fn should_set_aside_the_urls_of_unproductive_shapes_a_complete_crawl_left() {
        let found = FoundLinks::new(
            Arc::new(follow_rules(r"/denied")),
            order_demoting(&["/map/{x}/{n}/{x}/"]),
            None,
        );
        found.record(
            "https://shop.example/",
            200,
            b"",
            &[
                CaseInsensitiveString::from("/map/africa-20/1472/page-2/"),
                CaseInsensitiveString::from("/map/africa-20/page-2/"),
            ],
        );
        let known = KnownPages::new(&url("/"), &CrawlSeeds::default());

        let carried = FrontierSeeds::split(
            spellings(&["/map/europe-31/88/page-9/"]),
            &order_demoting(&["/map/{x}/{n}/{x}/"]),
            MAX_SEED_URLS,
        );

        let mut discovery = found.frontier(&carried, &known);
        assert_eq!(discovery.unproductive, 2, "{discovery:?}");
        assert!(discovery.has_productive_urls_left());
        assert!(!discovery.left_only_unproductive_urls());

        discovery
            .frontier
            .retain(|url| url.path() != "/map/africa-20/page-2/");
        discovery.confirmed_unproductive = discovery.unproductive;
        assert!(!discovery.has_productive_urls_left());
        assert!(discovery.left_only_unproductive_urls());

        discovery.set_aside_unproductive();
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
        assert_eq!((discovery.unproductive, discovery.set_aside), (0, 2));
    }
}
