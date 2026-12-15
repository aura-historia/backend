//! The links a crawl finds and what the pages it delivers lead to: the found links a crawl
//! that ends early carries over, the batches of seeds it visits after its walk from the root,
//! and, by URL shape, which pages led it to new product pages
//! (`docs/crawler/scheduling-and-retries.md#unproductive-url-shapes`).

use spider::CaseInsensitiveString;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use url::Url;

use super::{
    CrawlDiscovery, FollowRules, FrontierOrder, FrontierPriority, FrontierSeeds, JudgedLink,
    MAX_FOUND_LINKS, MAX_FRONTIER_URLS, RankedUrl, distinct_shapes, next_batch, query_priority,
    sort_by_priority, unvisited,
};
use crate::spider::discovery::known_pages::{KnownPage, KnownPageAnswers, KnownPages};
use crate::spider::discovery::page_base::link_base;
use crate::spider::discovery::page_sources::page_sources;
use crate::spider::discovery::redirects::is_redirect;
use crate::spider::discovery::url_shape::{ShapeYields, url_shape};

mod followed_redirects;
mod frontier_yield;

use followed_redirects::JudgedRedirects;
use frontier_yield::FrontierYield;
pub use frontier_yield::FrontierYieldCounts;

/// The links on the pages a crawl delivered, in the spelling the crawler stores, so what the
/// crawl did not reach can carry over. Spider reports a page's links with the page; it hands its
/// link callback only the links it goes on to fetch.
#[derive(Clone)]
pub(in crate::spider::discovery) struct FoundLinks {
    rules: Arc<FollowRules>,
    order: Arc<FrontierOrder>,
    links: Arc<Mutex<RecordedLinks>>,
    /// The pages Spider delivered. Spider counts a link visited once it starts
    /// the fetch, also when its crawl ended before the page arrived.
    delivered: Arc<Mutex<HashSet<CaseInsensitiveString>>>,
    /// Set once the crawl turns to the sitemap seeds ([`Self::stop_recording`]).
    recording_stopped: Arc<AtomicBool>,
    /// The product pages the ListingSource stores, when the crawl knows them and so judges what
    /// the pages of each URL shape lead to ([`CrawlSeeds::knows_stored_products`](super::CrawlSeeds::knows_stored_products)).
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
    /// What the pages the crawl fetched from its frontier met of product pages
    /// ([`Self::frontier_yield`]).
    frontier_yield: Arc<Mutex<FrontierYield>>,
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
    pub(in crate::spider::discovery) fn new(
        rules: Arc<FollowRules>,
        order: FrontierOrder,
        stored_products: Option<Arc<KnownPageAnswers>>,
    ) -> Self {
        Self::bounded(rules, order, stored_products, MAX_FOUND_LINKS)
    }

    /// Records at most `max_links` distinct links, and counts at most as many beyond them.
    pub(super) fn bounded(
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
            frontier_yield: Arc::default(),
        }
    }

    /// Takes the product pages among the `carried` frontier for found before this crawl: an
    /// earlier crawl found them, so a page that links one leads to no new product page.
    pub(in crate::spider::discovery) fn found_before(mut self, carried: &FrontierSeeds) -> Self {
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
    pub(in crate::spider::discovery) fn walking_from_root(self) -> Self {
        self.walking_from_root.store(true, Ordering::Relaxed);
        self
    }

    pub(in crate::spider::discovery) fn record_delivered(&self, page_url: &str) {
        let mut delivered = self
            .delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if delivered.len() < MAX_FOUND_LINKS {
            delivered.insert(CaseInsensitiveString::from(page_url));
        }
    }

    /// Whether the crawl counts what the pages it delivers meet of product pages: it has a
    /// product pattern, has left its walk from the root and has not turned to the sitemap seeds.
    fn tallies_frontier_yield(&self) -> bool {
        self.order.product_pattern.is_some()
            && !self.walking_from_root.load(Ordering::Relaxed)
            && !self.recording_stopped.load(Ordering::Relaxed)
    }

    /// What the pages the crawl fetched from its frontier, after its walk from the root, met of
    /// product pages: the pages whose links it records, redirects aside, and the distinct product
    /// pages they were, linked or redirected to, stored or not
    /// (`docs/crawler/scheduling-and-retries.md#unproductive-truncation`).
    pub(in crate::spider::discovery) fn frontier_yield(&self) -> FrontierYieldCounts {
        self.frontier_yield
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .counts()
    }

    /// Counts the page fetched from the frontier as `page_url`, answered with `status_code`, and
    /// the product pages among it and its `stored` links. A redirect is no page: its target is
    /// counted once recorded ([`Self::tally_redirect_target`]). A page the pattern takes counts
    /// as a product page only when the shop answered it as a page, so a trap below product paths
    /// that answers errors meets none.
    fn tally_frontier_page(&self, page_url: &Url, status_code: u16, stored: &[String]) {
        if !self.tallies_frontier_yield() || is_redirect(status_code) {
            return;
        }
        let mut tally = self
            .frontier_yield
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        tally.record_page();
        if (200..300).contains(&status_code) && self.order.takes_product(page_url) {
            tally.record_product_page(page_url, MAX_FOUND_LINKS);
        }
        for link in stored.iter().filter_map(|link| Url::parse(link).ok()) {
            if self.order.takes_product(&link) {
                tally.record_product_page(&link, MAX_FOUND_LINKS);
            }
        }
    }

    /// Counts the `target` of a redirect the crawl followed from its frontier as a product page
    /// met when the pattern takes it: a shop that links its products under aliases redirecting
    /// to them meets them through the redirects.
    fn tally_redirect_target(&self, target: &Url) {
        if self.tallies_frontier_yield() && self.order.takes_product(target) {
            self.frontier_yield
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record_product_page(target, MAX_FOUND_LINKS);
        }
    }

    /// The next batch of seeds: of the carried frontier and the found links whose page the crawl
    /// neither delivered nor `visited` counts, each once, at most `limit` of the highest
    /// [priority](FrontierPriority), the carried frontier first; of the unproductive tier fewer,
    /// only those of shapes the crawl has not confirmed unproductive while there are any
    /// ([`next_batch`]). A page arrives in the spelling the crawler stores, which differs from the
    /// link Spider counts visited when the link carried parameters that do not identify the page. A
    /// batch of unproductive URLs is remembered, so the crawl tells the pages it visits from them.
    pub(in crate::spider::discovery) fn next_batch(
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
    pub(in crate::spider::discovery) fn unvisited_among<'a>(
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
    pub(in crate::spider::discovery) fn stop_recording(&self) {
        self.recording_stopped.store(true, Ordering::Relaxed);
    }

    /// The carried frontier and the found links whose page the crawl neither delivered nor
    /// already knew, at most [`MAX_FRONTIER_URLS`].
    pub(in crate::spider::discovery) fn frontier(
        &self,
        carried: &FrontierSeeds,
        known: &KnownPages,
    ) -> CrawlDiscovery {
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
        let unproductive_shapes: Vec<String> =
            unproductive.iter().map(|url| url_shape(url)).collect();
        let shapes = distinct_shapes(unproductive_shapes.iter().map(String::as_str));
        CrawlDiscovery {
            unproductive: unproductive.len(),
            confirmed_unproductive: unproductive_shapes
                .iter()
                .filter(|shape| judged.demoted.confirms_unproductive(shape, shapes))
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
    pub(in crate::spider::discovery) fn skipped_known(&self, known: &KnownPages) -> usize {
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
    pub(in crate::spider::discovery) fn record<'a>(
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
        self.tally_frontier_page(&page_url, status_code, &stored);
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
    pub(in crate::spider::discovery) fn snapshot(&self) -> HashMap<String, FrontierPriority> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::discovery::frontier::test_support::*;
    use crate::spider::discovery::frontier::{
        CrawlSeeds, MAX_SEED_URLS, MAX_UNPRODUCTIVE_BATCH_URLS,
    };

    fn found_link_urls(found: &FoundLinks) -> HashSet<String> {
        found.snapshot().into_keys().collect()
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

    /// antikum.de: the walk from the root meets the shop's stored products, the nested pages the
    /// crawl then visits from its frontier meet none; only those count for the product share.
    #[test]
    fn should_count_what_only_the_pages_fetched_from_the_frontier_met_of_product_pages() {
        let carried = FrontierSeeds::split(
            spellings(&["/a/b/a/1/", "/a/b/a/2/", "/listing/9/"]),
            &order_demoting(&[]),
            MAX_SEED_URLS,
        );
        let found = judging_found_links(MAX_FOUND_LINKS)
            .found_before(&carried)
            .walking_from_root();
        let root = "https://shop.example/";
        found.record_delivered(root);
        found.record(
            root,
            200,
            b"",
            &page_links(&["/product/stored-1/", "/product/2/"]),
        );
        let stored_product = "https://shop.example/product/stored-1/";
        found.record_delivered(stored_product);
        found.record(stored_product, 200, b"", &[]);
        assert_eq!(found.frontier_yield(), FrontierYieldCounts::default());

        let batch = found.next_batch(&carried, |_| false, MAX_SEED_URLS);
        for page in batch.iter().filter(|page| page.contains("/a/b/a/")) {
            found.record_delivered(page);
            found.record(page, 404, b"", &[]);
        }
        let listing = "https://shop.example/listing/9/";
        found.record_delivered(listing);
        found.record(
            listing,
            200,
            b"",
            &page_links(&["/product/stored-1", "/product/3/"]),
        );
        let new_product = "https://shop.example/product/4/";
        found.record_delivered(new_product);
        found.record(new_product, 200, b"", &[]);

        assert_eq!(
            found.frontier_yield(),
            FrontierYieldCounts {
                pages: 4,
                product_pages: 3,
            }
        );
    }

    /// A redirect is no page, but a product page it leads to is met; a URL the pattern takes that
    /// answers an error is no product page; nothing counts once the crawl turns to its sitemap
    /// seeds.
    #[test]
    fn should_count_redirect_targets_but_no_redirect_error_or_sitemap_seed_page() {
        let found = judging_found_links(MAX_FOUND_LINKS);
        let alias = "https://shop.example/product_info.php?products_id=7";
        found.record(alias, 301, b"", &[]);
        let target = found.redirect_target(url("/product/seo-7/")).unwrap();
        found.record_redirect_target(alias, &target);
        found.record("https://shop.example/product/8/impressum/", 404, b"", &[]);

        assert_eq!(
            found.frontier_yield(),
            FrontierYieldCounts {
                pages: 1,
                product_pages: 1,
            }
        );
        found.stop_recording();
        found.record("https://shop.example/product/9/", 200, b"", &[]);
        assert_eq!(
            found.frontier_yield().pages,
            1,
            "sitemap seeds do not count"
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

    /// A crawl completes only once it confirmed each shape it leaves unproductive itself, so the
    /// tier hands out only the URLs of shapes it has not confirmed yet while there are any: the
    /// atlas pages the map pages of a trap link are visited before the rest of the maps, whose
    /// shape the crawl confirmed, and are reached in the same crawl.
    #[test]
    fn should_hand_out_only_the_unproductive_urls_of_shapes_the_crawl_has_not_confirmed() {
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

    /// A trap split into more shapes than a crawl can judge fifty pages of each, as
    /// americanmapsandprints.com's price and type filters on the page of every country: the
    /// crawl confirms each shape by its share of the pages it judges from the tier and leaves
    /// only URLs it knows to be unproductive.
    #[test]
    fn should_confirm_the_shapes_of_a_trap_split_into_many_by_their_share_of_the_pages() {
        let countries: Vec<String> = (b'a'..=b'b')
            .flat_map(|first| {
                (b'a'..=b't').map(move |second| format!("{}{}", first as char, second as char))
            })
            .collect();
        let shapes: Vec<String> = countries
            .iter()
            .map(|country| format!("/country/{country}/?price&type"))
            .collect();
        let order = || order_demoting(&shapes.iter().map(String::as_str).collect::<Vec<_>>());
        let tier: Vec<String> = countries
            .iter()
            .flat_map(|country| {
                (1..=40).map(move |price| {
                    url(&format!("/country/{country}/?price={price}&type=maps")).to_string()
                })
            })
            .collect();
        let carried = FrontierSeeds::split(tier, &order(), MAX_SEED_URLS);
        let found = judging_found_links_in(order(), MAX_FOUND_LINKS).found_before(&carried);
        let mut visited = HashSet::new();
        for _ in 0..10 {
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

        assert_eq!(countries.len(), 40);
        assert_eq!(discovery.demoted_pages_judged, 1_000, "{discovery:?}");
        assert_eq!(discovery.unproductive, 600, "{discovery:?}");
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
