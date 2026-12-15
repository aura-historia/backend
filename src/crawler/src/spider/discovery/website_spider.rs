use crate::spider::crawled_root::FullCrawlCoverage;
use application::error::BoxError;
use bloomfilter::Bloom;
use hyper::body::Bytes;
use regex::{Regex, RegexSet};
use reqwest::header::{ACCEPT_ENCODING, HeaderMap, HeaderValue};
use spider::CaseInsensitiveString;
use spider::compact_str::CompactString;
use spider::page::{AntiBotTech, Page};
use spider::retry_strategy::{AttemptOutcome, RetryDirective, RetryStrategy};
use spider::tokio;
use spider::utils::auto_throttle::AutoThrottleConfig;
use spider::website::{CrawlStatus, Website, WebsiteMetaInfo};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tracing::{debug, info};
use url::Url;

use crate::network::bot_challenge::{
    BotChallenge, ChallengeVendor, HardBlock, detect_bot_challenge, detect_hard_block,
};
use crate::network::policy::{
    NetworkAction, NetworkErrorKind, PublicTargetError, ReqwestErrorLike, RetryPolicy, action_for,
    classify_reqwest_error, inline_retry_backoff_for, is_page_error_status, is_same_or_www_host,
    location_text, network_error_kind_for_public_target_error, resolve_public_http_target,
};
use crate::network::politeness::{PolitenessGroups, politeness_group};
use crate::network::response_body::{ShopResponse, read_body_prefix};
use crate::network::robots::RobotsPolicy;
use crate::network::robots_directives::PageDirectives;
use crate::network::{CRAWLER_USER_AGENT, crawler_request_headers};
use crate::spider::discovery::frontier::{
    CrawlDiscovery, CrawlKind, CrawlRequest, FollowRules, FoundLinks, FrontierOrder, FrontierSeeds,
    FrontierYieldCounts, MAX_SEED_URLS, SeedAdmission,
};
use crate::spider::discovery::known_pages::{KnownPageAnswers, KnownPages};
use crate::spider::discovery::link_path::{MAX_PATH_SEGMENTS, is_followed_path};
use crate::spider::discovery::page_identity::page_identity_evidence;
use crate::spider::discovery::page_status::{RateLimitSignal, StatusCounts};
use crate::spider::discovery::redirects::{RedirectAnswer, RedirectFollower};
pub use crate::spider::discovery::robots::RobotsUnreachable;
use crate::spider::discovery::robots::{
    CrawlRobots, admit_crawl, admit_policy, read_before_preflight,
};
use crate::spider::discovery::root_host::{RootReroot, dominant_twin};
use crate::spider::discovery::sitemap::fetch::CrawlSitemapFetcher;
use crate::spider::discovery::sitemap::reader::{
    SitemapDiagnostics, SitemapLimits, SitemapListing, SitemapReading, SitemapSection,
    read_sitemaps, sitemap_time_share,
};
use crate::spider::discovery::sitemap::register;
use crate::spider::discovery::url_shape::ShapeYields;
use crate::spider::utils::url::CrawledUrl;
use crate::spider::utils::url::canonical::PageIdentityEvidence;

const SPIDER_ACCEPT_ENCODING: &str = "gzip, br, deflate";
const MAX_ROOT_REDIRECTS: usize = 5;
/// Redirect targets Spider's queue holds before it drains them; it drains on every fetch round.
const REDIRECT_QUEUE_CAPACITY: usize = 1024;
const SPIDER_MAX_BODY_BYTES_ENV: &str = "SPIDER_MAX_SIZE_BYTES";
const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_RETRY_COUNT: u8 = 2;
const DEFAULT_PREFLIGHT_ATTEMPTS: u32 = 2;
const DEFAULT_PREFLIGHT_DEADLINE: Duration = Duration::from_secs(90);

/// The crawler request headers, with the transfer encodings Spider's client decodes; zstd stays
/// out, as fix(#1174) decided.
fn spider_request_headers() -> HeaderMap {
    let mut headers = crawler_request_headers();
    headers.insert(
        ACCEPT_ENCODING,
        HeaderValue::from_static(SPIDER_ACCEPT_ENCODING),
    );
    headers
}

/// Single crawled page represented by its normalized URL and the identity it declares.
#[derive(Debug, Clone)]
pub struct CrawledPage {
    pub url: CrawledUrl,
    /// What the page's head says about its canonical URL and shop system; empty for a page
    /// whose body the crawl did not read.
    pub identity: PageIdentityEvidence,
    /// Whether the shop answered this URL with a bot challenge instead of the page, so the
    /// crawl is judged on the challenges it met before its diagnostics are known.
    pub bot_challenge: bool,
    pub origin: PageOrigin,
}

/// How the crawl came to a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PageOrigin {
    /// The crawl fetched it.
    #[default]
    Fetched,
    /// A sitemap of the shop lists it and the ListingSource's product URL pattern takes it, so
    /// it is stored as a product URL without a fetch (`docs/crawler/networking.md#sitemaps`).
    Sitemap,
}

impl CrawledPage {
    pub fn new(url: CrawledUrl) -> Self {
        Self {
            url,
            identity: PageIdentityEvidence::default(),
            bot_challenge: false,
            origin: PageOrigin::Fetched,
        }
    }

    /// A product page a sitemap lists, which the crawl did not fetch.
    pub fn listed_in_sitemap(url: CrawledUrl) -> Self {
        Self {
            origin: PageOrigin::Sitemap,
            ..Self::new(url)
        }
    }

    pub fn challenged(mut self, bot_challenge: bool) -> Self {
        self.bot_challenge = bot_challenge;
        self
    }

    pub fn with_identity(mut self, identity: PageIdentityEvidence) -> Self {
        self.identity = identity;
        self
    }
}

/// How long a ListingSource should cool down after repeated failures of one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlCooldownProfile {
    /// Flaky or temporary: the site may recover on its own.
    Transient,
    /// Needs a site or configuration change before a crawl can succeed.
    Recoverable,
    /// The site actively refuses this crawler.
    DurableBlock,
}

/// Stable crawl failure identifiers; `as_str()` values are persisted as
/// `listing_sources.last_crawl_error_kind` and must not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlFailureKind {
    EmptyCrawl,
    TinyCrawl,
    NoAcceptedPages,
    RobotsBlocked,
    RateLimited,
    AccessDenied,
    CloudflareChallenge,
    BotProtection,
    TlsError,
    ConnectError,
    ServerError,
    RedirectProblem,
    InvalidUrl,
    JavascriptRequired,
}

impl CrawlFailureKind {
    /// Every kind, so a table keyed by kind can be checked for completeness.
    pub const ALL: [CrawlFailureKind; 14] = [
        CrawlFailureKind::EmptyCrawl,
        CrawlFailureKind::TinyCrawl,
        CrawlFailureKind::NoAcceptedPages,
        CrawlFailureKind::RobotsBlocked,
        CrawlFailureKind::RateLimited,
        CrawlFailureKind::AccessDenied,
        CrawlFailureKind::CloudflareChallenge,
        CrawlFailureKind::BotProtection,
        CrawlFailureKind::TlsError,
        CrawlFailureKind::ConnectError,
        CrawlFailureKind::ServerError,
        CrawlFailureKind::RedirectProblem,
        CrawlFailureKind::InvalidUrl,
        CrawlFailureKind::JavascriptRequired,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CrawlFailureKind::EmptyCrawl => "EmptyCrawl",
            CrawlFailureKind::TinyCrawl => "TinyCrawl",
            CrawlFailureKind::NoAcceptedPages => "NoAcceptedPages",
            CrawlFailureKind::RobotsBlocked => "RobotsBlocked",
            CrawlFailureKind::RateLimited => "RateLimited",
            CrawlFailureKind::AccessDenied => "AccessDenied",
            CrawlFailureKind::CloudflareChallenge => "CloudflareChallenge",
            CrawlFailureKind::BotProtection => "BotProtection",
            CrawlFailureKind::TlsError => "TlsError",
            CrawlFailureKind::ConnectError => "ConnectError",
            CrawlFailureKind::ServerError => "ServerError",
            CrawlFailureKind::RedirectProblem => "RedirectProblem",
            CrawlFailureKind::InvalidUrl => "InvalidUrl",
            CrawlFailureKind::JavascriptRequired => "JavascriptRequired",
        }
    }

    pub const fn cooldown_profile(self) -> CrawlCooldownProfile {
        match self {
            CrawlFailureKind::EmptyCrawl
            | CrawlFailureKind::TinyCrawl
            | CrawlFailureKind::NoAcceptedPages
            | CrawlFailureKind::RateLimited
            | CrawlFailureKind::CloudflareChallenge
            | CrawlFailureKind::BotProtection
            | CrawlFailureKind::ConnectError
            | CrawlFailureKind::ServerError => CrawlCooldownProfile::Transient,
            CrawlFailureKind::RobotsBlocked
            | CrawlFailureKind::TlsError
            | CrawlFailureKind::RedirectProblem
            | CrawlFailureKind::InvalidUrl => CrawlCooldownProfile::Recoverable,
            CrawlFailureKind::AccessDenied | CrawlFailureKind::JavascriptRequired => {
                CrawlCooldownProfile::DurableBlock
            }
        }
    }
}

impl std::fmt::Display for CrawlFailureKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a crawl that delivered pages ended. `as_str()` values are persisted as
/// `listing_sources.last_crawl_outcome` and must not change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CrawlCompletion {
    /// Spider ran out of links to follow.
    #[default]
    Completed,
    /// The configured page budget bounded discovery on purpose.
    PageBudgetReached,
    /// Discovery was cut short before its bounds: the whole-crawl wall-clock
    /// budget ran out, or discovery stopped the crawl because its run ended.
    /// The pages delivered before it are valid but the crawl is incomplete.
    HardTimeoutTruncated,
    /// The crawler's shutdown ended the crawl before its bounds. The pages delivered before it
    /// and the frontier it left are valid; unlike a truncation it says nothing about the
    /// shop's size, so the next crawl resumes from the frontier soon.
    Stopped,
    /// The shop answered a page with a rate limit and the spider stopped the
    /// crawl, carrying the answer and its `Retry-After`. The pages delivered
    /// before it are valid but the crawl is incomplete.
    RateLimited(RateLimitSignal),
}

impl CrawlCompletion {
    pub const fn as_str(self) -> &'static str {
        match self {
            CrawlCompletion::Completed => "COMPLETED",
            CrawlCompletion::PageBudgetReached => "PAGE_BUDGET_REACHED",
            CrawlCompletion::HardTimeoutTruncated => "HARD_TIMEOUT_TRUNCATED",
            CrawlCompletion::Stopped => "STOPPED",
            CrawlCompletion::RateLimited(_) => "RATE_LIMITED",
        }
    }

    /// Whether discovery covered everything the configured bounds allow.
    pub const fn is_full(self) -> bool {
        matches!(
            self,
            CrawlCompletion::Completed | CrawlCompletion::PageBudgetReached
        )
    }

    /// How completely the crawl covered the shop, when it reached its bounds
    /// ([`Self::is_full`]); `None` for a crawl cut short.
    pub const fn full_coverage(self) -> Option<FullCrawlCoverage> {
        match self {
            CrawlCompletion::Completed => Some(FullCrawlCoverage::Complete),
            CrawlCompletion::PageBudgetReached => Some(FullCrawlCoverage::PageBudgetReached),
            CrawlCompletion::HardTimeoutTruncated
            | CrawlCompletion::Stopped
            | CrawlCompletion::RateLimited(_) => None,
        }
    }

    /// The rate-limit answer that ended the crawl, when one did.
    pub const fn rate_limit(self) -> Option<RateLimitSignal> {
        match self {
            CrawlCompletion::RateLimited(signal) => Some(signal),
            _ => None,
        }
    }
}

impl std::fmt::Display for CrawlCompletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Spider reports a crawl cut short by its wall-clock budget as idle, like a
/// finished one, so elapsed time is the only signal. Spider starts that timer
/// after its own setup, so a crawl it stopped always took at least the budget
/// here. A reached page budget wins: discovery was bounded on purpose.
fn crawl_completion(
    elapsed: Duration,
    max_crawl_duration: Duration,
    pages_visited: usize,
    max_pages_per_crawl: u32,
) -> CrawlCompletion {
    if pages_visited >= max_pages_per_crawl as usize {
        CrawlCompletion::PageBudgetReached
    } else if elapsed >= max_crawl_duration {
        CrawlCompletion::HardTimeoutTruncated
    } else {
        CrawlCompletion::Completed
    }
}

/// A crawl that left a frontier did not reach everything it found, whatever
/// else ended it: the link-discovery phase stopped at its share of the
/// budget, or Spider dropped seeds beyond its memory limit. URLs of
/// [unproductive](super::frontier::FrontierPriority::Unproductive) URL shapes
/// do not count: a crawl that left only them, remembering every link it
/// found, reached everything else, so it is complete when it ended on its own
/// or `ran_out_of_time` among them, unless it `lagged` pages, whose links it
/// never saw.
fn completion_with_frontier(
    completion: CrawlCompletion,
    ran_out_of_time: bool,
    lagged: u64,
    discovery: &CrawlDiscovery,
) -> CrawlCompletion {
    let left_only_unproductive_urls = lagged == 0 && discovery.left_only_unproductive_urls();
    match completion {
        CrawlCompletion::Completed
            if !discovery.frontier.is_empty() && !left_only_unproductive_urls =>
        {
            CrawlCompletion::HardTimeoutTruncated
        }
        CrawlCompletion::HardTimeoutTruncated if ran_out_of_time && left_only_unproductive_urls => {
            CrawlCompletion::Completed
        }
        completion => completion,
    }
}

/// How the crawl that left `discovery` ended ([`completion_with_frontier`]); a complete one
/// sets aside the URLs of unproductive shapes it left. A crawl that `lagged` pages hands on no
/// shape yields: the pages of its walk from the root its relay fell behind on arrive after it
/// turned to its frontier, so they would be recorded as frontier pages.
fn settle_discovery(
    completion: CrawlCompletion,
    ran_out_of_time: bool,
    lagged: u64,
    discovery: &mut CrawlDiscovery,
) -> CrawlCompletion {
    let completion = completion_with_frontier(completion, ran_out_of_time, lagged, discovery);
    if completion == CrawlCompletion::Completed {
        discovery.set_aside_unproductive();
    }
    if lagged > 0 {
        discovery.shape_yields = ShapeYields::default();
    }
    completion
}

/// Why discovery stopped Spider's crawl before Spider ended it on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlStopReason {
    /// The shop answered with a rate limit (`CrawlDiagnostics::rate_limit`).
    RateLimited,
    /// The consumer stopped taking pages: the spider run ended, typically by
    /// failing, before discovery finished.
    RunEnded,
    /// The crawler is shutting down (`SpiderImpl::with_shutdown`).
    Shutdown,
}

impl CrawlStopReason {
    /// Stable label for logs; not persisted.
    pub const fn as_str(self) -> &'static str {
        match self {
            CrawlStopReason::RateLimited => "rate_limited",
            CrawlStopReason::RunEnded => "run_ended",
            CrawlStopReason::Shutdown => "shutdown",
        }
    }
}

impl std::fmt::Display for CrawlStopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured explanation of a crawl outcome. Counters are bounded by the
/// crawl budget; no URL collections are retained.
#[derive(Debug, Clone, Default)]
pub struct CrawlDiagnostics {
    /// How Spider stopped; only meaningful when `failure_kind` is unset.
    pub completion: CrawlCompletion,
    pub failure_kind: Option<CrawlFailureKind>,
    /// Status the established crawl root answered in preflight, before Spider
    /// ran.
    pub root_preflight_status: Option<u16>,
    /// Status of the root page after Spider's own retries.
    pub http_status: Option<u16>,
    pub final_url: Option<String>,
    pub redirect_url: Option<String>,
    pub diagnostic_reason: Option<String>,
    pub initial_html_length: Option<usize>,
    pub initial_should_retry: bool,
    pub initial_anti_bot: Option<String>,
    /// Pages Spider delivered to the local filter.
    pub pages_received: usize,
    /// Pages emitted downstream after local filtering.
    pub accepted: usize,
    pub rejected_host: usize,
    /// Pages refused by the URL blacklist, including links whose decoded form an admission
    /// rule refuses.
    pub rejected_blacklist: usize,
    pub rejected_duplicate: usize,
    /// Pages below the crawl root that answered a page error, such as HTTP 500, after Spider's
    /// retries, and so are not stored (`docs/crawler/networking.md#stored-urls`).
    pub rejected_page_error: usize,
    /// Pages whose own robots directives forbid capture (`noindex`, `none`, `noai`), so they are
    /// not stored (`docs/crawler/networking.md#page-robots-directives`).
    pub rejected_page_directive: usize,
    /// Answered (2xx) pages whose own robots directives forbid following their links
    /// (`nofollow`, `none`): the crawl did not follow those links.
    pub nofollow_pages: usize,
    /// The crawl root answered with robots directives that forbid following its links, so a
    /// crawl that finds nothing else is a robots refusal
    /// (`docs/crawler/networking.md#page-robots-directives`).
    pub root_directives_forbid_crawl: bool,
    /// Redirects pages answered whose target the crawl followed, each requested as a page of
    /// its own (`docs/crawler/networking.md#destination-policy`).
    pub redirects_followed: usize,
    /// Redirects the crawl did not follow: to another host, to a target a rule refuses, without a
    /// usable `Location` or past the hop bound.
    pub redirects_rejected: usize,
    /// How robots.txt applied to the crawl: `rules` or
    /// `unavailable_allow_all`.
    pub robots_policy: Option<&'static str>,
    pub robots_crawl_delay_ms: Option<u64>,
    /// Delay between request starts the crawl ran with: the configured delay,
    /// slowed after rate-limited crawls (`CrawlPace`) and raised by
    /// robots.txt `Crawl-delay` and its politeness group's spacing.
    pub request_delay_ms: u64,
    /// robots.txt Disallow rules whose written Allow exception Spider's deny
    /// list cannot carve out, so Spider skips URLs robots.txt permits.
    pub robots_rules_failing_closed: usize,
    /// Pages dropped because the local filter fell behind Spider's broadcast.
    pub lagged: u64,
    /// Delivered pages by the status class of their final answer.
    pub status_counts: StatusCounts,
    /// Delivered pages that were a bot challenge instead of the page asked for.
    pub bot_challenge_pages: usize,
    /// The firewall's block page the root answered, with its vendor and the marker that proved
    /// it, for the failure log; never the page, which can show the crawler's IP.
    pub hard_block: Option<HardBlock>,
    /// The rate-limit answer that stopped the crawl, with the shop's
    /// `Retry-After`; the pages delivered before it were kept.
    pub rate_limit: Option<RateLimitSignal>,
    /// Why discovery stopped Spider's crawl, when it did; unset when Spider
    /// ended the crawl itself.
    pub stopped_early: Option<CrawlStopReason>,
    /// Wall-clock budget the crawl ran with: the configured one, raised so
    /// that a robots.txt `Crawl-delay` still leaves room for an inference
    /// sample (`crawl_budget`).
    pub crawl_budget_ms: u64,
    /// The crawl ran out of its wall-clock budget, not of pages it could visit, and was not
    /// stopped. A crawl that ended early and left only pages it could not fetch, such as bot
    /// challenges, is cut short too (`completion_with_frontier`) but never ran out of time.
    pub ran_out_of_time: bool,
    /// Seed URLs carried over from the previous crawl, which the crawl visits
    /// after link discovery from the root.
    pub seeds: usize,
    /// URLs of the stored frontier beyond the crawl's first batch of seeds, seeded in later
    /// batches while it has budget (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
    pub frontier_deferred: usize,
    /// URL shapes the ListingSource's earlier crawls found unproductive, whose URLs the crawl
    /// visited last (`docs/crawler/scheduling-and-retries.md#unproductive-url-shapes`).
    pub unproductive_shapes: usize,
    /// Known product pages the delivered pages link that the crawl did not
    /// fetch, each page once: the stored ones an incremental crawl skips and
    /// those the crawl's sitemaps registered.
    pub known_skipped: usize,
    /// What the pages the crawl fetched from its frontier, after its walk from the root, met of
    /// product pages (`docs/crawler/scheduling-and-retries.md#unproductive-truncation`).
    pub frontier_yield: FrontierYieldCounts,
    /// Links to known pages an incremental crawl answered itself instead of
    /// requesting them, each link once: links whose stored spelling Spider
    /// had not marked visited, such as under a Shopify collection
    /// (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
    pub known_fetches_saved: usize,
    /// The move of the crawl root to its twin host the root page's links
    /// asked for, with the link counts (`docs/crawler/networking.md#destination-policy`).
    pub root_reroot: Option<RootReroot>,
    /// What the crawl's sitemap reading did (`docs/crawler/networking.md#sitemaps`).
    pub sitemaps: SitemapDiagnostics,
}

impl CrawlDiagnostics {
    fn apply_signal(&mut self, signal: DiagnosticSignal) {
        self.failure_kind = Some(signal.kind);
        self.diagnostic_reason = Some(signal.reason.to_string());
    }

    fn count_rejection(&mut self, rejection: LocalRejection) {
        match rejection {
            LocalRejection::Host => self.rejected_host += 1,
            LocalRejection::Blacklist => self.rejected_blacklist += 1,
            LocalRejection::Duplicate => self.rejected_duplicate += 1,
            LocalRejection::PageError => self.rejected_page_error += 1,
            LocalRejection::PageDirective => self.rejected_page_directive += 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiagnosticSignal {
    kind: CrawlFailureKind,
    reason: &'static str,
}

impl DiagnosticSignal {
    const fn new(kind: CrawlFailureKind, reason: &'static str) -> Self {
        Self { kind, reason }
    }
}

/// A running crawl. Dropping `pages` before it closes stops Spider's crawl,
/// which aborts its in-flight requests; `diagnostics` resolves only once
/// Spider's crawl has ended, so awaiting it after the last request is how a
/// consumer outlives the crawl it started.
#[derive(Debug)]
pub struct SpiderCrawl {
    pub pages: mpsc::Receiver<CrawledPage>,
    pub diagnostics: oneshot::Receiver<CrawlDiagnostics>,
    /// What the crawl left unvisited, once it has ended. A crawl that cannot
    /// tell drops the sender, and the caller keeps the frontier it had.
    pub discovery: oneshot::Receiver<CrawlDiscovery>,
    /// How the shop's sitemaps group its pages, read before Spider starts, so a URL-pattern review
    /// the crawl opens shows them at once (`docs/crawler/extraction-and-review.md#url-pattern-sample-evidence`).
    pub sitemap_sections: Vec<SitemapSection>,
}

#[derive(Debug, Error)]
pub enum SpiderDiscoveryError {
    /// Operator or build misconfiguration; not a property of the crawled ListingSource.
    #[error("Spider configuration error: {0}")]
    Config(String),
    /// The HTTP client could not be built; not a property of the crawled ListingSource.
    #[error("failed to build the spider HTTP client")]
    Client(#[source] BoxError),
    /// The crawl root could not be established before Spider started.
    #[error("Spider preflight failed ({kind}): {reason}")]
    Preflight {
        kind: CrawlFailureKind,
        reason: &'static str,
        #[source]
        source: Option<BoxError>,
        /// The move to the twin host the preflight made before it failed there
        /// (`docs/crawler/networking.md#destination-policy`).
        root_reroot: Option<Box<RootReroot>>,
    },
}

impl SpiderDiscoveryError {
    pub(super) fn preflight(kind: CrawlFailureKind, reason: &'static str) -> Self {
        Self::Preflight {
            kind,
            reason,
            source: None,
            root_reroot: None,
        }
    }

    /// A refused crawl-root redirect, carrying where the root redirected to.
    fn root_redirect(reason: &'static str, target: &Url) -> Self {
        Self::Preflight {
            kind: CrawlFailureKind::RedirectProblem,
            reason,
            source: Some(Box::new(RootRedirect::to(target))),
            root_reroot: None,
        }
    }

    /// This failure as one the preflight met after `reroot` had moved the crawl root to its
    /// twin host. Only a preflight failure is the ListingSource's; the others stay as they are.
    fn after_reroot(mut self, reroot: Option<&RootReroot>) -> Self {
        if let (Self::Preflight { root_reroot, .. }, Some(reroot)) = (&mut self, reroot) {
            *root_reroot = Some(Box::new(reroot.clone()));
        }
        self
    }

    /// The move to the twin host the preflight made before it failed there.
    pub fn root_reroot(&self) -> Option<&RootReroot> {
        match self {
            Self::Preflight {
                root_reroot: Some(reroot),
                ..
            } => Some(reroot),
            _ => None,
        }
    }

    /// The robots.txt that was unreachable, with its status or transport error kind.
    pub fn robots_unreachable(&self) -> Option<&RobotsUnreachable> {
        match self {
            Self::Preflight {
                source: Some(source),
                ..
            } => source.downcast_ref::<RobotsUnreachable>(),
            _ => None,
        }
    }

    /// Where the crawl root redirected to, when the preflight refused to follow it.
    pub fn redirect_target(&self) -> Option<&str> {
        let Self::Preflight {
            source: Some(source),
            ..
        } = self
        else {
            return None;
        };
        source
            .downcast_ref::<RootRedirect>()
            .map(|redirect| redirect.target.as_str())
            .or_else(|| {
                source
                    .downcast_ref::<RefusedRedirectTarget>()
                    .map(|refused| refused.target.as_str())
            })
    }
}

/// A crawl-root redirect target the public-target policy refused, with the rule that refused it.
#[derive(Debug, Error)]
#[error("the crawl root redirected to {target}, which is refused: {rule}")]
pub struct RefusedRedirectTarget {
    target: String,
    #[source]
    rule: PublicTargetError,
}

/// The target of a crawl-root redirect the preflight refused, in the spelling the crawler stores
/// (`docs/crawler/networking.md#stored-urls`): without credentials, fragment and the session or
/// tracking parameters that do not identify a page, so it can be logged.
#[derive(Debug, Error)]
#[error("the crawl root redirected to {target}")]
pub struct RootRedirect {
    target: String,
}

impl RootRedirect {
    fn to(target: &Url) -> Self {
        Self {
            target: CrawledUrl::new(target.clone()).to_string(),
        }
    }
}

#[derive(Debug, Error)]
pub enum SpiderTransportError {
    #[error(transparent)]
    Target(#[from] PublicTargetError),
    #[error("failed to build the spider HTTP client")]
    Client(#[source] spider::reqwest::Error),
}

#[derive(Debug, Clone)]
pub struct CrawlerConfig {
    pub delay_millis: u64,
    pub request_timeout_secs: u64,
    pub concurrency_limit: usize,
    pub bloom_capacity: usize,
    pub bloom_fp_rate: f64,
    pub channel_size: usize,
    /// Maximum pages accepted in one crawl, including the root page.
    pub max_pages_per_crawl: u32,
    /// Whole-crawl wall-clock budget; request timeout remains per request.
    pub max_crawl_duration: Duration,
    /// Hard page-body ceiling enforced by Spider's streaming transport.
    pub max_response_body_bytes: usize,
    /// Spider retries per page for retryable responses and transport errors.
    pub retry_count: u8,
    /// Inline attempts for the root preflight on transient transport errors.
    pub preflight_retry: RetryPolicy,
    /// Wall-clock budget for the whole root preflight (redirects and retries).
    pub preflight_deadline: Duration,
    /// Bounds of the sitemap reading every crawl starts with.
    pub sitemaps: SitemapLimits,
    /// Most URLs one batch of a crawl hands Spider as seeds; [`MAX_SEED_URLS`] outside tests.
    pub max_seed_urls: usize,
}

impl Default for CrawlerConfig {
    fn default() -> Self {
        Self {
            delay_millis: DEFAULT_DELAY_MILLIS,
            request_timeout_secs: 15,
            concurrency_limit: 8,
            // Twice the page budget keeps false "duplicate" drops near `bloom_fp_rate`.
            bloom_capacity: 1_000_000,
            bloom_fp_rate: 0.001,
            channel_size: 1000,
            max_pages_per_crawl: 500_000,
            max_crawl_duration: Duration::from_secs(10 * 60),
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
            retry_count: DEFAULT_RETRY_COUNT,
            preflight_retry: RetryPolicy {
                max_attempts: DEFAULT_PREFLIGHT_ATTEMPTS,
                ..RetryPolicy::default()
            },
            preflight_deadline: DEFAULT_PREFLIGHT_DEADLINE,
            sitemaps: SitemapLimits::default(),
            max_seed_urls: MAX_SEED_URLS,
        }
    }
}

/// Longest delay between request starts a slowed crawl uses, and the longest
/// robots.txt `Crawl-delay` a crawl honours
/// ([`MAX_CRAWL_DELAY`](crate::network::robots::MAX_CRAWL_DELAY)); a longer one refuses it.
const MAX_CRAWL_DELAY_MILLIS: u64 = 60_000;

/// The request rate of one crawl. A ListingSource whose crawls a shop rate-limited
/// is crawled more slowly: each step of its rate-limit streak doubles the
/// delay between request starts, from at least the default delay, up to
/// [`MAX_CRAWL_DELAY_MILLIS`] (`docs/crawler/scheduling-and-retries.md#rate-limited-crawls`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CrawlPace {
    rate_limited_crawls: u32,
}

impl CrawlPace {
    /// The pace at a rate-limit streak of `rate_limited_crawls`; zero is the
    /// configured pace.
    pub const fn after_rate_limited_crawls(rate_limited_crawls: u32) -> Self {
        Self {
            rate_limited_crawls,
        }
    }

    /// Delay between request starts for a crawl configured with
    /// `configured_millis`.
    pub fn delay_millis(self, configured_millis: u64) -> u64 {
        if self.rate_limited_crawls == 0 {
            return configured_millis;
        }
        let base = configured_millis.max(DEFAULT_DELAY_MILLIS);
        let factor = 1_u64 << self.rate_limited_crawls.min(16);
        base.saturating_mul(factor)
            .min(MAX_CRAWL_DELAY_MILLIS.max(base))
    }
}

const DEFAULT_DELAY_MILLIS: u64 = 500;

/// Pages a crawl must have time for although robots.txt `Crawl-delay` paces
/// it: the minimum URL-pattern inference sample, with room for pages the local
/// filter drops.
const MIN_PAGES_WITHIN_CRAWL_DELAY: u32 = 40;

/// Longest wall-clock budget a `Crawl-delay` can raise a crawl to.
const MAX_DELAY_LIMITED_CRAWL_DURATION: Duration = Duration::from_secs(60 * 60);

/// The most configured budgets one extended crawl runs for.
const MAX_CRAWL_BUDGET_FACTOR: u32 = 3;

/// How many configured wall-clock budgets one crawl runs for. A full crawl that
/// continues the frontier of truncated crawls runs one more budget per truncation,
/// up to [`MAX_CRAWL_BUDGET_FACTOR`], so a shop too large for one crawl is covered
/// in fewer runs (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrawlBudgetScale {
    factor: u32,
}

impl CrawlBudgetScale {
    /// The configured budget.
    pub const STANDARD: Self = Self { factor: 1 };

    /// The budget of a full crawl that follows `truncated_crawls` truncated ones.
    pub fn after_truncated_crawls(truncated_crawls: u32) -> Self {
        Self {
            factor: truncated_crawls
                .saturating_add(1)
                .min(MAX_CRAWL_BUDGET_FACTOR),
        }
    }

    /// Whether the crawl runs longer than the configured budget.
    pub const fn is_extended(self) -> bool {
        self.factor > 1
    }

    /// How many configured budgets the crawl runs for; logged with the crawl.
    pub const fn factor(self) -> u32 {
        self.factor
    }
}

impl Default for CrawlBudgetScale {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// The wall-clock budget of a crawl: the configured one times its `scale`,
/// raised for a shop whose robots.txt `Crawl-delay` would leave it fewer than
/// [`MIN_PAGES_WITHIN_CRAWL_DELAY`] pages, up to
/// [`MAX_DELAY_LIMITED_CRAWL_DURATION`]. The delay between requests stays as
/// the shop asked; only the crawl lasts longer. A pace slowed by rate limits
/// does not raise it: that shop asked for fewer requests, not slower ones.
fn crawl_budget(
    configured: Duration,
    scale: CrawlBudgetScale,
    crawl_delay: Option<Duration>,
) -> Duration {
    let scaled = configured.saturating_mul(scale.factor);
    let Some(crawl_delay) = crawl_delay else {
        return scaled;
    };
    let needed = crawl_delay.saturating_mul(MIN_PAGES_WITHIN_CRAWL_DELAY);
    scaled.max(needed.min(MAX_DELAY_LIMITED_CRAWL_DURATION))
}

/// An incremental crawl with seeds gives link discovery from the root at most
/// this share (one over the value) of its budget before it turns to the seeds,
/// so neither starves the other; link discovery not finished by then continues
/// among the seeds. Walking the listing pages from the root is what an
/// incremental crawl is for.
const INCREMENTAL_LINK_DISCOVERY_BUDGET_DIVISOR: u32 = 2;

/// A full crawl that continues a frontier walks from the root for this smaller
/// share: the pages near the root were walked by the crawl it continues, hours
/// before, or by the incremental crawls of the day before for the weekly full
/// crawl after cut-short incremental ones, so the walk only needs to catch the
/// links new since then, and the rest of the budget goes to the frontier.
const CONTINUATION_LINK_DISCOVERY_BUDGET_DIVISOR: u32 = 4;

/// How long a crawl of `kind` with `crawl_duration` walks from the root before it
/// turns to its frontier seeds: all of it without seeds.
fn link_discovery_duration(crawl_duration: Duration, kind: CrawlKind, has_seeds: bool) -> Duration {
    match (has_seeds, kind) {
        (false, _) => crawl_duration,
        (true, CrawlKind::Full) => crawl_duration / CONTINUATION_LINK_DISCOVERY_BUDGET_DIVISOR,
        (true, CrawlKind::Incremental) => {
            crawl_duration / INCREMENTAL_LINK_DISCOVERY_BUDGET_DIVISOR
        }
    }
}

#[async_trait::async_trait]
#[mockall::automock]
pub trait Spider: Send + Sync {
    async fn crawl(&self, request: CrawlRequest) -> Result<SpiderCrawl, SpiderDiscoveryError>;
}

/// Builds the HTTP clients used for the crawl root, robots.txt and every Spider request.
///
/// The production transport resolves and pins public addresses; tests pin a
/// local listener so the preflight path runs unchanged.
#[async_trait::async_trait]
pub trait SpiderTransport: Send + Sync {
    async fn client_for(
        &self,
        url: &Url,
        timeout: Duration,
    ) -> Result<SpiderClients, SpiderTransportError>;

    /// Resolves `url`'s host before the crawl waits for its politeness group, so a shop on a
    /// shared edge waits in the edge's group from its first crawl in the process on
    /// (`docs/crawler/networking.md#politeness-groups`). A failure is the preflight's to report,
    /// which resolves again; transports that resolve nothing place nothing, and a transport that
    /// wraps a resolving one forwards this too, or its crawls start outside their edge's group.
    async fn locate(&self, _url: &Url, _timeout: Duration) {}
}

/// The two clients a crawl needs, pinned to the same addresses. Spider reads page bodies itself
/// and needs them decoded; the crawler reads robots.txt and the crawl root's page through the
/// [shop-body reader](crate::network::response_body), which needs them as the shop framed them.
#[derive(Clone)]
pub struct SpiderClients {
    /// The crawler's own client, with transparent decompression off.
    pub shop_body: spider::reqwest::Client,
    library: Arc<LibraryClientBuild>,
}

/// Builds Spider's client with the same settings and pinned addresses as the crawler's own.
type LibraryClientBuild =
    dyn Fn() -> Result<spider::reqwest::Client, spider::reqwest::Error> + Send + Sync;

impl SpiderClients {
    /// The crawler's client with [`spider_client_builder`]'s settings and `pin`'s addresses, and
    /// Spider's, built on demand with the same.
    pub fn build(
        timeout: Duration,
        pin: impl Fn(spider::reqwest::ClientBuilder) -> spider::reqwest::ClientBuilder
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, spider::reqwest::Error> {
        let pin = Arc::new(pin);
        let shop_body = pin(spider_client_builder(timeout))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()?;
        let library = Arc::new(move || pin(spider_client_builder(timeout)).build());
        Ok(Self { shop_body, library })
    }

    /// Spider's client, which decodes bodies transparently. Built when the crawl starts, not for
    /// every robots.txt read, root attempt and redirect hop a preflight makes.
    pub fn library(&self) -> Result<spider::reqwest::Client, spider::reqwest::Error> {
        (self.library)()
    }
}

pub struct PublicSpiderTransport;

#[async_trait::async_trait]
impl SpiderTransport for PublicSpiderTransport {
    async fn client_for(
        &self,
        url: &Url,
        timeout: Duration,
    ) -> Result<SpiderClients, SpiderTransportError> {
        let target = resolve_public_http_target(url, timeout).await?;
        SpiderClients::build(timeout, move |builder| {
            builder.resolve_to_addrs(&target.host, &target.addresses)
        })
        .map_err(SpiderTransportError::Client)
    }

    async fn locate(&self, url: &Url, timeout: Duration) {
        // Resolving records the host's edge; the preflight reports a failure.
        let _ = resolve_public_http_target(url, timeout).await;
    }
}

/// Spider applies its configured user agent and headers only to a client it
/// builds itself; an injected client must carry them as defaults, otherwise
/// every request (robots.txt included) goes out anonymous and shops that
/// reject anonymous clients answer 403.
fn spider_client_builder(timeout: Duration) -> spider::reqwest::ClientBuilder {
    spider::reqwest::Client::builder()
        .user_agent(CRAWLER_USER_AGENT)
        .default_headers(spider_request_headers())
        .redirect(spider::reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout)
        .no_proxy()
}

pub struct SpiderImpl {
    config: CrawlerConfig,
    transport: Arc<dyn SpiderTransport>,
    shutdown: Option<watch::Receiver<bool>>,
    /// The politeness groups crawls take their start in, set their pace by and report rate
    /// limits to (`docs/crawler/networking.md#politeness-groups`).
    politeness: Arc<PolitenessGroups>,
}

impl SpiderImpl {
    pub fn new(config: CrawlerConfig) -> Self {
        Self::with_transport(config, Arc::new(PublicSpiderTransport))
    }

    pub fn with_transport(config: CrawlerConfig, transport: Arc<dyn SpiderTransport>) -> Self {
        Self {
            config,
            transport,
            shutdown: None,
            politeness: Arc::default(),
        }
    }

    /// Ends every crawl cooperatively once `shutdown` turns true: the crawl stops like its hard
    /// timeout does and reports [`CrawlCompletion::Stopped`] with the frontier it left.
    pub fn with_shutdown(mut self, shutdown: watch::Receiver<bool>) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    /// Shares `politeness` with the process's other components, such as the scraper's fetcher,
    /// so a crawl and the scraper count against the same politeness groups.
    pub fn with_politeness_groups(mut self, politeness: Arc<PolitenessGroups>) -> Self {
        self.politeness = politeness;
        self
    }

    /// Waits until the crawl root's politeness group admits a request start, so a crawl does
    /// not start into a group paused by a rate limit. The root is located first, so its group is
    /// its shared edge's when it is on one. The crawler's shutdown ends the wait.
    async fn wait_for_politeness_turn(&self, root: &Url) {
        let Some(host) = root.host_str() else {
            return;
        };
        let mut shutdown = self.shutdown.clone();
        tokio::select! {
            () = self.transport.locate(
                root,
                Duration::from_secs(self.config.request_timeout_secs),
            ) => {}
            () = shutdown_requested(&mut shutdown) => return,
        }
        tokio::select! {
            waited = self.politeness.wait_for_turn(host) => {
                if !waited.is_zero() {
                    debug!(
                        host,
                        politeness_group = %politeness_group(host).key,
                        waited_ms = waited.as_millis(),
                        "Spider crawl waited for its politeness group"
                    );
                }
            }
            () = shutdown_requested(&mut shutdown) => {}
        }
    }
}

impl SpiderImpl {
    /// Reads the sitemaps of the crawl from `root` before Spider starts, within their share of
    /// the crawl's `budget`, at the crawl's `delay` and through the client pinned to `root`.
    /// The crawler's shutdown ends the reading with nothing read. Spider's first request then
    /// waits for the crawl's delay after the last sitemap request.
    async fn read_crawl_sitemaps(
        &self,
        root: &Url,
        robots: &CrawlRobots,
        root_client: &spider::reqwest::Client,
        delay: Duration,
        budget: Duration,
    ) -> SitemapListing {
        let limits = self.config.sitemaps;
        let fetcher = CrawlSitemapFetcher {
            transport: Arc::clone(&self.transport),
            root: root.clone(),
            root_client: root_client.clone(),
            request_timeout: Duration::from_secs(self.config.request_timeout_secs),
            delay,
            politeness: Arc::clone(&self.politeness),
            max_body_bytes: limits.max_file_bytes,
            last_start: std::sync::Mutex::new(tokio::time::Instant::now()),
        };
        let reading = read_sitemaps(
            SitemapReading {
                root,
                robots,
                limits,
                deadline: tokio::time::Instant::now() + sitemap_time_share(budget, limits),
            },
            &fetcher,
        );
        let started = tokio::time::Instant::now();
        let mut shutdown = self.shutdown.clone();
        let mut listing = tokio::select! {
            listing = reading => listing,
            () = shutdown_requested(&mut shutdown) => SitemapListing::default(),
        };
        if listing.diagnostics.requests > 0 && listing.rate_limit.is_none() {
            tokio::select! {
                () = tokio::time::sleep_until(fetcher.next_start()) => {}
                () = shutdown_requested(&mut shutdown) => {}
            }
        }
        // The wait for the crawl's delay after the last sitemap request comes off its budget too.
        listing.diagnostics.elapsed_ms = duration_millis(started.elapsed());
        listing
    }
}

impl SpiderImpl {
    /// Whether the crawler's shutdown has been requested.
    fn shutdown_requested(&self) -> bool {
        self.shutdown
            .as_ref()
            .is_some_and(|shutdown| *shutdown.borrow())
    }
}

impl Default for SpiderImpl {
    fn default() -> Self {
        Self::new(CrawlerConfig::default())
    }
}

/// The page-body limit Spider reads from `SPIDER_MAX_SIZE_BYTES`, which the preflight holds the
/// root page it reads to as well.
fn configured_spider_body_limit(
    configured: Option<&str>,
    maximum: usize,
) -> Result<usize, SpiderDiscoveryError> {
    let configured = configured
        .ok_or_else(|| {
            SpiderDiscoveryError::Config(format!(
                "{SPIDER_MAX_BODY_BYTES_ENV} must be set to the crawler page-body limit"
            ))
        })?
        .parse::<usize>()
        .map_err(|_| {
            SpiderDiscoveryError::Config(format!(
                "{SPIDER_MAX_BODY_BYTES_ENV} must be an integer page-body limit"
            ))
        })?;
    if !(1_048_576..=maximum).contains(&configured) {
        return Err(SpiderDiscoveryError::Config(format!(
            "{SPIDER_MAX_BODY_BYTES_ENV} must be between 1048576 and {maximum} bytes"
        )));
    }
    Ok(configured)
}

pub(super) fn configured_host_whitelist(url: &Url) -> Result<String, SpiderDiscoveryError> {
    let host = url.host_str().ok_or_else(|| {
        SpiderDiscoveryError::preflight(
            CrawlFailureKind::InvalidUrl,
            "configured crawler URL has no host",
        )
    })?;
    // Spider applies this filter after resolving extracted links to absolute
    // URLs. Keep it limited to the configured HTTP(S) host; the parsed URL
    // check below remains authoritative for the emitted crawl graph.
    Ok(format!(
        r"^https?://{}(?::(?:80|443))?(?:[/?#][^\\]*)?$",
        regex::escape(host)
    ))
}

fn root_redirect_target(
    configured_root: &Url,
    current_root: &Url,
    location: &str,
) -> Result<Url, SpiderDiscoveryError> {
    let redirect_target = current_root.join(location).map_err(|_| {
        SpiderDiscoveryError::preflight(
            CrawlFailureKind::RedirectProblem,
            "crawl-root redirect location is invalid",
        )
    })?;

    if !is_same_or_www_host(configured_root, &redirect_target) {
        return Err(SpiderDiscoveryError::root_redirect(
            "crawl-root redirect target is outside the configured bare/www host",
            &redirect_target,
        ));
    }

    Ok(redirect_target)
}

/// Spider pins its own reqwest major version; route it through the shared
/// policy classifier.
impl ReqwestErrorLike for spider::reqwest::Error {
    fn is_timeout(&self) -> bool {
        spider::reqwest::Error::is_timeout(self)
    }

    fn is_connect(&self) -> bool {
        spider::reqwest::Error::is_connect(self)
    }

    fn is_request(&self) -> bool {
        spider::reqwest::Error::is_request(self)
    }

    fn status_code(&self) -> Option<u16> {
        self.status().map(|status| status.as_u16())
    }
}

/// The crawler reads robots.txt and the crawl root's page through the shared shop-body reader.
impl ShopResponse for spider::reqwest::Response {
    type Error = spider::reqwest::Error;

    fn headers(&self) -> &HeaderMap {
        spider::reqwest::Response::headers(self)
    }

    fn version(&self) -> spider::reqwest::Version {
        spider::reqwest::Response::version(self)
    }

    fn chunk(&mut self) -> impl Future<Output = Result<Option<Bytes>, Self::Error>> + Send {
        spider::reqwest::Response::chunk(self)
    }
}

/// reqwest reports TLS handshake failures as connect errors; the certificate
/// detail only survives in the messages of the underlying error chain. Only
/// the sources are inspected: the top-level message embeds the request URL,
/// which must not be able to trigger this classification.
pub(super) fn is_tls_failure(error: &dyn std::error::Error) -> bool {
    std::iter::successors(error.source(), |source| source.source()).any(|source| {
        let detail = source.to_string().to_ascii_lowercase();
        ["certificate", "tls", "handshake"]
            .iter()
            .any(|needle| detail.contains(needle))
    })
}

struct PreflightAttemptError {
    error: SpiderDiscoveryError,
    retryable: bool,
}

/// How the preflight arrived at the root page it fetches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootArrival {
    /// The crawl root as configured, or as moved to its twin host.
    Configured,
    /// The `Location` of the previous root answer.
    Redirect,
}

/// Why the policy refused the target of a root redirect, naming both the redirect and the rule.
fn refused_redirect_reason(rule: &PublicTargetError) -> &'static str {
    match rule {
        PublicTargetError::InvalidUrl => {
            "crawl-root redirect target refused: not an HTTP(S) URL without userinfo and with a host"
        }
        PublicTargetError::IpLiteral => {
            "crawl-root redirect target refused: an IP literal instead of a DNS hostname"
        }
        PublicTargetError::InvalidPort => {
            "crawl-root redirect target refused: port is not permitted"
        }
        PublicTargetError::ResolutionTimeout => {
            "crawl-root redirect target refused: its DNS resolution timed out"
        }
        PublicTargetError::Resolution => {
            "crawl-root redirect target refused: its DNS resolution failed"
        }
        PublicTargetError::UnsafeResolution => {
            "crawl-root redirect target refused: it does not resolve exclusively to public addresses"
        }
        PublicTargetError::InvalidRedirect(_) => {
            "crawl-root redirect target refused: invalid redirect"
        }
    }
}

fn preflight_transport_error(
    error: SpiderTransportError,
    root: &Url,
    arrival: RootArrival,
) -> PreflightAttemptError {
    match error {
        SpiderTransportError::Target(target_error) => {
            let network_kind = network_error_kind_for_public_target_error(target_error.clone());
            let kind = match network_kind {
                NetworkErrorKind::UnsafeTarget => CrawlFailureKind::InvalidUrl,
                _ => CrawlFailureKind::ConnectError,
            };
            let (reason, source): (&'static str, BoxError) = match arrival {
                RootArrival::Configured => (
                    "crawl-root target could not be resolved to a public address",
                    Box::new(target_error),
                ),
                RootArrival::Redirect => (
                    refused_redirect_reason(&target_error),
                    Box::new(RefusedRedirectTarget {
                        target: CrawledUrl::new(root.clone()).to_string(),
                        rule: target_error,
                    }),
                ),
            };
            PreflightAttemptError {
                retryable: action_for(network_kind) == NetworkAction::Retry,
                error: SpiderDiscoveryError::Preflight {
                    kind,
                    reason,
                    source: Some(source),
                    root_reroot: None,
                },
            }
        }
        SpiderTransportError::Client(client_error) => PreflightAttemptError {
            retryable: false,
            error: SpiderDiscoveryError::Client(Box::new(client_error)),
        },
    }
}

/// A crawl-root request the shop closed without an answer is the shop refusing the crawler, as
/// nginx's `return 444` and bad-bot filters do, and fails as `AccessDenied` once the inline retry
/// meets it too; it is told apart first, since the TLS form of it mentions `close_notify`.
fn preflight_request_error(error: spider::reqwest::Error) -> PreflightAttemptError {
    let network_kind = classify_reqwest_error(&error);
    if network_kind == NetworkErrorKind::ConnectionDropped {
        return PreflightAttemptError {
            retryable: true,
            error: SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::AccessDenied,
                reason: "crawl-root connection closed without an answer",
                source: Some(Box::new(error)),
                root_reroot: None,
            },
        };
    }
    if is_tls_failure(&error) {
        return PreflightAttemptError {
            retryable: false,
            error: SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::TlsError,
                reason: "crawl-root TLS handshake failed",
                source: Some(Box::new(error)),
                root_reroot: None,
            },
        };
    }
    PreflightAttemptError {
        retryable: action_for(network_kind) == NetworkAction::Retry,
        error: SpiderDiscoveryError::Preflight {
            kind: CrawlFailureKind::ConnectError,
            reason: "crawl-root request failed",
            source: Some(Box::new(error)),
            root_reroot: None,
        },
    }
}

/// A fetched crawl root together with the pinned clients that fetched it, so
/// the crawl reuses the validated clients instead of resolving the host again.
struct RootFetch {
    response: spider::reqwest::Response,
    clients: SpiderClients,
}

async fn fetch_crawl_root_once(
    transport: &dyn SpiderTransport,
    root: &Url,
    arrival: RootArrival,
    timeout: Duration,
) -> Result<RootFetch, PreflightAttemptError> {
    let clients = transport
        .client_for(root, timeout)
        .await
        .map_err(|error| preflight_transport_error(error, root, arrival))?;
    let response = clients
        .shop_body
        .get(root.clone())
        .send()
        .await
        .map_err(preflight_request_error)?;
    Ok(RootFetch { response, clients })
}

/// Fetches the crawl root with bounded inline retries for transient transport
/// failures only; HTTP statuses are never retried here because Spider owns
/// status-based retries for the root page.
async fn fetch_crawl_root(
    transport: &dyn SpiderTransport,
    root: &Url,
    arrival: RootArrival,
    timeout: Duration,
    retry: RetryPolicy,
) -> Result<RootFetch, SpiderDiscoveryError> {
    let max_attempts = retry.max_attempts.max(1);
    let mut attempt = 1;
    loop {
        match fetch_crawl_root_once(transport, root, arrival, timeout).await {
            Ok(fetched) => return Ok(fetched),
            Err(failure) if failure.retryable && attempt < max_attempts => {
                tokio::time::sleep(inline_retry_backoff_for(retry, attempt)).await;
                attempt += 1;
            }
            Err(failure) => return Err(failure.error),
        }
    }
}

/// The established crawl root, the status it answered and the clients pinned
/// to it.
struct PreflightedRoot {
    url: Url,
    status: u16,
    clients: SpiderClients,
    /// The move to the twin host the root page's links asked for, when it did.
    reroot: Option<RootReroot>,
}

/// Bounds the whole redirect chain, retries included, so a stalling host
/// cannot hold a spider slot for longer than `deadline`.
async fn preflight_crawl_root(
    transport: &dyn SpiderTransport,
    configured_root: Url,
    timeout: Duration,
    retry: RetryPolicy,
    deadline: Duration,
    max_body_bytes: usize,
    robots: Option<&RobotsPolicy>,
) -> Result<PreflightedRoot, SpiderDiscoveryError> {
    let mut chain = RootChain::new(configured_root);
    let followed = tokio::time::timeout(
        deadline,
        follow_crawl_root(
            transport,
            &mut chain,
            timeout,
            retry,
            max_body_bytes,
            robots,
        ),
    )
    .await
    .unwrap_or_else(|_| {
        Err(SpiderDiscoveryError::preflight(
            CrawlFailureKind::ConnectError,
            "crawl-root preflight exceeded its time budget",
        ))
    });
    let (url, reroot) = chain.end();
    let (status, clients) = followed.map_err(|error| error.after_reroot(reroot.as_ref()))?;
    Ok(PreflightedRoot {
        url,
        status,
        clients,
        reroot,
    })
}

/// The crawl root as the preflight follows it, kept outside the time-bounded chain so that a
/// preflight cut short still tells where it stood.
struct RootChain {
    configured: Url,
    current: Url,
    /// How the chain arrived at `current`.
    arrival: RootArrival,
    /// The hosts whose root the chain fetched, in order.
    visited_hosts: Vec<Option<String>>,
    /// The move to the twin host the root page's links asked for, once the chain made it.
    reroot: Option<RootReroot>,
}

impl RootChain {
    fn new(configured_root: Url) -> Self {
        Self {
            current: configured_root.clone(),
            arrival: RootArrival::Configured,
            configured: configured_root,
            visited_hosts: Vec::new(),
            reroot: None,
        }
    }

    /// Where the chain stands, and the move to the twin host while it stands there: a twin
    /// that redirected back did not take the crawl.
    fn end(self) -> (Url, Option<RootReroot>) {
        let reroot = self
            .reroot
            .filter(|moved| moved.to.host_str() == self.current.host_str());
        (self.current, reroot)
    }
}

/// Follows the crawl root's redirects within its bare/www host, and moves it to its twin host
/// once when the root page's links point mostly there ([`dominant_twin`]), the way a redirect to
/// the twin would; a move counts against the redirect bound. A host the chain already left is
/// never moved back to, and a move the twin redirects back from is not one. Answers the status
/// the root answered and the clients pinned to it. `robots`, the policy of the configured root's
/// origin read before the preflight, refuses a hop on that origin it disallows before the hop is
/// requested.
async fn follow_crawl_root(
    transport: &dyn SpiderTransport,
    chain: &mut RootChain,
    timeout: Duration,
    retry: RetryPolicy,
    max_body_bytes: usize,
    robots: Option<&RobotsPolicy>,
) -> Result<(u16, SpiderClients), SpiderDiscoveryError> {
    for redirect_count in 0..=MAX_ROOT_REDIRECTS {
        if let Some(policy) = robots
            && chain.current.origin() == chain.configured.origin()
            && policy.check(&chain.current).is_err()
        {
            return Err(SpiderDiscoveryError::preflight(
                CrawlFailureKind::RobotsBlocked,
                "robots.txt disallows where the crawl root redirects",
            ));
        }
        let RootFetch { response, clients } =
            fetch_crawl_root(transport, &chain.current, chain.arrival, timeout, retry).await?;
        chain
            .visited_hosts
            .push(chain.current.host_str().map(str::to_owned));

        if !response.status().is_redirection() {
            let status = response.status().as_u16();
            if chain.reroot.is_none()
                && response.status().is_success()
                && redirect_count < MAX_ROOT_REDIRECTS
                && let Some(moved) = root_page_reroot(&chain.current, response, max_body_bytes)
                    .await
                    .filter(|moved| {
                        !chain
                            .visited_hosts
                            .contains(&moved.to.host_str().map(str::to_owned))
                    })
            {
                chain.current = moved.to.clone();
                chain.arrival = RootArrival::Configured;
                chain.reroot = Some(moved);
                continue;
            }
            return Ok((status, clients));
        }

        if redirect_count == MAX_ROOT_REDIRECTS {
            break;
        }

        let location = response.headers().get("location").ok_or_else(|| {
            SpiderDiscoveryError::preflight(
                CrawlFailureKind::RedirectProblem,
                "crawl-root redirect response has no location",
            )
        })?;
        let location = location_text(location);
        chain.current = root_redirect_target(&chain.configured, &chain.current, &location)?;
        chain.arrival = RootArrival::Redirect;
    }

    Err(SpiderDiscoveryError::root_redirect(
        "crawl-root redirect limit exceeded",
        &chain.current,
    ))
}

/// The move [`dominant_twin`] asks for, read from at most `max_body_bytes` of the root page.
/// A body that cannot be read asks for none: Spider fetches the root page again anyway.
async fn root_page_reroot(
    root: &Url,
    response: spider::reqwest::Response,
    max_body_bytes: usize,
) -> Option<RootReroot> {
    let body = read_body_prefix(response, max_body_bytes).await.ok()?;
    dominant_twin(root, &body)
}

/// Bounded Spider retries that never re-fetch what a retry cannot improve: a
/// body the transport ceiling already truncated would truncate again, and a
/// 429 limits the client, not the page, so the crawl reacts to it instead
/// (see `RateLimitSignal`). A retry runs inside the page's task, outside
/// Spider's delay between request starts, so it waits at least `backoff`, the
/// crawl's own delay, and never re-requests a page faster than the crawl
/// requests pages; the cap of Spider's own exponential backoff stays the floor.
struct PageRetryStrategy {
    max_retries: u32,
    backoff: Duration,
}

impl RetryStrategy for PageRetryStrategy {
    fn max_retries(&self) -> u32 {
        self.max_retries
    }

    fn on_retry(&self, outcome: &AttemptOutcome) -> RetryDirective {
        if outcome.content_truncated || outcome.status_code.as_u16() == 429 {
            RetryDirective::stop()
        } else {
            RetryDirective {
                backoff: Some(self.backoff.max(spider_retry_backoff(outcome.attempt))),
                ..RetryDirective::default()
            }
        }
    }
}

/// The cap of the backoff Spider waits before retrying a page over HTTP when no strategy sets
/// one: one second, doubled per further attempt, up to a minute. Spider waits a random share of
/// it (full jitter), so the cap itself is never faster than Spider would be.
fn spider_retry_backoff(attempt: u32) -> Duration {
    let doublings = attempt.saturating_sub(1).min(6);
    Duration::from_secs(1u64 << doublings).min(Duration::from_secs(60))
}

/// Library-level outcome handed from the crawl task to the filter task once
/// Spider has finished.
struct LibraryOutcome {
    completion: CrawlCompletion,
    /// The filter task stopped the crawl before Spider ended it.
    stopped: bool,
    status: CrawlStatus,
    meta: WebsiteMetaInfo,
    initial_html_length: usize,
    initial_should_retry: bool,
    initial_anti_bot: AntiBotTech,
}

/// The whole-crawl bounds `crawl_completion` judges a finished crawl against.
#[derive(Debug, Clone, Copy)]
struct CrawlBounds {
    max_crawl_duration: Duration,
    max_pages_per_crawl: u32,
    /// The share of `max_crawl_duration` link discovery from the root takes
    /// before the crawl turns to its seeds.
    link_discovery_duration: Duration,
    /// Links marked visited before the crawl, which Spider counts as pages.
    known_links: usize,
    /// The links the walk from the root took and dropped unanswered when its time ran out, which
    /// Spider [forgot](forget_unfetched_links) to fetch them again: the walk may have requested
    /// them, so they count against the page budget.
    dropped_fetches: usize,
    /// Most URLs one batch of seeds hands Spider.
    max_seed_urls: usize,
}

impl CrawlBounds {
    /// How many pages of the budget the crawl has used.
    fn pages_visited(&self, website: &Website) -> usize {
        (website.size() + self.dropped_fetches).saturating_sub(self.known_links)
    }
}

/// The seeds a crawl visits after its link discovery from the root, in the spelling Spider
/// requests them.
struct CrawlSeedUrls {
    /// What the previous crawl left unvisited; visited first, and carried over again when
    /// not reached.
    frontier: Arc<FrontierSeeds>,
    /// The URLs the shop's sitemaps list that are no registered product URL: visited only with
    /// the time and pages a crawl that completed its own discovery leaves, without recording
    /// what they link, and never carried over, so they never keep a crawl from completing
    /// (`docs/crawler/networking.md#sitemaps`).
    sitemaps: Vec<String>,
}

/// The sitemap seeds a crawl may hand Spider besides the first batch of its `frontier` seeds:
/// admitted like any seed, without those already in that batch, so that both together stay
/// within `max_seed_urls`.
fn sitemap_seeds(
    admission: &SeedAdmission<'_>,
    listed: &[Url],
    frontier: &FrontierSeeds,
    max_seed_urls: usize,
) -> Vec<String> {
    let seeded: HashSet<&str> = frontier.seeded().map(String::as_str).collect();
    admission
        .admit_up_to(listed, max_seed_urls)
        .into_iter()
        .filter(|seed| !seeded.contains(seed.as_str()))
        .take(max_seed_urls.saturating_sub(seeded.len()))
        .collect()
}

/// What the crawl's phases share with the filter task that relays Spider's pages.
struct CrawlRelay {
    /// The links of the relayed pages.
    found: FoundLinks,
    /// Spider's should-crawl hook, which pauses following links and tells when the filter task
    /// relayed every page Spider fetched.
    directives: JudgedDirectives,
    /// Notified when the filter task stops the crawl.
    stop: Arc<Notify>,
}

/// Runs Spider to its end, or until the filter task asks it to stop, and
/// snapshots what the library learned about the site. Spider's broadcast
/// closes with the unsubscribe, which ends the filter task's page loop.
///
/// The crawl runs in up to three phases on one `Website`, so each skips every
/// link an earlier one visited. Link discovery from the root runs first, for its
/// share of the budget when there are frontier seeds. The frontier seeds, with the
/// links the first phase found but did not reach, those it was fetching when its time ran out
/// included ([`forget_unfetched_links`]), follow for the rest of the budget
/// ([`crawl_frontier`]), unless the first phase failed at the root or was stopped. The crawl's
/// completion is judged then; only a crawl that completed turns to the sitemap
/// seeds with the time and pages it has left, without recording what they link,
/// so they never make a crawl truncated. The filter task tells, once it has
/// relayed every page, what the crawl left unvisited.
/// Spider reports a root answered with a challenge as idle, like a healthy
/// one, so the seed phase waits for the filter task's judgement of the root.
///
/// A stop drops the crawl future, which aborts Spider's in-flight page
/// fetches: Spider runs them in a `JoinSet` the crawl future owns, the same
/// way its own hard timeout ends a crawl. `Website::stop` cannot do this; it
/// needs the `&mut Website` the running crawl borrows and only takes effect
/// between links. The pages already broadcast still reach the filter task.
async fn run_library_crawl(
    mut website: Website,
    link_decoder: FoundLinkDecoder,
    mut bounds: CrawlBounds,
    seeds: CrawlSeedUrls,
    relay: CrawlRelay,
    mut root_judgement: RootJudgement,
    known_pages: Arc<KnownPageAnswers>,
) -> LibraryOutcome {
    let started = tokio::time::Instant::now();
    website.with_on_link_find_callback(Some(Arc::new(move |link, html| {
        (link_decoder.decode(link), html)
    })));
    website.with_crawl_timeout(Some(bounds.link_discovery_duration));
    let mut stopped = crawl_until_stopped(&mut website, &relay.stop).await;
    let walk_answers = relay.directives.take_walk_answers();
    let root_outcome = library_outcome(&website);

    let max_crawl_duration = bounds.max_crawl_duration;
    let remaining = || max_crawl_duration.saturating_sub(started.elapsed());
    let seed_phase_allowed = !stopped
        && root_outcome.status == CrawlStatus::Idle
        && bounds.pages_visited(&website) < bounds.max_pages_per_crawl as usize
        && !remaining().is_zero();
    let mut root_accepted = false;
    if seed_phase_allowed {
        match judged_root(&mut root_judgement, &relay.stop, remaining()).await {
            None => stopped = true,
            Some(RootVerdict::Refused) => {}
            Some(RootVerdict::Accepted) => {
                root_accepted = true;
                bounds.dropped_fetches =
                    forget_unfetched_links(&mut website, known_pages.known(), walk_answers).await;
                stopped =
                    crawl_frontier(&mut website, &seeds.frontier, &relay, &bounds, remaining).await;
            }
        }
    }

    // The crawl is judged on its own discovery, before it turns to the sitemap seeds.
    let completion = if stopped {
        CrawlCompletion::HardTimeoutTruncated
    } else {
        crawl_completion(
            started.elapsed(),
            bounds.max_crawl_duration,
            bounds.pages_visited(&website),
            bounds.max_pages_per_crawl,
        )
    };
    if root_accepted && completion == CrawlCompletion::Completed && !seeds.sitemaps.is_empty() {
        relay.found.stop_recording();
        let visited = website.get_links();
        let pending = relay.found.unvisited_among(
            &seeds.sitemaps,
            |link| visited.contains(link),
            bounds.max_seed_urls,
        );
        stopped = crawl_extra_links(&mut website, pending, &bounds, remaining(), &relay.stop).await;
    }
    let completion = match stopped {
        true => CrawlCompletion::HardTimeoutTruncated,
        false => completion,
    };
    website.unsubscribe();
    LibraryOutcome {
        completion,
        stopped,
        ..root_outcome
    }
}

/// Crawls the frontier the crawl continues, with the links it found but did not reach, one batch of
/// at most `max_seed_urls` URLs of one [priority](super::frontier::FrontierPriority), of the
/// unproductive tier far fewer, after another while it has time and pages left: the seeds first,
/// then the rest and what the batches led to, so pages are visited before query variants and a frontier larger than one batch is not left
/// unvisited by a crawl that still has budget. Spider follows no link meanwhile, so it fetches only
/// the batches; the links their pages found join the next one. It ends once a batch fetched
/// nothing, since what is left then cannot be visited, or when the filter task stopped it,
/// returning true.
async fn crawl_frontier(
    website: &mut Website,
    frontier: &FrontierSeeds,
    relay: &CrawlRelay,
    bounds: &CrawlBounds,
    remaining: impl Fn() -> Duration,
) -> bool {
    relay.directives.pause_following();
    let stopped = crawl_frontier_batches(website, frontier, relay, bounds, remaining).await;
    relay.directives.resume_following();
    stopped
}

async fn crawl_frontier_batches(
    website: &mut Website,
    frontier: &FrontierSeeds,
    relay: &CrawlRelay,
    bounds: &CrawlBounds,
    remaining: impl Fn() -> Duration,
) -> bool {
    loop {
        let waited = tokio::time::Instant::now();
        if wait_for_relay(relay, remaining()).await {
            return true;
        }
        let relay_wait_ms = waited.elapsed().as_millis();
        let visited = website.get_links();
        let batch = relay.found.next_batch(
            frontier,
            |link| visited.contains(link),
            bounds.max_seed_urls,
        );
        let visited_before = website.size();
        let crawled = tokio::time::Instant::now();
        let batch_len = batch.len();
        let stopped = crawl_extra_links(website, batch, bounds, remaining(), &relay.stop).await;
        debug!(
            batch = batch_len,
            fetched = website.size().saturating_sub(visited_before),
            crawl_ms = crawled.elapsed().as_millis(),
            relay_wait_ms,
            unrelayed = relay.directives.unrelayed(),
            "Crawled a frontier batch"
        );
        if stopped {
            return true;
        }
        if website.size() == visited_before {
            return false;
        }
    }
}

/// Most a crawl waits for the filter task to relay the pages of a batch before it chooses the
/// next one. The relay keeps up with Spider, as it queues what it stores instead of waiting for
/// it, so the bound only keeps a crawl from waiting out its budget.
const RELAY_WAIT_LIMIT: Duration = Duration::from_secs(30);

/// The `frontier_yield` of a crawl that `lagged` pages tells nothing: the pages it never relayed
/// are missing from it, and the walk's pages a lag hurried past may be counted as the frontier's.
fn trusted_frontier_yield(frontier_yield: FrontierYieldCounts, lagged: u64) -> FrontierYieldCounts {
    if lagged > 0 {
        FrontierYieldCounts::default()
    } else {
        frontier_yield
    }
}

/// Waits until the filter task relayed every page Spider fetched, so the next batch is chosen
/// from every link the crawl found, for at most [`RELAY_WAIT_LIMIT`] and `remaining`. A link of a
/// page relayed later carries over in the frontier. True when the filter task stopped the crawl.
async fn wait_for_relay(relay: &CrawlRelay, remaining: Duration) -> bool {
    let relayed = relay.directives.relayed();
    let stop = relay.stop.notified();
    tokio::pin!(relayed, stop);
    tokio::select! {
        biased;
        () = &mut stop => true,
        () = &mut relayed => false,
        () = tokio::time::sleep(remaining.min(RELAY_WAIT_LIMIT)) => false,
    }
}

/// Spider counts a link visited once it takes it to fetch, and a crawl that runs out of time drops
/// the fetches it began: the walk from the root leaves the links it was fetching visited, though
/// Spider never answered them, so the frontier would skip them and leave them for the next crawl.
/// Spider forgets them here, and fetches them with the frontier. The `known` pages and the root
/// stay visited, as do the links Spider answered on the walk (`walk_answers`). Returns how many
/// it forgot.
async fn forget_unfetched_links(
    website: &mut Website,
    known: &KnownPages,
    walk_answers: HashSet<CaseInsensitiveString>,
) -> usize {
    let visited = website.size();
    let fetched: Vec<CaseInsensitiveString> = website
        .drain_links()
        .filter(|link| known.spells_known_page_or_root(link) || walk_answers.contains(link))
        .collect();
    drop(walk_answers);
    for link in &fetched {
        website.insert_link(link).await;
    }
    visited - fetched.len()
}

/// Crawls the `links` Spider has not visited for at most `remaining`, within the pages the crawl
/// has left; true when the filter task stopped it. Nothing to crawl, or no time left, is no
/// stop.
async fn crawl_extra_links(
    website: &mut Website,
    links: Vec<String>,
    bounds: &CrawlBounds,
    remaining: Duration,
    stop: &Notify,
) -> bool {
    let pages_visited = bounds.pages_visited(website);
    if links.is_empty()
        || remaining.is_zero()
        || pages_visited >= bounds.max_pages_per_crawl as usize
    {
        return false;
    }
    website.persist_links();
    website.set_extra_links(links.into_iter().map(Into::into).collect());
    website.with_crawl_timeout(Some(remaining));
    // Spider gives every crawl it runs the whole page limit again.
    website.with_limit(seed_phase_page_limit(
        bounds.max_pages_per_crawl,
        pages_visited,
    ));
    crawl_until_stopped(website, stop).await
}

/// The page limit that leaves the seed phase the pages link discovery did not
/// use of `max_pages`. Spider's limit counts the root page, which the seed
/// phase does not fetch again, so it allows one page fewer than it says.
fn seed_phase_page_limit(max_pages: u32, pages_visited: usize) -> u32 {
    let used = u32::try_from(pages_visited).unwrap_or(u32::MAX);
    max_pages.saturating_sub(used).saturating_add(1)
}

/// The outcome of a crawl stopped before Spider started: Spider fetched nothing, and its
/// broadcast closes so the filter task delivers what the crawl has without Spider's pages.
fn skipped_library_crawl(mut website: Website) -> LibraryOutcome {
    website.unsubscribe();
    LibraryOutcome {
        completion: CrawlCompletion::HardTimeoutTruncated,
        stopped: true,
        ..library_outcome(&website)
    }
}

/// The filter task's judgement of the root page, unset until it relayed the
/// first page Spider delivered.
type RootJudgement = watch::Receiver<Option<RootVerdict>>;

/// Whether a crawl may go on from its root page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootVerdict {
    Accepted,
    /// The root failed the crawl, refused it or answered a bot challenge:
    /// nothing else the crawl fetches can help.
    Refused,
}

/// Waits, for at most `within`, until the filter task has judged the root
/// page; `None` when the filter task asked the crawl to stop meanwhile. A
/// root it did not judge in time, or could not judge, counts as refused.
async fn judged_root(
    judgement: &mut RootJudgement,
    stop: &Notify,
    within: Duration,
) -> Option<RootVerdict> {
    let judged = tokio::time::timeout(within, judgement.wait_for(Option::is_some));
    let stop = stop.notified();
    tokio::pin!(judged, stop);
    tokio::select! {
        biased;
        () = &mut stop => None,
        judged = &mut judged => Some(match judged {
            Ok(Ok(verdict)) => verdict.unwrap_or(RootVerdict::Refused),
            Ok(Err(_)) | Err(_) => RootVerdict::Refused,
        }),
    }
}

/// Runs one Spider crawl to its end; true when the filter task stopped it.
async fn crawl_until_stopped(website: &mut Website, stop: &Notify) -> bool {
    let crawl = website.crawl();
    let stop = stop.notified();
    tokio::pin!(crawl, stop);
    tokio::select! {
        biased;
        () = &mut crawl => false,
        () = &mut stop => true,
    }
}

/// What Spider learned about the site from its root; the completion is
/// judged once the whole crawl has ended.
fn library_outcome(website: &Website) -> LibraryOutcome {
    LibraryOutcome {
        completion: CrawlCompletion::default(),
        stopped: false,
        status: *website.get_status(),
        meta: *website.get_website_meta_info(),
        initial_html_length: website.get_initial_html_length(),
        initial_should_retry: website.get_initial_page_should_retry(),
        initial_anti_bot: *website.get_initial_anti_bot_tech(),
    }
}

/// Why the local filter dropped a page Spider delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalRejection {
    Host,
    Blacklist,
    Duplicate,
    /// A page below the crawl root answered a [page error](is_page_error_status).
    PageError,
    /// The page's robots directives forbid capturing it.
    PageDirective,
}

/// Local admission of the pages Spider delivers: the configured host only,
/// nothing the URL blacklist or the link decoder refused, each page once. The
/// two trailing-slash spellings of a page are one page, except that the slashed
/// spelling is still admitted after the unslashed one, because storage keeps a
/// page under its slashed spelling and moves its row there
/// (`docs/crawler/networking.md#stored-urls`).
struct LocalFilter {
    configured_root: Url,
    /// An unrelated root redirect makes every delivered page off-host.
    root_redirect_rejected: bool,
    refused_links: RefusedLinks,
    /// Spider's deny list, so a page's canonical link counts only when the crawl may fetch it.
    deny_list: Arc<RegexSet>,
    seen: Bloom<String>,
    /// The links on every delivered page, for the crawl's frontier.
    found_links: FoundLinks,
    /// The pages an incremental crawl knows, and the links to them it answered itself.
    known_pages: Arc<KnownPageAnswers>,
    /// Queues the targets of the redirects the delivered pages answer.
    redirects: RedirectFollower,
    /// The politeness groups the crawl reports its answers to.
    politeness: Arc<PolitenessGroups>,
    /// The robots directives Spider's should-crawl hook judged on the delivered pages.
    page_directives: JudgedDirectives,
}

impl LocalFilter {
    /// Reports a delivered page's answer to its politeness group: a rate-limit answer slows the
    /// whole group, a success eases it back.
    fn report_answer(&self, url: &str, status_code: u16, rate_limit: Option<RateLimitSignal>) {
        let Some(host) = Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
        else {
            return;
        };
        if let Some(signal) = rate_limit {
            if let Some(backoff) = self.politeness.record_rate_limit(&host, signal.retry_after) {
                info!(
                    event = "crawler.spider.politeness_group_rate_limited",
                    domain = %host,
                    politeness_group = %politeness_group(&host).key,
                    status_code,
                    retry_after_seconds = signal.retry_after.map(|value| value.as_secs()),
                    pause_ms = backoff.pause.as_millis(),
                    spacing_ms = backoff.spacing.as_millis(),
                    "Paused politeness group after a rate limit"
                );
            }
        } else if (200..300).contains(&status_code) {
            self.politeness.record_response(&host);
        }
    }

    fn admit(&mut self, raw_url: &str) -> Result<CrawledUrl, LocalRejection> {
        if is_refused_link(&self.refused_links, raw_url) {
            return Err(LocalRejection::Blacklist);
        }
        let parsed = Url::parse(raw_url).map_err(|_| LocalRejection::Host)?;
        let normalized = CrawledUrl::new(parsed);
        if self.root_redirect_rejected
            || !is_same_or_www_host(&self.configured_root, normalized.as_url())
        {
            return Err(LocalRejection::Host);
        }
        if normalized.is_blacklisted() {
            return Err(LocalRejection::Blacklist);
        }
        if self.seen.check(&admission_key(&normalized)) {
            return Err(LocalRejection::Duplicate);
        }
        let page = normalized.page_spelling().to_string();
        self.seen.set(&page);
        if normalized.as_url().as_str() != page {
            self.seen.set(&normalized.to_string());
        }
        Ok(normalized)
    }

    /// The identity `page`, admitted as `url`, declares: links the crawl may fetch only.
    fn identity_of(&self, url: &CrawledUrl, page: &Page) -> PageIdentityEvidence {
        let Ok(final_url) = Url::parse(page.get_url_final()) else {
            return PageIdentityEvidence::default();
        };
        page_identity_evidence(url, &final_url, page.get_html_bytes_u8(), |link| {
            !link.is_blacklisted() && !self.deny_list.is_match(link.as_url().as_str())
        })
    }
}

/// What a page must not have been seen under to be admitted: an unslashed URL
/// its page in either spelling, a slashed URL that same slashed spelling.
fn admission_key(url: &CrawledUrl) -> String {
    let page = url.page_spelling();
    if url.as_url() == &page {
        page.to_string()
    } else {
        url.to_string()
    }
}

/// robots.txt `Crawl-delay` only ever raises the configured spider delay.
fn crawl_delay_millis(configured_millis: u64, crawl_delay: Option<Duration>) -> u64 {
    crawl_delay.map_or(configured_millis, |delay| {
        configured_millis.max(duration_millis(delay))
    })
}

/// The crawl's delay between request starts: the paced delay, raised by robots.txt
/// `Crawl-delay` and by the current spacing of the root's politeness group, so a crawl never
/// requests faster than its group admits.
fn crawl_request_delay_millis(
    paced_millis: u64,
    crawl_delay: Option<Duration>,
    group_spacing: Duration,
) -> u64 {
    crawl_delay_millis(paced_millis, crawl_delay).max(duration_millis(group_spacing))
}

/// Spider's latency throttle, which only ever lengthens `delay_millis`: the library clamps its
/// adaptive delay to `[min_delay_ms, max_delay_ms]`, so the ceiling never falls below the
/// crawl's own delay.
fn auto_throttle_config(delay_millis: u64) -> AutoThrottleConfig {
    AutoThrottleConfig {
        min_delay_ms: delay_millis,
        max_delay_ms: MAX_CRAWL_DELAY_MILLIS.max(delay_millis),
        ..AutoThrottleConfig::default()
    }
}

/// Fewest slots of the page broadcast a crawl subscribes to.
const MIN_PAGE_BROADCAST_SLOTS: usize = 16;
/// Most slots of the page broadcast a crawl subscribes to.
const MAX_PAGE_BROADCAST_SLOTS: usize = 512;

/// Slots of Spider's page broadcast: twice the crawl's fetch concurrency, within
/// [`MIN_PAGE_BROADCAST_SLOTS`] and [`MAX_PAGE_BROADCAST_SLOTS`] (Tokio rounds it up to a power
/// of two).
///
/// Every slot keeps its page, the whole HTML body included, until the broadcast overwrites it:
/// `Website` holds a receiver of its own that it never reads, so a slot is not freed once the
/// relay has read it. Spider sends each fetched page once and starts one fetch per crawl delay,
/// so the relay, which reads ahead of everything else and only parks small URLs, lags only when
/// it is starved for longer than the slots take to fill at that pace.
fn page_broadcast_capacity(concurrency_limit: usize) -> usize {
    concurrency_limit
        .saturating_mul(2)
        .clamp(MIN_PAGE_BROADCAST_SLOTS, MAX_PAGE_BROADCAST_SLOTS)
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Hands Spider each link it finds in the spelling the crawler stores
/// (`docs/crawler/networking.md#stored-urls`), so Spider requests the stored URL.
///
/// It decodes HTML character references first. Spider reads `href` values raw, so
/// `?c=&amp;id=113` would otherwise be requested with an `amp;id` parameter and answered with the
/// wrong page. Spider has already resolved the link against the page URL, so this fixes
/// references in the query and path text, not references that encode URL structure. It then
/// drops the query parameters that do not identify the page, such as `utm_*` or a session id.
///
/// Spider admits the link the decoder hands back (host whitelist, deny list, robots.txt, visited
/// set), so the rewritten URL is only handed back when it passes the same rules. Otherwise Spider
/// judges the raw link, and the filter task drops it if Spider fetches it. A link whose path
/// nests itself or goes deeper than the crawl follows ([`is_followed_path`]) is handed back as
/// [`UNFOLLOWED_LINK`], which Spider refuses, so a relative-link loop is not walked from the root
/// either.
struct FoundLinkDecoder {
    host_whitelist: Regex,
    /// Spider's URL deny list: [`CrawledUrl::spider_deny_patterns`] and the robots.txt rules.
    deny_list: Arc<RegexSet>,
    refused: RefusedLinks,
}

/// What the decoder hands Spider for a link the crawl does not follow: off every crawl root's host,
/// so Spider's host whitelist refuses it, and under the `.invalid` top-level domain, which never
/// resolves (RFC 2606), should anything request it.
const UNFOLLOWED_LINK: &str = "https://unfollowed-link.invalid/";

/// Raw links whose rewritten form the decoder refused, shared with the filter task.
type RefusedLinks = Arc<Mutex<HashSet<String>>>;

fn is_refused_link(refused: &RefusedLinks, url: &str) -> bool {
    refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(url)
}

impl FoundLinkDecoder {
    fn decode(&self, link: CaseInsensitiveString) -> CaseInsensitiveString {
        let decoded = html_escape::decode_html_entities(link.inner());
        let entities_decoded = matches!(decoded, Cow::Owned(_));
        // Judge the URL in the form reqwest requests.
        let stored = match Url::parse(&decoded) {
            Ok(url) => {
                let stored = CrawledUrl::new(url.clone());
                if !is_followed_path(stored.as_url()) {
                    return UNFOLLOWED_LINK.into();
                }
                if !entities_decoded && stored.as_url() == &url {
                    return link;
                }
                Some(stored)
            }
            // Spider fails such a link itself; only a link that decoding broke is refused.
            Err(_) if !entities_decoded => return link,
            Err(_) => None,
        };
        match stored {
            Some(stored) if self.admits(stored.as_url().as_str()) => {
                String::from(stored.as_url().clone()).into()
            }
            _ => {
                self.refused
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(link.inner().to_string());
                link
            }
        }
    }

    fn admits(&self, url: &str) -> bool {
        self.host_whitelist.is_match(url) && !self.deny_list.is_match(url)
    }
}

impl SpiderImpl {
    async fn crawl_with_body_limit(
        &self,
        request: CrawlRequest,
        configured_body_limit: Option<&str>,
    ) -> Result<SpiderCrawl, SpiderDiscoveryError> {
        let max_body_bytes = configured_spider_body_limit(
            configured_body_limit,
            self.config.max_response_body_bytes,
        )?;
        let CrawlRequest {
            crawl_root_url,
            kind,
            pace,
            budget,
            mut seeds,
            product_pattern,
        } = request;
        let (tx, rx) = mpsc::channel(self.config.channel_size);
        let (outcome_tx, outcome_rx) = oneshot::channel();
        let (diagnostics_tx, diagnostics_rx) = oneshot::channel();
        let (discovery_tx, discovery_rx) = oneshot::channel();

        let configured_root = Url::parse(&crawl_root_url).map_err(|_| {
            SpiderDiscoveryError::preflight(
                CrawlFailureKind::InvalidUrl,
                "configured crawler URL is invalid",
            )
        })?;
        let request_timeout = Duration::from_secs(self.config.request_timeout_secs);
        self.wait_for_politeness_turn(&configured_root).await;
        let configured_origin = configured_root.origin();
        // robots.txt read first counts against the preflight deadline: a stalling host cannot
        // hold the slot for longer by stalling robots.txt too.
        let preflight_started = tokio::time::Instant::now();
        let robots_read_first = tokio::time::timeout(
            self.config.preflight_deadline,
            read_before_preflight(self.transport.as_ref(), &configured_root, request_timeout),
        )
        .await
        .unwrap_or(Ok(None))?;
        let PreflightedRoot {
            url: root_url,
            status: root_preflight_status,
            clients,
            reroot: root_reroot,
        } = preflight_crawl_root(
            self.transport.as_ref(),
            configured_root,
            request_timeout,
            self.config.preflight_retry,
            self.config
                .preflight_deadline
                .saturating_sub(preflight_started.elapsed()),
            max_body_bytes,
            robots_read_first.as_ref(),
        )
        .await?;
        let CrawlRules {
            host_whitelist,
            host_whitelist_regex,
            robots,
            deny_patterns: blacklist_regex,
            deny_list,
        } = crawl_rules(
            self.transport.as_ref(),
            &root_url,
            &clients.shop_body,
            request_timeout,
            robots_read_first.filter(|_| root_url.origin() == configured_origin),
        )
        .await
        .map_err(|error| error.after_reroot(root_reroot.as_ref()))?;
        let delay_millis = crawl_request_delay_millis(
            pace.delay_millis(self.config.delay_millis),
            robots.crawl_delay,
            root_url
                .host_str()
                .map_or(Duration::ZERO, |host| self.politeness.shop_spacing(host)),
        );
        let refused_links = RefusedLinks::default();
        let decoder_refused_links = Arc::clone(&refused_links);
        let mut website = Website::new(root_url.as_str());
        website.set_http_client(
            clients
                .library()
                .map_err(|error| SpiderDiscoveryError::Client(Box::new(error)))?,
        );
        let redirect_queue = website
            .queue(REDIRECT_QUEUE_CAPACITY)
            .ok_or_else(|| SpiderDiscoveryError::Config("Spider has no crawl queue".to_string()))?;

        let full_crawl_duration =
            crawl_budget(self.config.max_crawl_duration, budget, robots.crawl_delay);
        let follow_rules = Arc::new(FollowRules::new(
            root_url.clone(),
            host_whitelist_regex.clone(),
            Arc::clone(&deny_list),
        ));
        let admission = SeedAdmission {
            rules: &follow_rules,
            robots: &robots,
        };
        // Sitemap requests count against the crawl's budget, its time and its pages.
        let mut sitemap_listing = self
            .read_crawl_sitemaps(
                &root_url,
                &robots,
                &clients.shop_body,
                Duration::from_millis(delay_millis),
                full_crawl_duration,
            )
            .await;
        let crawl_duration = full_crawl_duration.saturating_sub(Duration::from_millis(
            sitemap_listing.diagnostics.elapsed_ms,
        ));
        let max_pages_per_crawl = self
            .config
            .max_pages_per_crawl
            .saturating_sub(u32::try_from(sitemap_listing.diagnostics.requests).unwrap_or(u32::MAX))
            .max(1);
        let registration = register(
            &sitemap_listing.pages,
            &admission,
            product_pattern.as_ref(),
            &KnownPages::new(&root_url, &seeds),
            &mut sitemap_listing.diagnostics,
        );
        seeds.known.extend(
            registration
                .products
                .iter()
                .map(|page| page.as_url().clone()),
        );
        let max_seed_urls = self.config.max_seed_urls;
        let unproductive_shapes = match product_pattern {
            Some(_) => seeds.shape_yields.unproductive_count(),
            None => 0,
        };
        let frontier_order =
            FrontierOrder::new(product_pattern, std::mem::take(&mut seeds.shape_yields));
        let frontier_seeds =
            admission.frontier_seeds(&seeds.frontier, &frontier_order, max_seed_urls);
        let sitemap_seed_urls = sitemap_seeds(
            &admission,
            &registration.seeds,
            &frontier_seeds,
            max_seed_urls,
        );
        sitemap_listing.diagnostics.seeds = sitemap_seed_urls.len();
        let link_discovery_duration = link_discovery_duration(
            crawl_duration,
            kind,
            frontier_seeds.seeded().next().is_some(),
        );
        let directive_hook = JudgedDirectives::walking_from(&root_url);
        website
            .configuration
            .with_auto_throttle(auto_throttle_config(delay_millis));
        website
            .configuration
            .with_concurrency_limit(Some(self.config.concurrency_limit.max(1)));

        website
            .with_blacklist_url(Some(blacklist_regex))
            .with_whitelist_url(Some(vec![host_whitelist.into()]))
            .with_respect_robots_txt(false)
            .with_return_page_links(true)
            .with_on_should_crawl_callback_closure(Some(directive_hook.clone().into_hook()))
            .with_depth(MAX_PATH_SEGMENTS)
            .with_headers(Some(spider_request_headers()))
            .with_user_agent(Some(CRAWLER_USER_AGENT))
            .with_request_timeout(Some(request_timeout))
            .with_crawl_timeout(Some(link_discovery_duration))
            .with_limit(max_pages_per_crawl)
            .with_delay(delay_millis)
            .with_caching(false)
            .with_retry_strategy(Arc::new(PageRetryStrategy {
                max_retries: u32::from(self.config.retry_count),
                backoff: Duration::from_millis(delay_millis),
            }))
            .build()
            .map_err(|_| SpiderDiscoveryError::Config("Failed to build website".to_string()))?;
        let known_pages = Arc::new(KnownPageAnswers::new(KnownPages::new(&root_url, &seeds)));
        let known_link_count = mark_known_links_visited(&mut website, known_pages.known()).await;
        if !known_pages.known().is_empty() {
            website.with_shared_fetch_engine(known_pages.clone());
        }

        let spider_rx = website.subscribe(page_broadcast_capacity(self.config.concurrency_limit));

        let found_links = FoundLinks::new(
            follow_rules,
            frontier_order,
            seeds
                .knows_stored_products
                .then(|| Arc::clone(&known_pages)),
        )
        .found_before(&frontier_seeds)
        .walking_from_root();
        let link_decoder = FoundLinkDecoder {
            host_whitelist: host_whitelist_regex,
            deny_list: Arc::clone(&deny_list),
            refused: decoder_refused_links,
        };
        let bounds = CrawlBounds {
            max_crawl_duration: crawl_duration,
            max_pages_per_crawl,
            link_discovery_duration,
            known_links: known_link_count,
            dropped_fetches: 0,
            max_seed_urls,
        };
        let shutdown = self.shutdown.clone();
        let stop_crawl = Arc::new(Notify::new());
        let crawl_stop = Arc::clone(&stop_crawl);
        let (root_verdict, root_judgement) = watch::channel(None);
        let seed_count = frontier_seeds.seeded().len();
        let frontier_deferred = frontier_seeds.deferred_count();
        let crawl_found_links = found_links.clone();
        let crawl_directives = directive_hook.clone();
        let frontier_seeds = Arc::new(frontier_seeds);
        let crawl_frontier_seeds = Arc::clone(&frontier_seeds);
        let crawl_known_pages = Arc::clone(&known_pages);
        let sitemap_rate_limit = sitemap_listing.rate_limit;
        let sitemap_sections = sitemap_listing.diagnostics.sections.clone();
        // A rate-limit answer to a sitemap request, or the crawler's shutdown while the crawl read
        // the sitemaps, stops the crawl before Spider starts.
        let stopped_before_spider = match sitemap_rate_limit {
            Some(_) => Some(CrawlStopReason::RateLimited),
            None if self.shutdown_requested() => Some(CrawlStopReason::Shutdown),
            None => None,
        };
        tokio::spawn(async move {
            let outcome = match stopped_before_spider {
                Some(_) => skipped_library_crawl(website),
                None => {
                    run_library_crawl(
                        website,
                        link_decoder,
                        bounds,
                        CrawlSeedUrls {
                            frontier: crawl_frontier_seeds,
                            sitemaps: sitemap_seed_urls,
                        },
                        CrawlRelay {
                            found: crawl_found_links,
                            directives: crawl_directives,
                            stop: crawl_stop,
                        },
                        root_judgement,
                        crawl_known_pages,
                    )
                    .await
                }
            };
            let _ = outcome_tx.send(outcome);
        });

        let crawl_root_url = root_url.to_string();
        let filter = LocalFilter {
            page_directives: directive_hook,
            configured_root: root_url,
            root_redirect_rejected: false,
            refused_links,
            deny_list,
            seen: Bloom::new_for_fp_rate(self.config.bloom_capacity, self.config.bloom_fp_rate)
                .expect("bloom filter init failed"),
            found_links: found_links.clone(),
            known_pages: Arc::clone(&known_pages),
            redirects: RedirectFollower::new(redirect_queue, robots.clone()),
            politeness: Arc::clone(&self.politeness),
        };
        let mut diagnostics = CrawlDiagnostics {
            root_preflight_status: Some(root_preflight_status),
            robots_policy: Some(robots.policy),
            robots_crawl_delay_ms: robots
                .crawl_delay
                .map(|delay| u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
            robots_rules_failing_closed: robots.deny_list.failing_closed.len(),
            request_delay_ms: delay_millis,
            crawl_budget_ms: u64::try_from(full_crawl_duration.as_millis()).unwrap_or(u64::MAX),
            seeds: seed_count,
            frontier_deferred,
            unproductive_shapes,
            root_reroot,
            sitemaps: sitemap_listing.diagnostics,
            ..CrawlDiagnostics::default()
        };
        if let Some(signal) = sitemap_rate_limit {
            apply_rate_limit_signal(&mut diagnostics, signal);
        }
        let listed_products = registration
            .products
            .into_iter()
            .map(CrawledPage::listed_in_sitemap)
            .collect();
        tokio::spawn(async move {
            let stop_requested = relay_library_pages(
                spider_rx,
                PageDelivery {
                    tx: &tx,
                    sitemap_products: listed_products,
                },
                filter,
                &mut diagnostics,
                &crawl_root_url,
                CrawlStopTriggers {
                    crawl: &stop_crawl,
                    shutdown,
                },
                &root_verdict,
            )
            .await
            .or(stopped_before_spider);
            // Spider's crawl has ended once its outcome arrives, so the
            // diagnostics never reach the consumer while it still fetches.
            match outcome_rx.await {
                Ok(outcome) => {
                    if outcome.stopped {
                        diagnostics.stopped_early = stop_requested;
                    }
                    // Every page is relayed by now, so its links are known.
                    let mut discovery = found_links.frontier(&frontier_seeds, known_pages.known());
                    diagnostics.known_skipped = found_links.skipped_known(known_pages.known());
                    diagnostics.frontier_yield =
                        trusted_frontier_yield(found_links.frontier_yield(), diagnostics.lagged);
                    diagnostics.known_fetches_saved = known_pages.answered_links();
                    diagnostics.ran_out_of_time = !outcome.stopped
                        && outcome.completion == CrawlCompletion::HardTimeoutTruncated;
                    apply_library_outcome(&mut diagnostics, outcome);
                    diagnostics.completion = stopped_or(&diagnostics);
                    diagnostics.completion = settle_discovery(
                        diagnostics.completion,
                        diagnostics.ran_out_of_time,
                        diagnostics.lagged,
                        &mut discovery,
                    );
                    let _ = discovery_tx.send(discovery);
                }
                // The crawl task died without reporting; never call that full.
                Err(_) => {
                    diagnostics.completion =
                        rate_limited_or(&diagnostics, CrawlCompletion::HardTimeoutTruncated);
                    diagnostics.diagnostic_reason =
                        Some("crawl_task_ended_without_outcome".to_string());
                }
            }
            apply_local_filter_outcome(&mut diagnostics);
            let _ = diagnostics_tx.send(diagnostics);
        });

        Ok(SpiderCrawl {
            pages: rx,
            diagnostics: diagnostics_rx,
            discovery: discovery_rx,
            sitemap_sections,
        })
    }
}

/// What a crawl from an established root may fetch: the root's host, less what the URL
/// blacklist and robots.txt deny.
struct CrawlRules {
    /// Spider's host whitelist, and the same pattern compiled for the crawl's own checks.
    host_whitelist: String,
    host_whitelist_regex: Regex,
    robots: CrawlRobots,
    /// Spider's deny list: [`CrawledUrl::spider_deny_patterns`] and the robots.txt rules, and
    /// the same patterns compiled.
    deny_patterns: Vec<CompactString>,
    deny_list: Arc<RegexSet>,
}

/// The rules a crawl from `root` runs under: under `robots_read`, the policy of `root`'s origin
/// read before the preflight, or else with robots.txt read now through the client pinned to the
/// root in preflight, as for a root the preflight moved to another host.
async fn crawl_rules(
    transport: &dyn SpiderTransport,
    root: &Url,
    client: &spider::reqwest::Client,
    request_timeout: Duration,
    robots_read: Option<RobotsPolicy>,
) -> Result<CrawlRules, SpiderDiscoveryError> {
    let host_whitelist = configured_host_whitelist(root)?;
    let host_whitelist_regex = Regex::new(&host_whitelist).map_err(|_| {
        SpiderDiscoveryError::Config("Failed to compile host whitelist".to_string())
    })?;
    let robots = match robots_read {
        Some(policy) => admit_policy(root, policy)?,
        None => admit_crawl(transport, root, client, request_timeout).await?,
    };
    let mut deny_patterns = CrawledUrl::spider_deny_patterns();
    deny_patterns.extend(
        robots
            .deny_list
            .patterns
            .iter()
            .map(|pattern| pattern.into()),
    );
    // Spider silently drops a deny list that fails to compile, which
    // would drop robots.txt with it.
    let deny_list = RegexSet::new(&deny_patterns).map(Arc::new).map_err(|_| {
        SpiderDiscoveryError::preflight(
            CrawlFailureKind::RobotsBlocked,
            "robots.txt rules do not compile into Spider's deny list",
        )
    })?;
    Ok(CrawlRules {
        host_whitelist,
        host_whitelist_regex,
        robots,
        deny_patterns,
        deny_list,
    })
}

/// Marks the known links visited so Spider skips them. Spider keeps marked
/// links only when the crawl continues an earlier state, so the website is
/// marked as such. Returns how many links Spider now counts as visited, which
/// its page count includes.
async fn mark_known_links_visited(website: &mut Website, known: &KnownPages) -> usize {
    if known.is_empty() {
        return 0;
    }
    website.persist_links();
    for link in known.spellings() {
        website.insert_link(link).await;
    }
    website.size()
}

/// The consumer of a crawl's pages, and the pages the crawl holds for it.
struct PageDelivery<'a> {
    tx: &'a mpsc::Sender<CrawledPage>,
    /// The product pages the crawl's sitemaps listed. They are delivered only once the root page
    /// was accepted and lets the crawl follow its links: a root that fails, refuses the crawl or
    /// opts out of it with its robots directives, and a crawl stopped before Spider fetched its
    /// root, store none of them (`docs/crawler/networking.md#sitemaps`).
    sitemap_products: Vec<CrawledPage>,
}

/// Relays the pages Spider broadcasts through the local filter, and the sitemap products once
/// the root page allows them, to the
/// consumer until the broadcast closes and every accepted page is delivered,
/// or the consumer is gone. A rate-limit answer, or the consumer going away
/// while Spider still crawls, or the crawler's shutdown, asks the crawl task to stop; the first
/// reason asked for is returned.
async fn relay_library_pages(
    mut spider_rx: broadcast::Receiver<Page>,
    delivery: PageDelivery<'_>,
    mut filter: LocalFilter,
    diagnostics: &mut CrawlDiagnostics,
    crawl_root_url: &str,
    mut triggers: CrawlStopTriggers<'_>,
    root_verdict: &watch::Sender<Option<RootVerdict>>,
) -> Option<CrawlStopReason> {
    let mut stop_requested = None;
    let mut request_stop = |reason| {
        stop_requested.get_or_insert(reason);
        triggers.crawl.notify_one();
    };
    let mut first_page_seen = false;
    // Accepted URLs wait here instead of blocking the broadcast
    // subscription: Spider's broadcast, a few slots per concurrent fetch,
    // drops pages once the subscriber falls behind, while this queue only
    // holds small normalized URLs and is bounded by the crawl page budget.
    let PageDelivery {
        tx,
        mut sitemap_products,
    } = delivery;
    let mut pending: VecDeque<CrawledPage> = VecDeque::new();
    let mut root_accepted = false;
    let mut broadcast_open = true;

    while broadcast_open || !pending.is_empty() {
        let page = ::tokio::select! {
            biased;
            // The consumer is gone; nothing left to deliver, and every
            // further fetch would be wasted load on the shop.
            () = tx.closed() => {
                if broadcast_open {
                    request_stop(CrawlStopReason::RunEnded);
                }
                break;
            }
            () = shutdown_requested(&mut triggers.shutdown) => {
                triggers.shutdown = None;
                request_stop(CrawlStopReason::Shutdown);
                continue;
            }
            received = spider_rx.recv(), if broadcast_open => match received {
                Ok(page) => page,
                Err(RecvError::Lagged(skipped)) => {
                    diagnostics.lagged += skipped;
                    filter.page_directives.forget_all();
                    continue;
                }
                Err(RecvError::Closed) => {
                    broadcast_open = false;
                    continue;
                }
            },
            permit = tx.reserve(), if !pending.is_empty() => match permit {
                Ok(permit) => {
                    permit.send(pending.pop_front().expect("guarded by the select precondition"));
                    continue;
                }
                // Closed: the next turn's first branch stops the crawl.
                Err(_) => continue,
            },
        };
        if filter.known_pages.answered(page.get_url()) {
            filter.page_directives.forget(&page);
            continue;
        }
        diagnostics.pages_received += 1;
        let status_code = page.status_code.as_u16();
        diagnostics.status_counts.count(status_code);
        let challenge = page_bot_challenge(status_code, &page);
        if challenge.is_some() {
            diagnostics.bot_challenge_pages += 1;
        }

        let is_root = !first_page_seen;
        let mut verdict = None;
        if is_root {
            // A block page refuses the crawl at its root only; below the root it
            // is the 403 it was answered with, like any other.
            let hard_block = challenge
                .is_none()
                .then(|| detect_hard_block(status_code, page.get_html_bytes_u8()))
                .flatten();
            apply_library_page(
                diagnostics,
                crawl_root_url,
                page.get_url(),
                status_code,
                page.final_redirect_destination.as_deref(),
                RootRefusal {
                    anti_bot_tech: page.anti_bot_tech,
                    challenge,
                    hard_block,
                },
            );
            filter.root_redirect_rejected = matches!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::RedirectProblem)
            );
            // Seeds cannot help a crawl whose root failed or refused it.
            let refused =
                diagnostics.failure_kind.is_some() || is_access_denied_status(status_code);
            // Only the shop's own page lets the sitemap products in: not an error, a redirect
            // the crawl did not follow, or a status Spider made up for a failed fetch.
            root_accepted = !refused && (200..300).contains(&status_code);
            verdict = Some(match refused {
                true => RootVerdict::Refused,
                false => RootVerdict::Accepted,
            });
            first_page_seen = true;
        }

        let rate_limit_answer = RateLimitSignal::from_page(status_code, page.headers.as_ref());
        if is_root && rate_limit_answer.is_some() {
            root_accepted = false;
        }
        filter.report_answer(page.get_url(), status_code, rate_limit_answer);
        if diagnostics.rate_limit.is_none()
            && let Some(signal) = rate_limit_answer
        {
            apply_rate_limit_signal(diagnostics, signal);
            request_stop(CrawlStopReason::RateLimited);
        }
        // A challenge or a rate-limit answer is not the page: it stays in the
        // frontier for the next crawl, and neither its links nor its head are
        // the shop's.
        let is_page = challenge.is_none() && rate_limit_answer.is_none();
        let directives = filter.page_directives.judged(&page);
        if is_root && directives.forbids_following() {
            diagnostics.root_directives_forbid_crawl = true;
        }
        if is_root && root_accepted && !directives.forbids_following() {
            pending.extend(sitemap_products.drain(..));
        }
        // A page whose directives forbid following its links, or a page below the root that
        // answered a client error, has them neither crawled (Spider's should-crawl hook refused
        // them) nor kept for the frontier.
        if directives.forbids_following() {
            diagnostics.nofollow_pages += 1;
        }
        if is_page {
            filter.found_links.record_delivered(page.get_url());
            if !directives.forbids_following() {
                if gives_links(status_code, is_root) {
                    filter.found_links.record(
                        page.get_url(),
                        status_code,
                        page.get_html_bytes_u8(),
                        page.page_links.as_deref().into_iter().flatten(),
                    );
                } else {
                    // Recorded without its links, so a redirect that waited on it is settled.
                    filter
                        .found_links
                        .record(page.get_url(), status_code, &[], std::iter::empty());
                }
            }
        }
        // A redirect's target is its one link: it waits in the found links like the others.
        let redirect = filter.redirects.answer(
            status_code,
            page.get_url(),
            page.headers.as_ref(),
            &filter.found_links,
        );
        // Only now that its links are recorded is the page relayed, and the root judged: the
        // crawl chooses its frontier once the relay relayed every page and the root was judged,
        // and on a multi-threaded runtime it would otherwise choose it before these links, which
        // for a root that only names frames, or a frame that redirects, are all it can follow.
        filter.page_directives.forget(&page);
        if let Some(verdict) = verdict {
            root_verdict.send_replace(Some(verdict));
        }

        match redirect {
            RedirectAnswer::Followed => {
                diagnostics.redirects_followed += 1;
                continue;
            }
            RedirectAnswer::Rejected => diagnostics.redirects_rejected += 1,
            RedirectAnswer::NotARedirect => {}
        }

        // A page below the root that still answers a page error after Spider's retries, such as
        // a link the shop builds wrongly, is not stored: the scraper would fetch it in vain. The
        // links of a server error are kept, a client error gives none, and the next crawl that
        // finds the page again asks for it again.
        if !is_root && is_page_error_status(status_code) {
            diagnostics.count_rejection(LocalRejection::PageError);
            continue;
        }

        if directives.refusal().is_some() {
            diagnostics.count_rejection(LocalRejection::PageDirective);
            continue;
        }

        match filter.admit(page.get_url()) {
            Ok(url) => {
                diagnostics.accepted += 1;
                let identity = if is_page {
                    filter.identity_of(&url, &page)
                } else {
                    PageIdentityEvidence::default()
                };
                pending.push_back(
                    CrawledPage::new(url)
                        .with_identity(identity)
                        .challenged(challenge.is_some()),
                );
            }
            Err(rejection) => diagnostics.count_rejection(rejection),
        }
    }
    stop_requested
}

#[async_trait::async_trait]
impl Spider for SpiderImpl {
    async fn crawl(&self, request: CrawlRequest) -> Result<SpiderCrawl, SpiderDiscoveryError> {
        let configured_body_limit = std::env::var(SPIDER_MAX_BODY_BYTES_ENV).ok();
        self.crawl_with_body_limit(request, configured_body_limit.as_deref())
            .await
    }
}

/// The robots directives of the delivered pages, judged once per page by Spider's should-crawl
/// hook and read back by the relay, keyed by page URL, and whether Spider follows links at all.
///
/// An entry lives from the hook to the page's relay. The hook judges a page before Spider
/// broadcasts it, so once a Spider crawl has returned, no entry left means the relay has recorded
/// the links of every page it fetched ([`Self::relayed`]). A page the relay never receives, as the
/// broadcast dropped it, would leave its entry for good, so the relay forgets every entry when it
/// falls behind ([`Self::forget_all`]); a page that still arrives is judged again.
#[derive(Clone)]
struct JudgedDirectives {
    judged: Arc<Mutex<HashMap<String, PageDirectives>>>,
    /// Notified whenever the last entry is forgotten.
    all_relayed: Arc<Notify>,
    /// Set while the crawl visits its frontier: Spider follows no link, so every page it fetches
    /// is one the crawl chose by [priority](super::frontier::FrontierPriority).
    following_paused: Arc<AtomicBool>,
    /// The pages Spider answered on the walk from the root, the known pages' answers included,
    /// until the crawl [takes them](Self::take_walk_answers).
    walk_answers: Arc<Mutex<Option<HashSet<CaseInsensitiveString>>>>,
    /// The crawl root Spider walks from, whose links it follows whatever the root answered.
    root: Arc<Url>,
}

impl JudgedDirectives {
    /// Directives judged on no page yet, recording what Spider answers on the walk from `root`.
    fn walking_from(root: &Url) -> Self {
        Self {
            judged: Arc::default(),
            all_relayed: Arc::default(),
            following_paused: Arc::default(),
            walk_answers: Arc::new(Mutex::new(Some(HashSet::new()))),
            root: Arc::new(root.clone()),
        }
    }

    /// Spider's should-crawl hook: false when the page's robots directives forbid following its
    /// links, so Spider does not crawl them (`docs/crawler/networking.md#page-robots-directives`),
    /// when a page below the root answered a client error ([`gives_links`]), or while following
    /// is paused. The links are recorded either way unless the directives forbid following or
    /// the page gives none.
    fn into_hook(self) -> impl Fn(&Page) -> bool + Send + Sync + 'static {
        move |page| {
            self.record_answered(page.get_url());
            let directives = answered_page_directives(page);
            let is_root = is_same_page(page.get_url(), &self.root);
            let allows_following =
                !directives.forbids_following() && gives_links(page.status_code.as_u16(), is_root);
            self.judged
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(page.get_url().to_owned(), directives);
            allows_following && !self.following_paused.load(Ordering::Relaxed)
        }
    }

    /// Records that Spider answered `page_url`, while the crawl walks from the root. Spider asks
    /// the hook about every page it broadcasts, the root and the known pages' answers included,
    /// before it broadcasts the page.
    fn record_answered(&self, page_url: &str) {
        if let Some(answers) = self
            .walk_answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            answers.insert(CaseInsensitiveString::from(page_url));
        }
    }

    /// The pages Spider answered on the walk from the root; it records no more.
    fn take_walk_answers(&self) -> HashSet<CaseInsensitiveString> {
        self.walk_answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default()
    }

    fn pause_following(&self) {
        self.following_paused.store(true, Ordering::Relaxed);
    }

    fn resume_following(&self) {
        self.following_paused.store(false, Ordering::Relaxed);
    }

    /// Drops the directives the hook judged on a page the relay skips or has relayed.
    fn forget(&self, page: &Page) {
        self.remove(page.get_url());
    }

    /// Drops every judged entry, when the relay fell behind and some pages never reach it.
    fn forget_all(&self) {
        self.judged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.all_relayed.notify_waiters();
    }

    /// The directives the hook judged on the page, or judged now for a page Spider delivered
    /// without asking the hook. The page stays unrelayed until the relay [forgets](Self::forget)
    /// it, once it recorded the page's links.
    fn judged(&self, page: &Page) -> PageDirectives {
        self.judged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(page.get_url())
            .cloned()
            .unwrap_or_else(|| answered_page_directives(page))
    }

    fn remove(&self, url: &str) -> Option<PageDirectives> {
        let mut judged = self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        let removed = judged.remove(url);
        if judged.is_empty() {
            self.all_relayed.notify_waiters();
        }
        removed
    }

    /// How many judged pages the relay has not relayed yet.
    fn unrelayed(&self) -> usize {
        self.judged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns once the relay relayed every page the hook judged.
    async fn relayed(&self) {
        loop {
            let all_relayed = self.all_relayed.notified();
            tokio::pin!(all_relayed);
            all_relayed.as_mut().enable();
            let empty = self
                .judged
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty();
            if empty {
                return;
            }
            all_relayed.await;
        }
    }
}

/// Whether a page that answered `status_code` gives the crawl links to follow and keep. A client
/// error below the root says the page does not exist, so its links are the error template's, and
/// a template that links its neighbours relatively, as antikum.de's 404 page does, nests them
/// under every missing path without end
/// (`docs/crawler/scheduling-and-retries.md#self-nesting-paths`). The crawl root gives its links
/// whatever it answered: they are the shop's entry, and a root that gives nothing fails the crawl.
fn gives_links(status_code: u16, is_root: bool) -> bool {
    is_root || !(400..500).contains(&status_code)
}

/// Whether Spider's page URL `page_url` names the page `url`, whatever its trailing slash.
fn is_same_page(page_url: &str, url: &Url) -> bool {
    page_url.trim_end_matches('/') == url.as_str().trim_end_matches('/')
}

/// The robots directives of an answered page. Only a 2xx answer that is the shop's page carries
/// directives the crawl honours: a redirect or an error page is judged by its status, and a bot
/// challenge says nothing about the page behind it. A rate-limit answer is never a 2xx.
fn answered_page_directives(page: &Page) -> PageDirectives {
    if !page.status_code.is_success()
        || page_bot_challenge(page.status_code.as_u16(), page).is_some()
    {
        return PageDirectives::default();
    }
    let no_headers = HeaderMap::new();
    PageDirectives::of_page(
        page.headers.as_ref().unwrap_or(&no_headers),
        page.get_html_bytes_u8(),
    )
}

/// The bot challenge a delivered page is instead of the page it was asked for, if it provably
/// is one.
fn page_bot_challenge(status_code: u16, page: &Page) -> Option<BotChallenge> {
    let no_headers = HeaderMap::new();
    detect_bot_challenge(
        status_code,
        page.headers.as_ref().unwrap_or(&no_headers),
        page.get_html_bytes_u8(),
    )
}

/// What says the shop refused the root page: Spider's reading of the vendor
/// in front of it, a bot challenge it answered instead of the page, and a
/// firewall's block page that no challenge passes.
#[derive(Debug, Clone, Copy)]
struct RootRefusal {
    anti_bot_tech: AntiBotTech,
    challenge: Option<BotChallenge>,
    hard_block: Option<HardBlock>,
}

/// Records the root page Spider delivered: its status, where it ended up and
/// any failure signal the library or the challenge detector attached to it.
fn apply_library_page(
    diagnostics: &mut CrawlDiagnostics,
    crawl_root_url: &str,
    page_url: &str,
    status_code: u16,
    final_redirect_destination: Option<&str>,
    refusal: RootRefusal,
) {
    let final_url = final_redirect_destination.unwrap_or(page_url);
    diagnostics.http_status = Some(status_code);
    diagnostics.redirect_url = final_redirect_destination
        .filter(|destination| *destination != page_url)
        .and_then(loggable_url);

    if let Some(signal) = page_diagnostic_signal(crawl_root_url, final_url, status_code, refusal) {
        diagnostics.apply_signal(signal);
    }
    diagnostics.hard_block = refusal.hard_block;
    diagnostics.final_url = loggable_url(final_url);
}

/// `url` in the spelling the crawler stores (`docs/crawler/networking.md#stored-urls`), so a
/// diagnostic never carries credentials or session parameters; none when it does not parse.
fn loggable_url(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()
        .map(|url| CrawledUrl::new(url).to_string())
}

fn page_diagnostic_signal(
    crawl_root_url: &str,
    final_url: &str,
    status_code: u16,
    refusal: RootRefusal,
) -> Option<DiagnosticSignal> {
    refusal
        .hard_block
        .map(hard_block_signal)
        .or_else(|| anti_bot_signal(status_code, refusal.anti_bot_tech))
        .or_else(|| refusal.challenge.map(bot_challenge_signal))
        .or_else(|| status_code_signal(status_code))
        .or_else(|| redirect_signal(crawl_root_url, final_url))
}

/// A detected anti-bot vendor only explains a failure when the page was not
/// served: many healthy shops sit behind Cloudflare and answer 200.
fn anti_bot_signal(status_code: u16, anti_bot_tech: AntiBotTech) -> Option<DiagnosticSignal> {
    if (200..300).contains(&status_code) {
        return None;
    }
    match anti_bot_tech {
        AntiBotTech::Cloudflare => Some(DiagnosticSignal::new(
            CrawlFailureKind::CloudflareChallenge,
            "library_cloudflare_antibot",
        )),
        AntiBotTech::None => None,
        _ => Some(DiagnosticSignal::new(
            CrawlFailureKind::BotProtection,
            "library_bot_protection_antibot",
        )),
    }
}

/// A root answered with a bot challenge, a success status included, is refused
/// rather than a tiny crawl.
fn bot_challenge_signal(challenge: BotChallenge) -> DiagnosticSignal {
    match challenge.vendor {
        ChallengeVendor::Cloudflare => DiagnosticSignal::new(
            CrawlFailureKind::CloudflareChallenge,
            "bot_challenge_root_page",
        ),
        ChallengeVendor::Akamai
        | ChallengeVendor::AwsWaf
        | ChallengeVendor::DataDome
        | ChallengeVendor::SiteGround
        | ChallengeVendor::Unattributed => {
            DiagnosticSignal::new(CrawlFailureKind::BotProtection, "bot_challenge_root_page")
        }
    }
}

/// A root answered with a firewall's block page is denied access: no challenge
/// passes it, so it takes the access-denied cooldown, not a challenge's, and
/// keeps precedence over Spider's reading of the same vendor as a challenge.
fn hard_block_signal(_block: HardBlock) -> DiagnosticSignal {
    DiagnosticSignal::new(CrawlFailureKind::AccessDenied, "firewall_block_root_page")
}

fn status_code_signal(status_code: u16) -> Option<DiagnosticSignal> {
    match status_code {
        526 => Some(DiagnosticSignal::new(
            CrawlFailureKind::TlsError,
            "library_permanent_address_or_tls_error",
        )),
        525 => Some(DiagnosticSignal::new(
            CrawlFailureKind::ConnectError,
            "library_dns_or_connect_error",
        )),
        310 => Some(DiagnosticSignal::new(
            CrawlFailureKind::RedirectProblem,
            "library_too_many_redirects",
        )),
        _ => None,
    }
}

fn redirect_signal(crawl_root_url: &str, final_url: &str) -> Option<DiagnosticSignal> {
    let original = Url::parse(crawl_root_url).ok()?;
    let resolved = Url::parse(final_url).ok()?;

    (!is_same_or_www_host(&original, &resolved)).then_some(DiagnosticSignal::new(
        CrawlFailureKind::RedirectProblem,
        "library_redirect_to_unrelated_host",
    ))
}

/// Records the answer that stops the crawl. Spider's reading of a refused
/// root (a vendor block, a JavaScript challenge) keeps precedence over the
/// generic rate-limit failure, like it does over the access-denied one.
fn apply_rate_limit_signal(diagnostics: &mut CrawlDiagnostics, signal: RateLimitSignal) {
    diagnostics.rate_limit = Some(signal);
    if diagnostics.failure_kind.is_none() {
        diagnostics.apply_signal(DiagnosticSignal::new(
            CrawlFailureKind::RateLimited,
            RATE_LIMIT_ANSWER_STOPPED_CRAWL,
        ));
    }
}

const RATE_LIMIT_ANSWER_STOPPED_CRAWL: &str = "rate_limit_answer_stopped_crawl";

/// A rate-limit answer ends the crawl as rate-limited however Spider stopped
/// afterwards: the answered page and the links behind it were not crawled.
/// What the relay stops the crawl task with, and what asks it to.
struct CrawlStopTriggers<'a> {
    /// Wakes the crawl task, which drops its crawl.
    crawl: &'a Notify,
    /// The crawler's shutdown; unset once it has asked.
    shutdown: Option<watch::Receiver<bool>>,
}

/// The completion of a crawl the crawler's shutdown ended, unless a rate-limit answer ended it
/// first.
fn stopped_or(diagnostics: &CrawlDiagnostics) -> CrawlCompletion {
    match diagnostics.stopped_early {
        Some(CrawlStopReason::Shutdown) => CrawlCompletion::Stopped,
        _ => diagnostics.completion,
    }
}

/// Resolves when the crawler's shutdown is requested; never without one.
async fn shutdown_requested(shutdown: &mut Option<watch::Receiver<bool>>) {
    if let Some(shutdown) = shutdown
        && shutdown.wait_for(|requested| *requested).await.is_ok()
    {
        return;
    }
    // Without a shutdown, or once its sender is gone, no stop can come.
    std::future::pending::<()>().await;
}

fn rate_limited_or(diagnostics: &CrawlDiagnostics, completion: CrawlCompletion) -> CrawlCompletion {
    diagnostics
        .rate_limit
        .map_or(completion, CrawlCompletion::RateLimited)
}

fn apply_library_outcome(diagnostics: &mut CrawlDiagnostics, outcome: LibraryOutcome) {
    diagnostics.completion = rate_limited_or(diagnostics, outcome.completion);
    diagnostics.initial_html_length = Some(outcome.initial_html_length);
    diagnostics.initial_should_retry = outcome.initial_should_retry;
    diagnostics.initial_anti_bot = (outcome.initial_anti_bot != AntiBotTech::None)
        .then(|| format!("{:?}", outcome.initial_anti_bot));
    apply_website_status(diagnostics, outcome.status, outcome.meta);
}

fn apply_website_status(
    diagnostics: &mut CrawlDiagnostics,
    status: CrawlStatus,
    meta: WebsiteMetaInfo,
) {
    if diagnostics.failure_kind.is_some() {
        return;
    }

    if let Some(signal) = website_status_signal(status, meta) {
        diagnostics.apply_signal(signal);
    }
}

const CRAWL_ROOT_ACCESS_DENIED: &str = "crawl_root_access_denied";

const CRAWL_ROOT_DIRECTIVES_FORBID_CRAWL: &str = "crawl_root_page_directives_forbid_crawl";

const fn is_access_denied_status(status_code: u16) -> bool {
    matches!(status_code, 401 | 403)
}

/// Distinguishes "the site refused the crawler" and "Spider delivered pages
/// but local filtering accepted none" from a genuinely empty library
/// response; a robots.txt refusal of the root fails the preflight instead, and a root whose own
/// robots directives forbid following its links is a robots refusal too. Library signals keep precedence, so a 403
/// Spider recognised as a JavaScript challenge or a vendor block stays that.
fn apply_local_filter_outcome(diagnostics: &mut CrawlDiagnostics) {
    if diagnostics.failure_kind.is_some() {
        return;
    }
    // The root Spider delivered, or the preflight answer when Spider never
    // fetched it (robots.txt refused or Spider delivered nothing).
    let root_status = diagnostics
        .http_status
        .or(diagnostics.root_preflight_status);
    if root_status.is_some_and(is_access_denied_status) {
        diagnostics.apply_signal(DiagnosticSignal::new(
            CrawlFailureKind::AccessDenied,
            CRAWL_ROOT_ACCESS_DENIED,
        ));
    } else if diagnostics.root_directives_forbid_crawl && diagnostics.accepted <= 1 {
        // The root's own directives kept the crawl from following its links, and nothing else,
        // such as the frontier seeds, made up for it: the shop opted out, like a robots.txt
        // refusal of the root. A root that only refuses capture lets the crawl go on, so how
        // that crawl ends decides its outcome.
        diagnostics.apply_signal(DiagnosticSignal::new(
            CrawlFailureKind::RobotsBlocked,
            CRAWL_ROOT_DIRECTIVES_FORBID_CRAWL,
        ));
    } else if diagnostics.pages_received > 0 && diagnostics.accepted == 0 {
        diagnostics.apply_signal(DiagnosticSignal::new(
            CrawlFailureKind::NoAcceptedPages,
            "local_filters_rejected_all_pages",
        ));
    }
}

fn website_status_signal(status: CrawlStatus, meta: WebsiteMetaInfo) -> Option<DiagnosticSignal> {
    match (status, meta) {
        (CrawlStatus::RateLimited, _) => Some(DiagnosticSignal::new(
            CrawlFailureKind::RateLimited,
            "library_rate_limited_status",
        )),
        (CrawlStatus::Blocked, WebsiteMetaInfo::RequiresJavascript) => Some(DiagnosticSignal::new(
            CrawlFailureKind::JavascriptRequired,
            "library_requires_javascript",
        )),
        (CrawlStatus::Blocked, _) | (CrawlStatus::FirewallBlocked, _) => Some(
            DiagnosticSignal::new(CrawlFailureKind::AccessDenied, "library_blocked_status"),
        ),
        (CrawlStatus::Empty, _) => Some(DiagnosticSignal::new(
            CrawlFailureKind::EmptyCrawl,
            "library_empty_status",
        )),
        (CrawlStatus::ConnectError, _) => Some(DiagnosticSignal::new(
            CrawlFailureKind::ConnectError,
            "library_connect_error_status",
        )),
        (CrawlStatus::ServerError, _) => Some(DiagnosticSignal::new(
            CrawlFailureKind::ServerError,
            "library_server_error_status",
        )),
        (CrawlStatus::Invalid, _) => Some(DiagnosticSignal::new(
            CrawlFailureKind::InvalidUrl,
            "library_invalid_url_status",
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::CRAWLER_ACCEPT;
    use crate::network::robots::RobotsRules;
    use crate::spider::classification::product_url_pattern::ProductUrlPattern;
    use crate::spider::discovery::frontier::CrawlSeeds;
    use crate::spider::discovery::redirects::MAX_REDIRECT_HOPS;
    use crate::spider::discovery::root_host;
    use crate::spider::discovery::sitemap::locations::SitemapSource;
    use crate::spider::discovery::url_shape::{ShapeYield, ShapeYields};
    use crate::spider::utils::url::canonical::{ShopPlatform, canonical_product_url};
    use std::collections::HashSet;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn diagnostics_from_library_page(
        crawl_root_url: &str,
        page_url: &str,
        status_code: u16,
        final_redirect_destination: Option<&str>,
        anti_bot_tech: AntiBotTech,
    ) -> CrawlDiagnostics {
        let mut diagnostics = CrawlDiagnostics::default();
        apply_library_page(
            &mut diagnostics,
            crawl_root_url,
            page_url,
            status_code,
            final_redirect_destination,
            RootRefusal {
                anti_bot_tech,
                challenge: None,
                hard_block: None,
            },
        );
        diagnostics
    }

    fn whitelist_for(root: &str) -> regex::Regex {
        let pattern = configured_host_whitelist(&Url::parse(root).unwrap()).unwrap();
        regex::Regex::new(&pattern).unwrap()
    }

    #[test]
    fn should_allow_only_configured_host_in_spider_fetch_graph() {
        let whitelist = whitelist_for("https://example.com");

        assert!(whitelist.is_match("https://example.com"));
        assert!(whitelist.is_match("https://example.com/"));
        assert!(whitelist.is_match("https://example.com/product/1"));
        assert!(whitelist.is_match("https://example.com/product/1?variant=x"));
        assert!(whitelist.is_match("https://example.com/product/1#reviews"));
        assert!(whitelist.is_match("https://example.com?sort=price"));

        assert!(!whitelist.is_match("https://evil.example/product/1"));
        assert!(!whitelist.is_match("https://example.com.evil.example/product/1"));
        assert!(!whitelist.is_match("https://www.example.com/product/1"));
        assert!(!whitelist.is_match("https://example.com/product\\1"));

        assert!(!whitelist.is_match("//evil.example/product/1"));
        assert!(!whitelist.is_match(r"/\evil.example/product/1"));
        assert!(!whitelist.is_match(r"\\evil.example/product/1"));

        assert!(!whitelist.is_match("mailto:test@example.com"));
        assert!(!whitelist.is_match("javascript:alert(1)"));
        assert!(!whitelist.is_match("data:text/html,test"));
        assert!(!whitelist.is_match("ftp://evil.example/file"));

        assert!(!whitelist.is_match("https://internal.example.com/product/1"));
        assert!(!whitelist.is_match("http://127.0.0.1/product/1"));
    }

    #[test]
    fn should_build_exact_www_host_graph_after_www_root_preflight() {
        let whitelist = whitelist_for("https://www.example.com/");

        assert!(whitelist.is_match("https://www.example.com/product/1"));
        assert!(!whitelist.is_match("https://example.com/product/1"));
    }

    /// Pins every test host to one local listener; the production preflight
    /// and crawl paths run unchanged on top of it.
    struct PinnedTransport {
        addr: SocketAddr,
        hosts: Vec<&'static str>,
    }

    #[async_trait::async_trait]
    impl SpiderTransport for PinnedTransport {
        async fn client_for(
            &self,
            _url: &Url,
            timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            let (hosts, addr) = (self.hosts.clone(), self.addr);
            SpiderClients::build(timeout, move |builder| {
                hosts
                    .iter()
                    .fold(builder, |builder, host| builder.resolve(host, addr))
            })
            .map_err(SpiderTransportError::Client)
        }
    }

    /// Transport that fails with a public-target policy error.
    struct RejectingTransport(PublicTargetError);

    #[async_trait::async_trait]
    impl SpiderTransport for RejectingTransport {
        async fn client_for(
            &self,
            _url: &Url,
            _timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            Err(SpiderTransportError::Target(self.0.clone()))
        }
    }

    #[derive(Clone)]
    enum SiteResponse {
        Html(&'static str, String),
        /// `Html` answered after a delay, like a slow server.
        SlowHtml(Duration, &'static str, String),
        /// An empty answer with extra header lines, each `Name: value\r\n`.
        WithHeaders(&'static str, &'static str),
        /// `Html` with extra header lines, each `Name: value\r\n`.
        HtmlWithHeaders(&'static str, &'static str, String),
        Redirect(&'static str),
        /// Close the connection without answering, like a crashed server.
        Drop,
        /// Accept the request and never answer, like a stalled server.
        Hang,
    }

    /// `(host, target, user_agent, accept_encoding, accept, accept_language)` per request.
    type RequestLog = Arc<tokio::sync::Mutex<Vec<LoggedRequest>>>;
    type LoggedRequest = (String, String, String, String, String, String);
    type SiteHandler = Arc<dyn Fn(&str, usize) -> SiteResponse + Send + Sync>;
    /// A handler that answers by the request's `Host` as well: `(host, target, previous)`.
    type HostSiteHandler = Arc<dyn Fn(&str, &str, usize) -> SiteResponse + Send + Sync>;

    struct TestSite {
        addr: SocketAddr,
        requests: RequestLog,
        server: tokio::task::JoinHandle<()>,
    }

    impl TestSite {
        async fn spawn(handler: SiteHandler) -> Self {
            Self::spawn_for_hosts(Arc::new(move |_, target, previous| {
                handler(target, previous)
            }))
            .await
        }

        async fn spawn_for_hosts(handler: HostSiteHandler) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = RequestLog::default();
            let server = tokio::spawn(serve_site(listener, requests.clone(), handler));
            Self {
                addr,
                requests,
                server,
            }
        }

        fn transport(&self, hosts: &[&'static str]) -> Arc<dyn SpiderTransport> {
            Arc::new(PinnedTransport {
                addr: self.addr,
                hosts: hosts.to_vec(),
            })
        }

        async fn requests_for(&self, target: &str) -> usize {
            self.requests
                .lock()
                .await
                .iter()
                .filter(|(_, seen, ..)| seen == target)
                .count()
        }

        async fn finish(self) -> Vec<LoggedRequest> {
            let log = self.requests.lock().await.clone();
            self.server.abort();
            log
        }
    }

    async fn serve_site(
        listener: tokio::net::TcpListener,
        requests: RequestLog,
        handler: HostSiteHandler,
    ) {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };

            let requests = requests.clone();
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let Ok(bytes_read) = stream.read(&mut request).await else {
                    return;
                };
                let request = String::from_utf8_lossy(&request[..bytes_read]);
                let target = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let header = |name: &str| {
                    request
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case(name)
                                .then_some(value.trim().to_string())
                        })
                        .unwrap_or_default()
                };
                let host = header("host").to_ascii_lowercase();
                let user_agent = header("user-agent");
                let accept_encoding = header("accept-encoding");
                let accept = header("accept");
                let accept_language = header("accept-language");
                let previous = {
                    let mut log = requests.lock().await;
                    let previous = log.iter().filter(|(_, seen, ..)| *seen == target).count();
                    log.push((
                        host.clone(),
                        target.clone(),
                        user_agent,
                        accept_encoding,
                        accept,
                        accept_language,
                    ));
                    previous
                };
                let html_response = |status: &str, extra_headers: &str, body: &str| {
                    format!(
                        "HTTP/1.1 {status}\r\n{extra_headers}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let response = match handler(&host, &target, previous) {
                    SiteResponse::Html(status, body) => html_response(status, "", &body),
                    SiteResponse::HtmlWithHeaders(status, extra_headers, body) => {
                        html_response(status, extra_headers, &body)
                    }
                    SiteResponse::SlowHtml(delay, status, body) => {
                        tokio::time::sleep(delay).await;
                        html_response(status, "", &body)
                    }
                    SiteResponse::WithHeaders(status, extra_headers) => format!(
                        "HTTP/1.1 {status}\r\n{extra_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    SiteResponse::Redirect(location) => format!(
                        "HTTP/1.1 301 Moved Permanently\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    SiteResponse::Drop => return,
                    SiteResponse::Hang => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                };
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    }

    fn regression_site(target: &str, _previous: usize) -> SiteResponse {
        match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<!doctype html>
                    <a href="/product/1">Product</a>
                    <a href="category/1">Category</a>
                    <a href="?page=2">Next</a>
                    <a href="/category/">Nested category</a>
                    <a href="http://evil.example/product/1">External</a>"#
                    .to_string(),
            ),
            "/category/" | "/category" => SiteResponse::Html(
                "200 OK",
                r#"<a href="product/2">Nested product</a>"#.to_string(),
            ),
            "/product/1" | "/category/1" | "/?page=2" | "/category/product/2" => {
                SiteResponse::Html("200 OK", "<p>page</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    /// A crawl that reads no sitemap, so a test of another behaviour counts only the pages it
    /// is about; the sitemap tests read them with [`with_sitemaps`].
    const NO_SITEMAPS: SitemapLimits = SitemapLimits {
        max_requests: 0,
        max_file_bytes: 0,
        max_urls_per_file: 0,
        max_urls: 0,
        budget_divisor: 4,
    };

    fn test_config() -> CrawlerConfig {
        CrawlerConfig {
            sitemaps: NO_SITEMAPS,
            delay_millis: 0,
            request_timeout_secs: 2,
            concurrency_limit: 4,
            channel_size: 32,
            max_pages_per_crawl: 10,
            max_crawl_duration: Duration::from_secs(10),
            preflight_retry: RetryPolicy {
                max_attempts: 2,
                base_delay: Duration::from_millis(10),
                max_delay: Duration::from_millis(20),
            },
            ..CrawlerConfig::default()
        }
    }

    async fn run_crawl(
        spider: &SpiderImpl,
        root: &str,
    ) -> Result<(HashSet<String>, CrawlDiagnostics), SpiderDiscoveryError> {
        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root(root, CrawlPace::default()),
                Some("8388608"),
            )
            .await?;
        let mut discovered = HashSet::new();
        while let Some(page) = pages.recv().await {
            discovered.insert(page.url.to_string());
        }
        Ok((discovered, diagnostics.await.unwrap()))
    }

    #[tokio::test]
    async fn should_discover_relative_links_with_real_spider_impl() {
        let site = TestSite::spawn(Arc::new(regression_site)).await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "evil.example"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let request_log = site.finish().await;

        assert!(
            diagnostics.failure_kind.is_none(),
            "unexpected crawl diagnostics: {diagnostics:?}"
        );
        assert!(discovered.len() > 1, "only the root page was discovered");
        for expected in [
            "http://example.com/",
            "http://example.com/product/1",
            "http://example.com/category/1",
            "http://example.com/?page=2",
            "http://example.com/category/product/2",
        ] {
            assert!(discovered.contains(expected), "missing {expected}");
        }
        assert!(!discovered.contains("http://example.com/product/2"));
        assert!(!discovered.iter().any(|url| url.contains("evil.example")));
        assert_eq!(
            request_log
                .iter()
                .filter(|(host, ..)| host == "evil.example")
                .count(),
            0,
            "external host was requested: {request_log:?}"
        );
        // Preflight, robots.txt and every Spider page must identify the crawler;
        // anonymous clients are refused by common shop platforms.
        assert!(
            request_log
                .iter()
                .all(|(_, _, user_agent, ..)| user_agent == CRAWLER_USER_AGENT),
            "request without the spider user agent: {request_log:?}"
        );
        // Spider's reqwest would otherwise advertise zstd, which fix(#1174)
        // excluded; the injected client must carry the same default.
        assert!(
            request_log
                .iter()
                .all(|(_, _, _, accept_encoding, ..)| accept_encoding == SPIDER_ACCEPT_ENCODING),
            "request without the spider accept-encoding: {request_log:?}"
        );
        // The scraper sends the same negotiation, so it fetches the site the
        // spider learned the URL patterns from.
        assert!(
            request_log
                .iter()
                .all(|(.., accept, accept_language)| accept == CRAWLER_ACCEPT
                    && accept_language.is_empty()),
            "request with another content negotiation: {request_log:?}"
        );
        assert!(
            request_log
                .iter()
                .any(|(_, target, ..)| target == "/robots.txt")
        );
        assert_eq!(diagnostics.accepted, discovered.len());
        assert_eq!(diagnostics.pages_received, discovered.len());
        assert_eq!(diagnostics.http_status, Some(200));
        assert!(
            diagnostics
                .initial_html_length
                .is_some_and(|length| length > 0)
        );
        assert_eq!(diagnostics.rejected_host, 0);
        assert_eq!(diagnostics.lagged, 0);
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
    }

    fn canonical_link_site(target: &str, _previous: usize) -> SiteResponse {
        match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/collections/all/products/ladle">Ladle</a>
                   <a href="/products/old">Moved</a>"#
                    .to_string(),
            ),
            "/collections/all/products/ladle" => SiteResponse::Html(
                "200 OK",
                r#"<!doctype html><html><head>
                   <script>Shopify.shop = "shop.myshopify.com";</script>
                   <link rel="canonical" href="/products/ladle">
                   </head><body></body></html>"#
                    .to_string(),
            ),
            "/products/old" => SiteResponse::Redirect("/products/new"),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    /// Each delivered page carries what its own head declares. A redirected URL is not a page:
    /// its target is, and that one answers 404 here.
    #[tokio::test]
    async fn should_deliver_each_page_with_the_identity_its_head_declares() {
        let site = TestSite::spawn(Arc::new(canonical_link_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let SpiderCrawl { mut pages, .. } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                Some("8388608"),
            )
            .await
            .unwrap();
        let mut identities = std::collections::HashMap::new();
        while let Some(page) = pages.recv().await {
            identities.insert(page.url.to_string(), page.identity);
        }
        site.finish().await;

        let collection_page = &identities["http://example.com/collections/all/products/ladle"];
        assert_eq!(
            collection_page
                .canonical_link
                .as_ref()
                .map(ToString::to_string)
                .as_deref(),
            Some("http://example.com/products/ladle")
        );
        assert_eq!(collection_page.platform, Some(ShopPlatform::Shopify));
        assert_eq!(identities.get("http://example.com/products/old"), None);
        assert_eq!(
            identities.get("http://example.com/products/new"),
            Some(&PageIdentityEvidence::default())
        );
    }

    /// The crawl's robots.txt decides whether a collection page names its Shopify product URL:
    /// where robots.txt disallows `/products/`, no rule moves the page, which is stored as
    /// fetched (`docs/crawler/networking.md#canonical-product-urls`).
    #[tokio::test]
    async fn should_apply_the_shopify_rule_only_where_robots_txt_allows_the_product_url() {
        let pattern = crate::spider::classification::product_url_pattern::ProductUrlPattern::parse(
            r"/products/[^/]+$",
        )
        .unwrap();
        for (robots, expected) in [
            (
                "User-agent: *\nDisallow: /cart\n",
                Some("http://example.com/products/ladle"),
            ),
            ("User-agent: *\nDisallow: /products/\n", None),
        ] {
            // The collection page names no canonical link, so only the Shopify rule can move it.
            let site = TestSite::spawn(Arc::new(move |target: &str, _| match target {
                "/robots.txt" => SiteResponse::Html("200 OK", robots.to_string()),
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<a href="/collections/all/products/ladle">Ladle</a>"#.to_string(),
                ),
                "/collections/all/products/ladle" => SiteResponse::Html(
                    "200 OK",
                    r#"<!doctype html><html><head>
                       <script>Shopify.shop = "shop.myshopify.com";</script>
                       </head><body></body></html>"#
                        .to_string(),
                ),
                _ => SiteResponse::Html("404 Not Found", String::new()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let SpiderCrawl { mut pages, .. } = spider
                .crawl_with_body_limit(
                    CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                    Some("8388608"),
                )
                .await
                .unwrap();
            let mut collection_page = None;
            while let Some(page) = pages.recv().await {
                if page.url.as_url().path() == "/collections/all/products/ladle" {
                    collection_page = Some(page);
                }
            }
            site.finish().await;

            let page = collection_page.expect("collection page delivered");
            assert_eq!(
                canonical_product_url(
                    &page.url,
                    &page.identity,
                    Some(ShopPlatform::Shopify),
                    &pattern
                )
                .map(|url| url.to_string())
                .as_deref(),
                expected,
                "{robots}"
            );
            assert_eq!(
                page.identity.platform_product_urls.is_empty(),
                expected.is_none(),
                "{robots}"
            );
        }
    }

    fn entity_encoded_href_site(target: &str, _previous: usize) -> SiteResponse {
        match target {
            "/robots.txt" => {
                SiteResponse::Html("200 OK", "User-agent: *\nDisallow: /private/\n".to_string())
            }
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<!doctype html>
                    <a href="/single.asp?c=&amp;offset=20&amp;id=113">Product</a>
                    <a href="/shop?currency=EUR&amp;page=8">Currency page</a>
                    <a href="/shop?page=9&amp;utm_source=mail">Tracked page</a>
                    <a href="/index.php?category=26245&amp;page=3">Category page</a>
                    <a href="/literal?x=1&y=2">Literal ampersand</a>
                    <a href="/encoded?q=a%26b">Percent-encoded ampersand</a>
                    <a href="/private&sol;page">Robots-disallowed once decoded</a>
                    <a href="/post?p=1&amp;replytocom=55">Blacklisted once decoded</a>
                    <a href="/double?cat=5&amp;amp;page=2">Double-encoded</a>"#
                    .to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>page</p>".to_string()),
        }
    }

    #[tokio::test]
    async fn should_fetch_and_emit_entity_decoded_urls_when_hrefs_carry_html_entities() {
        let site = TestSite::spawn(Arc::new(entity_encoded_href_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let request_log = site.finish().await;

        let expected = [
            "http://example.com/single.asp?c=&offset=20&id=113",
            "http://example.com/shop?page=9",
            "http://example.com/index.php?category=26245&page=3",
            "http://example.com/literal?x=1&y=2",
            "http://example.com/encoded?q=a%26b",
            // Decoded once, as a browser does; the shop answers the same URL.
            "http://example.com/double?cat=5&amp;page=2",
        ];
        for url in expected {
            assert!(discovered.contains(url), "missing {url} in {discovered:?}");
        }
        // The shop must receive the decoded query, or it renders the wrong page
        // and every link discovered from it inherits the mistake.
        for target in [
            "/single.asp?c=&offset=20&id=113",
            "/shop?page=9",
            "/index.php?category=26245&page=3",
        ] {
            assert!(
                request_log
                    .iter()
                    .any(|(_, requested, ..)| requested == target),
                "missing request for {target}: {request_log:?}"
            );
        }
        // Spider follows neither a presentation parameter nor an action, also behind `&amp;`,
        // so the currency and reply-to links cost no request.
        assert!(
            !request_log.iter().any(|(_, target, ..)| target
                .contains("currency")
                || target.contains("replytocom")),
            "presentation or action link fetched: {request_log:?}"
        );
        // Decoding never turns a link Spider admitted into one that robots.txt or the
        // blacklist refuses.
        assert!(
            !request_log
                .iter()
                .any(|(_, target, ..)| target.starts_with("/private/")
                    || target.contains("&replytocom=")),
            "decoded URL bypassed robots.txt or the blacklist: {request_log:?}"
        );
        // Spider still fetches the raw links the decoder refused, but they are never emitted.
        assert!(
            !discovered
                .iter()
                .any(|url| url.contains("replytocom") || url.contains("sol;")),
            "refused link emitted: {discovered:?}"
        );
        assert_eq!(diagnostics.rejected_blacklist, 1, "{diagnostics:?}");
    }

    fn link_decoder_with_robots(robots_txt: &str) -> FoundLinkDecoder {
        let root = Url::parse("https://www.example.com/").unwrap();
        let mut deny_list: Vec<String> = CrawledUrl::spider_deny_patterns()
            .into_iter()
            .map(String::from)
            .collect();
        deny_list.extend(RobotsRules::parse(robots_txt).deny_list().patterns);
        FoundLinkDecoder {
            host_whitelist: Regex::new(&configured_host_whitelist(&root).unwrap()).unwrap(),
            deny_list: Arc::new(RegexSet::new(deny_list).unwrap()),
            refused: RefusedLinks::default(),
        }
    }

    fn decode_link(decoder: &FoundLinkDecoder, link: &str) -> String {
        decoder.decode(link.into()).inner().to_string()
    }

    #[test]
    fn link_decoder_should_decode_character_references_seen_on_shops() {
        let decoder = link_decoder_with_robots("");

        for (link, expected) in [
            (
                "https://www.example.com/single.asp?c=&amp;offset=20&amp;id=113",
                "https://www.example.com/single.asp?c=&offset=20&id=113",
            ),
            (
                "https://www.example.com/shop?currency=EUR&amp;page=8",
                "https://www.example.com/shop?page=8",
            ),
            (
                "https://www.example.com/index.php?category=26245&amp;page=3",
                "https://www.example.com/index.php?category=26245&page=3",
            ),
            // The decoded URL is returned in the form reqwest requests.
            (
                "https://www.example.com/caf&eacute;?a=1&amp;b=2",
                "https://www.example.com/caf%C3%A9?a=1&b=2",
            ),
            (
                "https://www.example.com/literal?x=1&y=2",
                "https://www.example.com/literal?x=1&y=2",
            ),
            (
                "https://www.example.com/encoded?q=a%26b",
                "https://www.example.com/encoded?q=a%26b",
            ),
        ] {
            assert_eq!(decode_link(&decoder, link), expected);
        }
    }

    #[test]
    fn link_decoder_should_drop_non_identity_parameters_when_link_has_no_character_reference() {
        let decoder = link_decoder_with_robots("");

        for (link, expected) in [
            (
                "https://www.example.com/products/1?utm_source=mail&fbclid=x",
                "https://www.example.com/products/1",
            ),
            (
                "https://www.example.com/products/netsuke?variant=4211",
                "https://www.example.com/products/netsuke",
            ),
            (
                "https://www.example.com/catalog/product_info.php?products_id=7&osCsid=a1b2",
                "https://www.example.com/catalog/product_info.php?products_id=7",
            ),
            (
                "https://www.example.com/products/1?id=2",
                "https://www.example.com/products/1?id=2",
            ),
        ] {
            assert_eq!(decode_link(&decoder, link), expected);
            assert!(!is_refused_link(&decoder.refused, link), "{link}");
        }
    }

    #[test]
    fn link_decoder_should_keep_raw_link_when_decoded_url_breaks_an_admission_rule() {
        let decoder =
            link_decoder_with_robots("User-agent: *\nDisallow: /private/\nDisallow: /admin\n");

        for link in [
            // robots.txt, which Spider matches on the path only
            "https://www.example.com/private&sol;page",
            // URL blacklist
            "https://www.example.com/post?p=1&amp;replytocom=55",
            // judged on the requested form, where `\..\` collapses to `/admin`
            "https://www.example.com/a&bsol;..&bsol;admin",
        ] {
            assert_eq!(decode_link(&decoder, link), link);
            assert!(
                is_refused_link(&decoder.refused, link),
                "{link} not recorded"
            );
        }
    }

    #[test]
    fn link_decoder_should_hand_spider_a_refused_link_when_the_link_nests_its_own_path() {
        let decoder = link_decoder_with_robots("");
        let nesting =
            "https://www.example.com/tische/impressum/wegbeschreibung/impressum/wegbeschreibung/";
        let deep = "https://www.example.com/de/moebel/schraenke/vitrinen/biedermeier/vitrine-123/";

        assert_eq!(decode_link(&decoder, nesting), UNFOLLOWED_LINK);
        assert!(!decoder.admits(UNFOLLOWED_LINK));
        assert_eq!(decode_link(&decoder, deep), deep);
    }

    #[test]
    fn link_decoder_should_decode_backslash_reference_like_a_literal_backslash() {
        let decoder = link_decoder_with_robots("");
        let link = "https://www.example.com/a&bsol;..&bsol;admin";

        assert_eq!(decode_link(&decoder, link), "https://www.example.com/admin");
        assert!(!is_refused_link(&decoder.refused, link));
    }

    #[test]
    fn crawl_completion_should_distinguish_normal_budget_and_timeout_endings() {
        let budget = Duration::from_secs(600);

        assert_eq!(
            crawl_completion(Duration::from_secs(30), budget, 50, 10_000),
            CrawlCompletion::Completed
        );
        assert_eq!(
            crawl_completion(Duration::from_secs(30), budget, 10_000, 10_000),
            CrawlCompletion::PageBudgetReached
        );
        assert_eq!(
            crawl_completion(budget, budget, 4_000, 10_000),
            CrawlCompletion::HardTimeoutTruncated
        );
        assert_eq!(
            crawl_completion(budget + Duration::from_secs(1), budget, 10_000, 10_000),
            CrawlCompletion::PageBudgetReached
        );
        let left = |urls: usize, unproductive: usize| CrawlDiscovery {
            frontier: (0..urls)
                .map(|index| Url::parse(&format!("https://example.com/{index}")).unwrap())
                .collect(),
            unproductive,
            ..CrawlDiscovery::default()
        };
        assert_eq!(
            completion_with_frontier(CrawlCompletion::Completed, false, 0, &left(1, 0)),
            CrawlCompletion::HardTimeoutTruncated
        );
        assert_eq!(
            completion_with_frontier(CrawlCompletion::PageBudgetReached, false, 0, &left(1, 0)),
            CrawlCompletion::PageBudgetReached
        );
        assert_eq!(
            completion_with_frontier(CrawlCompletion::Completed, false, 0, &left(0, 0)),
            CrawlCompletion::Completed
        );
    }

    /// A crawl whose relay fell behind lost pages, and relayed pages of its walk from the root
    /// after it turned to its frontier, so it cannot tell which shape its frontier pages were:
    /// it hands on no shape yields.
    #[test]
    fn should_hand_on_no_shape_yields_of_a_crawl_that_lost_pages_to_lag() {
        let judged = || CrawlDiscovery {
            frontier: vec![example("/list/page-9/")],
            shape_yields: [(
                "/list/{x}/".to_owned(),
                ShapeYield {
                    pages: 300,
                    productive_pages: 0,
                },
            )]
            .into_iter()
            .collect(),
            ..CrawlDiscovery::default()
        };
        let truncated = CrawlCompletion::HardTimeoutTruncated;

        let mut lagged = judged();
        assert_eq!(settle_discovery(truncated, true, 1, &mut lagged), truncated);
        assert!(lagged.shape_yields.is_empty(), "{lagged:?}");

        let mut relayed = judged();
        assert_eq!(
            settle_discovery(truncated, true, 0, &mut relayed),
            truncated
        );
        assert_eq!(relayed.shape_yields, judged().shape_yields);
    }

    /// A crawler trap's URLs are visited last; a crawl that ran out of time on them reached
    /// everything else and is complete, but one that left other URLs too, or was stopped, is not.
    #[test]
    fn should_complete_a_crawl_that_left_only_urls_of_unproductive_shapes() {
        let left = |urls: usize, unproductive: usize, unrecorded: usize| CrawlDiscovery {
            frontier: (0..urls)
                .map(|index| Url::parse(&format!("https://example.com/{index}")).unwrap())
                .collect(),
            unproductive,
            unrecorded,
            unrecorded_productive: unrecorded,
            confirmed_unproductive: unproductive,
            ..CrawlDiscovery::default()
        };
        let truncated = CrawlCompletion::HardTimeoutTruncated;

        assert_eq!(
            completion_with_frontier(truncated, true, 0, &left(3, 3, 0)),
            CrawlCompletion::Completed
        );
        assert_eq!(
            completion_with_frontier(CrawlCompletion::Completed, false, 0, &left(3, 3, 0)),
            CrawlCompletion::Completed
        );
        assert_eq!(
            completion_with_frontier(truncated, true, 1, &left(3, 3, 0)),
            truncated,
            "the crawl lost a page, whose links it never saw, to its relay falling behind"
        );
        assert_eq!(
            completion_with_frontier(CrawlCompletion::Completed, false, 1, &left(3, 3, 0)),
            truncated,
            "a crawl that lost a page left more than its frontier"
        );
        assert_eq!(
            completion_with_frontier(truncated, true, 0, &left(3, 2, 0)),
            truncated,
            "a URL of a productive shape is left"
        );
        assert_eq!(
            completion_with_frontier(truncated, false, 0, &left(3, 3, 0)),
            truncated,
            "the crawl was stopped, not out of time"
        );
        assert_eq!(
            completion_with_frontier(truncated, true, 0, &left(3, 3, 1)),
            truncated,
            "the crawl does not know every link it found"
        );
        assert_eq!(
            completion_with_frontier(
                truncated,
                true,
                0,
                &CrawlDiscovery {
                    confirmed_unproductive: 2,
                    ..left(3, 3, 0)
                }
            ),
            truncated,
            "the crawl did not find every one of those shapes unproductive itself"
        );
        assert_eq!(
            completion_with_frontier(truncated, true, 0, &left(0, 0, 0)),
            truncated,
            "nothing was left, yet the crawl ran out of time"
        );
        assert_eq!(
            completion_with_frontier(CrawlCompletion::Completed, false, 0, &left(3, 3, 1)),
            truncated,
            "a crawl that does not know every link it found left more than its frontier"
        );
        assert_eq!(
            completion_with_frontier(
                truncated,
                true,
                0,
                &CrawlDiscovery {
                    unrecorded_productive: 0,
                    ..left(3, 3, 5)
                }
            ),
            CrawlCompletion::Completed,
            "the links it could not record are all of unproductive shapes"
        );
    }

    #[test]
    fn should_walk_from_the_root_for_a_quarter_of_a_continuation_and_half_of_an_incremental_crawl()
    {
        let budget = Duration::from_secs(600);

        assert_eq!(
            link_discovery_duration(budget, CrawlKind::Full, true),
            Duration::from_secs(150)
        );
        assert_eq!(
            link_discovery_duration(budget, CrawlKind::Incremental, true),
            Duration::from_secs(300)
        );
        assert_eq!(
            link_discovery_duration(budget, CrawlKind::Full, false),
            budget
        );
        assert_eq!(
            link_discovery_duration(budget, CrawlKind::Incremental, false),
            budget
        );
    }

    #[test]
    fn crawl_completion_should_use_stable_persisted_identifiers() {
        assert_eq!(
            [
                CrawlCompletion::Completed,
                CrawlCompletion::PageBudgetReached,
                CrawlCompletion::HardTimeoutTruncated,
                CrawlCompletion::RateLimited(RateLimitSignal {
                    status: 429,
                    retry_after: None,
                }),
            ]
            .map(CrawlCompletion::as_str),
            [
                "COMPLETED",
                "PAGE_BUDGET_REACHED",
                "HARD_TIMEOUT_TRUNCATED",
                "RATE_LIMITED"
            ]
        );
        assert_eq!(
            serde_json::to_string(&CrawlCompletion::HardTimeoutTruncated).unwrap(),
            "\"HARD_TIMEOUT_TRUNCATED\""
        );
        assert!(CrawlCompletion::Completed.is_full());
        assert!(CrawlCompletion::PageBudgetReached.is_full());
        assert!(!CrawlCompletion::HardTimeoutTruncated.is_full());
        assert!(
            !CrawlCompletion::RateLimited(RateLimitSignal {
                status: 503,
                retry_after: Some(Duration::from_secs(60)),
            })
            .is_full()
        );
    }

    #[test]
    fn crawl_pace_should_double_the_delay_per_rate_limited_crawl_up_to_one_minute() {
        let pace = CrawlPace::after_rate_limited_crawls;

        assert_eq!(CrawlPace::default().delay_millis(500), 500);
        assert_eq!(pace(0).delay_millis(0), 0);
        assert_eq!(pace(1).delay_millis(500), 1_000);
        assert_eq!(pace(2).delay_millis(500), 2_000);
        assert_eq!(
            pace(1).delay_millis(0),
            1_000,
            "slows from the default delay"
        );
        assert_eq!(pace(1).delay_millis(5_000), 10_000);
        assert_eq!(pace(7).delay_millis(500), MAX_CRAWL_DELAY_MILLIS);
        assert_eq!(pace(u32::MAX).delay_millis(500), MAX_CRAWL_DELAY_MILLIS);
        assert_eq!(
            pace(3).delay_millis(90_000),
            90_000,
            "never faster than configured"
        );
    }

    mod bot_challenge_pages {
        use super::*;

        const CHALLENGE: &str =
            "<html><head><title>Just a moment...</title></head><body></body></html>";

        const BLOCK: &str = "<html><head><title>Attention Required! | Cloudflare</title>\
</head><body><div id=\"cf-error-details\"><h1>Sorry, you have been blocked</h1>\
</div></body></html>";

        /// Cloudflare's error 1020 page for a request a firewall rule denied.
        const ERROR_1020: &str = "<html><head><title>Access denied | example.com | Cloudflare\
</title></head><body><div class=\"cf-error-title\"><h1>Access denied</h1>\
<span class=\"cf-code-label\">Error code <span>1020</span></span></div></body></html>";

        fn cloudflare_403(body: &str) -> SiteResponse {
            SiteResponse::HtmlWithHeaders(
                "403 Forbidden",
                "server: cloudflare\r\ncf-ray: 8f0a1b2c3d4e5f60-FRA\r\n",
                body.to_string(),
            )
        }

        fn block_page() -> SiteResponse {
            cloudflare_403(BLOCK)
        }

        /// Cloudflare's block pages refuse the crawler outright: access denied with that
        /// kind's cooldown, never a challenge, even though Spider reads the vendor as one. The
        /// diagnostics name the page's vendor and evidence for the failure log.
        #[tokio::test]
        async fn should_deny_access_to_a_crawl_whose_root_answers_a_firewall_block_page() {
            for (body, evidence) in [
                (BLOCK, "cloudflare_block_title"),
                (ERROR_1020, "cloudflare_error_1020"),
            ] {
                let site =
                    TestSite::spawn(Arc::new(move |_: &str, _: usize| cloudflare_403(body))).await;
                let spider =
                    SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

                let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
                site.finish().await;

                assert_eq!(
                    diagnostics.failure_kind,
                    Some(CrawlFailureKind::AccessDenied),
                    "{diagnostics:?}"
                );
                assert_eq!(
                    diagnostics.diagnostic_reason.as_deref(),
                    Some("firewall_block_root_page")
                );
                assert_eq!(
                    diagnostics.hard_block,
                    Some(HardBlock {
                        vendor: ChallengeVendor::Cloudflare,
                        evidence,
                    })
                );
                assert_eq!(diagnostics.bot_challenge_pages, 0);
            }
        }

        /// No later crawl passes a block page either, so below the root it is the 403 it was
        /// answered with: delivered, not left in the frontier to keep the crawl unfinished.
        #[tokio::test]
        async fn should_take_a_firewall_block_page_below_the_root_for_its_403() {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<a href="/chairs">Chairs</a><a href="/tables">Tables</a>"#.to_string(),
                ),
                "/chairs" => block_page(),
                "/tables" => SiteResponse::Html("200 OK", "<h1>Tables</h1>".to_string()),
                _ => SiteResponse::Html("404 Not Found", String::new()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics, discovery) =
                run_seeded_crawl(&spider, CrawlSeeds::default()).await;
            site.finish().await;

            assert_eq!(diagnostics.failure_kind, None, "{diagnostics:?}");
            assert_eq!(diagnostics.hard_block, None, "{diagnostics:?}");
            assert_eq!(diagnostics.status_counts.client_error, 1, "{diagnostics:?}");
            assert_eq!(diagnostics.bot_challenge_pages, 0);
            assert_eq!(
                diagnostics.completion,
                CrawlCompletion::Completed,
                "{diagnostics:?}"
            );
            assert!(discovery.frontier.is_empty(), "{discovery:?}");
        }

        #[tokio::test]
        async fn should_fail_a_crawl_whose_root_answers_an_aws_waf_captcha_with_405() {
            let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
                SiteResponse::HtmlWithHeaders(
                    "405 Method Not Allowed",
                    "x-amzn-waf-action: captcha\r\n",
                    "<html><head><title></title></head><body></body></html>".to_string(),
                )
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::BotProtection),
                "{diagnostics:?}"
            );
            assert_eq!(diagnostics.http_status, Some(405));
            assert_eq!(diagnostics.bot_challenge_pages, 1);
        }

        #[tokio::test]
        async fn should_fail_a_crawl_whose_root_answers_a_challenge_with_200_as_that_challenge() {
            let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
                SiteResponse::Html("200 OK", CHALLENGE.to_string())
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::CloudflareChallenge),
                "{diagnostics:?}"
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some("bot_challenge_root_page")
            );
            assert_eq!(diagnostics.bot_challenge_pages, 1);
        }

        /// A vendor's challenge header reaches the detector through the page Spider delivers, so a
        /// `202` interstitial is recognised by it even when its markup names no vendor.
        #[tokio::test]
        async fn should_fail_a_crawl_whose_root_answers_a_202_interstitial_by_its_header() {
            let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
                SiteResponse::HtmlWithHeaders(
                    "202 Accepted",
                    "sg-captcha: challenge\r\n",
                    "<html><head><title>shop.example</title></head><body><p>Please wait.</p></body></html>"
                        .to_string(),
                )
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::BotProtection),
                "{diagnostics:?}"
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some("bot_challenge_root_page")
            );
            assert_eq!(diagnostics.http_status, Some(202));
        }

        /// Spider reports a crawl whose root answered `202` idle, like a healthy one; only the
        /// filter task recognises the challenge, so the seed phase waits for its judgement.
        #[tokio::test]
        async fn should_fetch_no_seed_after_a_challenged_root() {
            let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
                SiteResponse::HtmlWithHeaders(
                    "202 Accepted",
                    "sg-captcha: challenge\r\n",
                    "<html><body><p>Please wait.</p></body></html>".to_string(),
                )
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
            let seeds = CrawlSeeds {
                frontier: (1..=5).map(|i| example(&format!("/seed/{i}"))).collect(),
                ..CrawlSeeds::default()
            };

            let (_, diagnostics, _) = run_seeded_crawl(&spider, seeds).await;
            let requests = site.finish().await;

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::BotProtection),
                "{diagnostics:?}"
            );
            assert!(
                !requests
                    .iter()
                    .any(|(_, target, ..)| target.starts_with("/seed/")),
                "{requests:?}"
            );
        }

        #[tokio::test]
        async fn should_count_a_challenged_listing_page_without_failing_an_ordinary_root() {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<html><head><title>Antiques</title></head><body><a href="/chairs">Chairs</a></body></html>"#
                        .to_string(),
                ),
                _ => SiteResponse::Html("200 OK", CHALLENGE.to_string()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(diagnostics.failure_kind, None, "{diagnostics:?}");
            assert_eq!(diagnostics.bot_challenge_pages, 1);
        }

        /// A challenge is not the shop's page, so the `noindex, nofollow` Cloudflare sends with it
        /// counts as no page directive, and Spider's hook does not stop at it either.
        #[tokio::test]
        async fn should_not_count_the_directives_of_a_challenge_as_the_pages() {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<html><head><title>Antiques</title></head><body><a href="/chairs">Chairs</a></body></html>"#
                        .to_string(),
                ),
                "/chairs" => SiteResponse::HtmlWithHeaders(
                    "200 OK",
                    "X-Robots-Tag: noindex, nofollow\r\n",
                    CHALLENGE.replace("<body>", r#"<body><a href="/behind-challenge">x</a>"#),
                ),
                _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            let requested = site.finish().await;

            assert!(
                requested
                    .iter()
                    .any(|(_, target, ..)| target == "/behind-challenge"),
                "the challenge's nofollow does not stop the crawl: {requested:?}"
            );
            assert_eq!(diagnostics.bot_challenge_pages, 1, "{diagnostics:?}");
            assert_eq!(diagnostics.nofollow_pages, 0, "{diagnostics:?}");
            assert_eq!(diagnostics.rejected_page_directive, 0, "{diagnostics:?}");
        }

        /// A crawl that ended well within its budget and left only a challenged page is cut short
        /// by that frontier, but did not run out of time: the shop fits one crawl.
        #[tokio::test]
        async fn should_cut_short_without_running_out_of_time_a_crawl_that_left_a_challenged_page()
        {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<a href="/chairs">Chairs</a><a href="/product/1">1</a>"#.to_string(),
                ),
                "/chairs" => SiteResponse::Html("200 OK", CHALLENGE.to_string()),
                _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics, discovery) =
                run_seeded_crawl(&spider, CrawlSeeds::default()).await;
            site.finish().await;

            assert_eq!(diagnostics.failure_kind, None, "{diagnostics:?}");
            assert_eq!(discovery.frontier, [example("/chairs")]);
            assert_eq!(
                diagnostics.completion,
                CrawlCompletion::HardTimeoutTruncated
            );
            assert!(!diagnostics.ran_out_of_time, "{diagnostics:?}");
        }

        /// A challenge is not the page, so what its head declares never canonicalizes the URL.
        #[tokio::test]
        async fn should_deliver_a_challenged_page_without_the_identity_its_head_declares() {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<html><head><title>Antiques</title></head><body><a href="/en/chair">Chair</a></body></html>"#
                        .to_string(),
                ),
                _ => SiteResponse::Html(
                    "200 OK",
                    r#"<html><head><title>Just a moment...</title><link rel="canonical" href="/chair"></head><body></body></html>"#
                        .to_string(),
                ),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let SpiderCrawl {
                mut pages,
                diagnostics,
                ..
            } = spider
                .crawl_with_body_limit(
                    CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                    Some("8388608"),
                )
                .await
                .unwrap();
            let mut identities = std::collections::HashMap::new();
            while let Some(page) = pages.recv().await {
                identities.insert(page.url.to_string(), page.identity);
            }
            site.finish().await;

            assert_eq!(diagnostics.await.unwrap().bot_challenge_pages, 1);
            assert_eq!(
                identities.get("http://example.com/en/chair"),
                Some(&PageIdentityEvidence::default())
            );
        }
    }

    /// A crawl of a shop on a shared edge requests no faster than the edge's platform allows one
    /// shop, whatever its own pace.
    #[tokio::test]
    async fn should_crawl_a_shop_on_a_shared_edge_at_its_platform_shop_delay() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/a">a</a>"#.to_string()),
            _ => SiteResponse::Html("200 OK", String::new()),
        }))
        .await;
        crate::network::politeness::observe_resolution(
            "shop-delay-on-edge.example",
            &[std::net::SocketAddr::from(([23, 227, 38, 65], 443))],
        );
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["shop-delay-on-edge.example"]),
        );

        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root("http://shop-delay-on-edge.example/", CrawlPace::default()),
                Some("8388608"),
            )
            .await
            .unwrap();
        while pages.recv().await.is_some() {}
        let diagnostics = diagnostics.await.unwrap();
        site.finish().await;

        assert_eq!(diagnostics.request_delay_ms, 1_500, "{diagnostics:?}");
    }

    #[tokio::test]
    async fn should_crawl_at_the_slowed_pace_after_rate_limited_crawls() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/a">a</a><a href="/b">b</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("200 OK", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let started = tokio::time::Instant::now();

        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root(
                    "http://example.com/",
                    CrawlPace::after_rate_limited_crawls(1),
                ),
                Some("8388608"),
            )
            .await
            .unwrap();
        let mut delivered = 0;
        while pages.recv().await.is_some() {
            delivered += 1;
        }
        let diagnostics = diagnostics.await.unwrap();
        let elapsed = started.elapsed();
        site.finish().await;

        assert_eq!(delivered, 3, "{diagnostics:?}");
        assert_eq!(diagnostics.request_delay_ms, 1_000);
        assert!(
            elapsed >= Duration::from_millis(900),
            "the links behind the root wait for the slowed delay: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn should_keep_pages_discovered_before_hard_timeout_and_report_truncation() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/product/1">1</a>
                   <a href="/product/2">2</a>
                   <a href="/slow">slow</a>"#
                    .to_string(),
            ),
            "/product/1" | "/product/2" => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            "/slow" => SiteResponse::Hang,
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let config = CrawlerConfig {
            request_timeout_secs: 5,
            max_crawl_duration: Duration::from_millis(1_500),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated
        );
        assert!(diagnostics.failure_kind.is_none(), "{diagnostics:?}");
        for expected in [
            "http://example.com/",
            "http://example.com/product/1",
            "http://example.com/product/2",
        ] {
            assert!(discovered.contains(expected), "missing {expected}");
        }
    }

    async fn run_seeded_crawl(
        spider: &SpiderImpl,
        seeds: CrawlSeeds,
    ) -> (HashSet<String>, CrawlDiagnostics, CrawlDiscovery) {
        let SpiderCrawl {
            mut pages,
            diagnostics,
            discovery,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest {
                    seeds,
                    ..CrawlRequest::from_root("http://example.com/", CrawlPace::default())
                },
                Some("8388608"),
            )
            .await
            .unwrap();
        let mut delivered = HashSet::new();
        while let Some(page) = pages.recv().await {
            delivered.insert(page.url.to_string());
        }
        (
            delivered,
            diagnostics.await.unwrap(),
            discovery.await.unwrap(),
        )
    }

    fn example(path: &str) -> Url {
        Url::parse(&format!("http://example.com{path}")).unwrap()
    }

    fn with_sitemaps(config: CrawlerConfig) -> CrawlerConfig {
        CrawlerConfig {
            sitemaps: SitemapLimits::default(),
            ..config
        }
    }

    /// The pages a sitemap crawl delivered, by their URL, with their origin.
    struct SitemapCrawl {
        pages: Vec<(String, PageOrigin)>,
        diagnostics: CrawlDiagnostics,
        discovery: CrawlDiscovery,
    }

    impl SitemapCrawl {
        fn delivered(&self, origin: PageOrigin) -> HashSet<&str> {
            self.pages
                .iter()
                .filter(|(_, found)| *found == origin)
                .map(|(url, _)| url.as_str())
                .collect()
        }
    }

    async fn run_sitemap_crawl(
        spider: &SpiderImpl,
        product_pattern: Option<&str>,
        seeds: CrawlSeeds,
    ) -> SitemapCrawl {
        let SpiderCrawl {
            mut pages,
            diagnostics,
            discovery,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest {
                    seeds,
                    product_pattern: product_pattern
                        .map(|pattern| ProductUrlPattern::parse(pattern).unwrap()),
                    ..CrawlRequest::from_root("http://example.com/", CrawlPace::default())
                },
                Some("8388608"),
            )
            .await
            .unwrap();
        let mut delivered = Vec::new();
        while let Some(page) = pages.recv().await {
            delivered.push((page.url.to_string(), page.origin));
        }
        SitemapCrawl {
            pages: delivered,
            diagnostics: diagnostics.await.unwrap(),
            discovery: discovery.await.unwrap(),
        }
    }

    /// A shop whose robots.txt names a sitemap index with a product and a page sitemap; its root
    /// links one product and a category.
    fn shop_with_sitemaps(target: &str, _: usize) -> SiteResponse {
        let xml = |body: &str| SiteResponse::Html("200 OK", body.to_string());
        match target {
            "/robots.txt" => xml(
                "User-agent: *\nDisallow: /private/\nSitemap: http://example.com/sitemap_index.xml\n",
            ),
            "/sitemap_index.xml" => xml("<sitemapindex>\
                   <sitemap><loc>http://example.com/sitemap-pages.xml</loc></sitemap>\
                   <sitemap><loc>http://www.example.com/sitemap-products.xml</loc></sitemap>\
                 </sitemapindex>"),
            "/sitemap-products.xml" => xml("<urlset>\
                   <url><loc>http://example.com/products/1</loc></url>\
                   <url><loc>http://www.example.com/products/2?utm_source=feed</loc></url>\
                   <url><loc>http://example.com/products/3</loc></url>\
                   <url><loc>http://example.com/private/products/4</loc></url>\
                   <url><loc>http://cdn.example.net/products/5</loc></url>\
                 </urlset>"),
            "/sitemap-pages.xml" => {
                xml("<urlset><url><loc>http://example.com/collections/chairs</loc></url></urlset>")
            }
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/products/1">1</a><a href="/collections/tables">t</a>"#.to_string(),
            ),
            "/collections/tables" | "/collections/chairs" => {
                SiteResponse::Html("200 OK", "<p>listing</p>".to_string())
            }
            path if path.starts_with("/products/") => {
                SiteResponse::Html("200 OK", "<p>product</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    #[tokio::test]
    async fn should_store_the_sitemap_products_the_pattern_takes_without_fetching_them() {
        let site = TestSite::spawn(Arc::new(shop_with_sitemaps)).await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com", "www.example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        let requests = site.finish().await;

        assert_eq!(
            crawl.delivered(PageOrigin::Sitemap),
            HashSet::from([
                "http://example.com/products/1",
                "http://example.com/products/2",
                "http://example.com/products/3",
            ])
        );
        assert!(
            requests
                .iter()
                .all(|(_, target, ..)| !target.starts_with("/products/")),
            "{requests:?}"
        );
        assert_eq!(
            crawl.delivered(PageOrigin::Fetched),
            HashSet::from([
                "http://example.com/",
                "http://example.com/collections/tables",
                "http://example.com/collections/chairs",
            ])
        );
        let sitemaps = &crawl.diagnostics.sitemaps;
        assert_eq!(sitemaps.source, Some(SitemapSource::RobotsTxt));
        assert_eq!((sitemaps.requests, sitemaps.files_read), (3, 3));
        assert_eq!(sitemaps.products_registered, 3);
        assert_eq!(sitemaps.seeds, 1);
        assert_eq!(sitemaps.urls_refused, 1, "the page robots.txt disallows");
        assert_eq!(sitemaps.urls_off_host, 1);
        assert_eq!(
            crawl.diagnostics.known_skipped, 1,
            "the product the root links"
        );
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Completed);
        assert!(crawl.discovery.frontier.is_empty(), "{:?}", crawl.discovery);
    }

    #[tokio::test]
    async fn should_seed_the_crawl_with_every_sitemap_url_without_a_product_pattern() {
        let site = TestSite::spawn(Arc::new(shop_with_sitemaps)).await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com", "www.example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, None, CrawlSeeds::default()).await;
        let requests = site.finish().await;

        assert!(crawl.delivered(PageOrigin::Sitemap).is_empty());
        let fetched = crawl.delivered(PageOrigin::Fetched);
        for page in [
            "http://example.com/products/1",
            "http://example.com/products/2",
            "http://example.com/products/3",
            "http://example.com/collections/chairs",
        ] {
            assert!(fetched.contains(page), "{page} in {fetched:?}");
        }
        assert!(
            requests
                .iter()
                .all(|(_, target, ..)| !target.starts_with("/private/")),
            "{requests:?}"
        );
        assert_eq!(crawl.diagnostics.sitemaps.products_registered, 0);
        assert_eq!(crawl.diagnostics.sitemaps.seeds, 4);
    }

    #[tokio::test]
    async fn should_not_register_a_sitemap_product_the_listing_source_already_stores() {
        let site = TestSite::spawn(Arc::new(shop_with_sitemaps)).await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com", "www.example.com"]),
        );
        let seeds = CrawlSeeds {
            known: vec![example("/products/3/")],
            ..CrawlSeeds::default()
        };

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), seeds).await;
        site.finish().await;

        assert_eq!(
            crawl.delivered(PageOrigin::Sitemap),
            HashSet::from([
                "http://example.com/products/1",
                "http://example.com/products/2"
            ])
        );
        assert_eq!(crawl.diagnostics.sitemaps.products_known, 1);
    }

    #[tokio::test]
    async fn should_crawl_a_shop_without_a_sitemap_as_before() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/products/1">1</a>"#.to_string()),
            "/products/1" => SiteResponse::Html("200 OK", "<p>product</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(
            crawl.delivered(PageOrigin::Fetched),
            HashSet::from(["http://example.com/", "http://example.com/products/1"])
        );
        let sitemaps = &crawl.diagnostics.sitemaps;
        assert_eq!(sitemaps.source, Some(SitemapSource::Probe));
        assert_eq!(sitemaps.requests, 3);
        assert_eq!(
            sitemaps.failure_labels(),
            [
                "http://example.com/sitemap.xml (status_404)",
                "http://example.com/sitemap_index.xml (status_404)",
                "http://example.com/wp-sitemap.xml (status_404)",
            ]
        );
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Completed);
    }

    /// A frameset shop links nothing from its root: its frames hold the navigation, whose links
    /// lead to the products, so the crawl reaches them through the frames.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn should_crawl_a_frameset_shop_through_its_frames() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            // A large page takes the relay a while to read, which a crawl that chose its frontier
            // before the relay recorded the root's frames would overtake.
            "/" => SiteResponse::Html(
                "200 OK",
                format!(
                    r#"<html><head><title>Shop</title></head><!-- {} --><frameset cols="200,*">
                       <frame src="navigation.htm"><frame src="/inhalt.htm"></frameset></html>"#,
                    "x".repeat(4 << 20)
                ),
            ),
            "/navigation.htm" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/products/1" target="main">1</a><a href="/products/2">2</a>"#
                    .to_string(),
            ),
            "/inhalt.htm" | "/products/1" | "/products/2" => {
                SiteResponse::Html("200 OK", "<p>page</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(
            crawl.delivered(PageOrigin::Fetched),
            HashSet::from([
                "http://example.com/",
                "http://example.com/navigation.htm",
                "http://example.com/inhalt.htm",
                "http://example.com/products/1",
                "http://example.com/products/2",
            ])
        );
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Completed);
        assert_eq!(crawl.diagnostics.failure_kind, None);
    }

    /// stamplove.co.kr: the root is only a meta refresh to the shop's start page, which links
    /// the products.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn should_crawl_a_shop_whose_root_refreshes_to_its_start_page() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<meta http-equiv="refresh" content="1;url=main/main.php">
                   <!--<html><body><a href="main1.html">1</a></body></html> -->"#
                    .to_string(),
            ),
            "/main/main.php" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/products/1">1</a><a href="/products/2">2</a>"#.to_string(),
            ),
            "/products/1" | "/products/2" => {
                SiteResponse::Html("200 OK", "<p>page</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(
            crawl.delivered(PageOrigin::Fetched),
            HashSet::from([
                "http://example.com/",
                "http://example.com/main/main.php",
                "http://example.com/products/1",
                "http://example.com/products/2",
            ])
        );
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Completed);
        assert_eq!(crawl.diagnostics.failure_kind, None);
    }

    /// A frontier page that redirects contributes only its target, which the relay records
    /// before it releases the page; the crawl that chose its next batch at the release would
    /// otherwise end with the target left behind. The race is narrow, so the crawl runs often.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn should_follow_the_redirect_of_a_frame_before_the_crawl_ends() {
        for _ in 0..20 {
            let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<html><head><title>Shop</title></head><frameset cols="200,*">
                       <frame src="/category"></frameset></html>"#
                        .to_string(),
                ),
                "/category" => SiteResponse::Redirect("/category/"),
                "/category/" => {
                    SiteResponse::Html("200 OK", r#"<a href="/products/1">1</a>"#.to_string())
                }
                "/products/1" => SiteResponse::Html("200 OK", "<p>page</p>".to_string()),
                _ => SiteResponse::Html("404 Not Found", String::new()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
            site.finish().await;

            assert_eq!(
                crawl.delivered(PageOrigin::Fetched),
                HashSet::from([
                    "http://example.com/",
                    "http://example.com/category/",
                    "http://example.com/products/1",
                ]),
                "{:?}",
                crawl.diagnostics
            );
        }
    }

    #[tokio::test]
    async fn should_stop_the_crawl_before_spider_starts_when_a_sitemap_is_rate_limited() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/sitemap.xml" => {
                SiteResponse::WithHeaders("429 Too Many Requests", "Retry-After: 120\r\n")
            }
            "/" => SiteResponse::Html("200 OK", r#"<a href="/products/1">1</a>"#.to_string()),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, None, CrawlSeeds::default()).await;
        let requests = site.finish().await;

        assert!(crawl.pages.is_empty(), "{:?}", crawl.pages);
        assert_eq!(
            requests
                .iter()
                .map(|(_, target, ..)| target.as_str())
                .collect::<Vec<_>>(),
            ["/robots.txt", "/", "/sitemap.xml"],
            "only robots.txt, the preflight and the sitemap"
        );
        assert!(matches!(
            crawl.diagnostics.completion,
            CrawlCompletion::RateLimited(signal) if signal.retry_after == Some(Duration::from_secs(120))
        ));
        assert_eq!(
            crawl.diagnostics.failure_kind,
            Some(CrawlFailureKind::RateLimited)
        );
        assert_eq!(
            crawl.diagnostics.stopped_early,
            Some(CrawlStopReason::RateLimited)
        );
    }

    #[tokio::test]
    async fn should_count_sitemap_requests_against_the_crawls_page_budget() {
        let site = TestSite::spawn(Arc::new(shop_with_sitemaps)).await;
        let spider = SpiderImpl::with_transport(
            CrawlerConfig {
                max_pages_per_crawl: 4,
                ..with_sitemaps(test_config())
            },
            site.transport(&["example.com", "www.example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, None, CrawlSeeds::default()).await;
        site.finish().await;

        // Three sitemap requests leave one page of the budget: the root.
        assert_eq!(
            crawl.delivered(PageOrigin::Fetched),
            HashSet::from(["http://example.com/"])
        );
        assert_eq!(
            crawl.diagnostics.completion,
            CrawlCompletion::PageBudgetReached
        );
        // Only the links the root found carry over; the sitemap's seeds are read again next time.
        assert_eq!(
            crawl.discovery.frontier.iter().collect::<HashSet<_>>(),
            HashSet::from([&example("/products/1"), &example("/collections/tables")]),
        );
    }

    /// The sitemap's seeds never keep a crawl from completing: the crawl that does not reach them
    /// leaves no frontier for them.
    #[tokio::test]
    async fn should_leave_no_frontier_for_the_sitemap_seeds_a_crawl_did_not_reach() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/sitemap.xml" => SiteResponse::Html(
                "200 OK",
                (1..=50)
                    .map(|n| format!("<url><loc>http://example.com/page/{n}</loc></url>"))
                    .fold("<urlset>".to_owned(), |body, entry| body + &entry)
                    + "</urlset>",
            ),
            "/" => SiteResponse::Html("200 OK", "<p>root</p>".to_string()),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            CrawlerConfig {
                max_pages_per_crawl: 10,
                ..with_sitemaps(test_config())
            },
            site.transport(&["example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(crawl.diagnostics.sitemaps.seeds, 50);
        assert!(crawl.delivered(PageOrigin::Fetched).len() < 50);
        assert!(crawl.discovery.frontier.is_empty(), "{:?}", crawl.discovery);
    }

    /// Sitemap seeds take only the time a crawl that completed its own discovery leaves: a crawl
    /// that runs out of time among them is still complete.
    #[tokio::test]
    async fn should_complete_a_crawl_whose_leftover_time_ran_out_among_sitemap_seeds() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/sitemap.xml" => SiteResponse::Html(
                "200 OK",
                (1..=200)
                    .map(|n| format!("<url><loc>http://example.com/page/{n}</loc></url>"))
                    .fold("<urlset>".to_owned(), |body, entry| body + &entry)
                    + "</urlset>",
            ),
            "/" => SiteResponse::Html("200 OK", r#"<a href="/about">about</a>"#.to_string()),
            path if path.starts_with("/page/") => SiteResponse::SlowHtml(
                Duration::from_millis(100),
                "200 OK",
                format!(r#"<a href="{path}/more">more</a>"#),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            CrawlerConfig {
                concurrency_limit: 2,
                max_pages_per_crawl: 1_000,
                max_crawl_duration: Duration::from_secs(3),
                ..with_sitemaps(test_config())
            },
            site.transport(&["example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        let fetched = crawl.delivered(PageOrigin::Fetched);
        assert!(fetched.contains("http://example.com/about"), "{fetched:?}");
        assert!(
            fetched.len() > 3 && fetched.len() < 200,
            "{}",
            fetched.len()
        );
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Completed);
        assert!(!crawl.diagnostics.ran_out_of_time);
        assert!(crawl.discovery.frontier.is_empty(), "{:?}", crawl.discovery);
    }

    /// A root Spider is refused with a rate limit lets no sitemap product in.
    #[tokio::test]
    async fn should_store_no_sitemap_product_when_spider_meets_a_rate_limited_root() {
        let site = TestSite::spawn(Arc::new(|target: &str, previous: usize| match target {
            // The preflight's request is answered; Spider's is refused.
            "/" if previous > 0 => {
                SiteResponse::WithHeaders("429 Too Many Requests", "Retry-After: 60\r\n")
            }
            other => shop_with_sitemaps(other, previous),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com", "www.example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(crawl.diagnostics.sitemaps.products_registered, 3);
        assert!(
            crawl.delivered(PageOrigin::Sitemap).is_empty(),
            "{:?}",
            crawl.pages
        );
        assert!(matches!(
            crawl.diagnostics.completion,
            CrawlCompletion::RateLimited(_)
        ));
    }

    /// The crawler's shutdown while a crawl reads the sitemaps ends the crawl before Spider
    /// fetches anything.
    #[tokio::test]
    async fn should_not_start_spider_when_the_shutdown_came_while_sitemaps_were_read() {
        let site = TestSite::spawn(Arc::new(shop_with_sitemaps)).await;
        let (_shutdown_tx, shutdown) = watch::channel(true);
        let spider = SpiderImpl::with_transport(
            with_sitemaps(test_config()),
            site.transport(&["example.com", "www.example.com"]),
        )
        .with_shutdown(shutdown);

        let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
        let requests = site.finish().await;

        assert_eq!(
            requests
                .iter()
                .filter(|(_, target, ..)| target == "/")
                .count(),
            1,
            "only the preflight: {requests:?}"
        );
        assert!(crawl.pages.is_empty(), "{:?}", crawl.pages);
        assert_eq!(crawl.diagnostics.completion, CrawlCompletion::Stopped);
    }

    /// Sitemap requests keep the crawl's delay between request starts, as its pages do, and the
    /// time they take comes off the crawl's budget.
    #[tokio::test]
    async fn should_pace_sitemap_requests_by_the_crawl_delay() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", "<p>root</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            CrawlerConfig {
                delay_millis: 200,
                ..with_sitemaps(test_config())
            },
            site.transport(&["example.com"]),
        );

        let crawl = run_sitemap_crawl(&spider, None, CrawlSeeds::default()).await;
        site.finish().await;

        let sitemaps = &crawl.diagnostics.sitemaps;
        assert_eq!(sitemaps.requests, 3);
        // One delay after the preflight before each of the three probes, and one before Spider.
        assert!(sitemaps.elapsed_ms >= 800, "{sitemaps:?}");
    }

    /// A root that refuses the crawl, or opts out of it with its robots directives, stores none
    /// of the products the sitemaps list.
    #[tokio::test]
    async fn should_store_no_sitemap_product_when_the_root_refuses_the_crawl() {
        for root in [
            SiteResponse::Html("403 Forbidden", "<p>no</p>".to_string()),
            SiteResponse::Html(
                "200 OK",
                r#"<html><head><meta name="robots" content="nofollow"></head><body></body></html>"#
                    .to_string(),
            ),
        ] {
            let site = TestSite::spawn(Arc::new(
                move |target: &str, previous: usize| match target {
                    "/" => root.clone(),
                    other => shop_with_sitemaps(other, previous),
                },
            ))
            .await;
            let spider = SpiderImpl::with_transport(
                with_sitemaps(test_config()),
                site.transport(&["example.com", "www.example.com"]),
            );

            let crawl = run_sitemap_crawl(&spider, Some("/products/"), CrawlSeeds::default()).await;
            site.finish().await;

            assert_eq!(crawl.diagnostics.sitemaps.products_registered, 3);
            assert!(
                crawl.delivered(PageOrigin::Sitemap).is_empty(),
                "{:?}",
                crawl.pages
            );
        }
    }

    /// The root links two products and a hanging page; `/deep/1` is only
    /// known from an earlier crawl's frontier and links `/deep/2`.
    fn carried_over_site(target: &str, _: usize) -> SiteResponse {
        match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/product/1">1</a><a href="/product/2">2</a>"#.to_string(),
            ),
            "/deep/1" => SiteResponse::Html("200 OK", r#"<a href="/deep/2">2</a>"#.to_string()),
            "/product/1" | "/product/2" | "/deep/2" => {
                SiteResponse::Html("200 OK", "<p>p</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    #[tokio::test]
    async fn should_continue_from_the_carried_over_frontier_after_link_discovery() {
        let site = TestSite::spawn(Arc::new(carried_over_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: vec![
                example("/deep/1"),
                example("/product/1"),
                Url::parse("http://other.example/deep/3").unwrap(),
                example("/cart"),
            ],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        for expected in [
            "http://example.com/",
            "http://example.com/product/1",
            "http://example.com/product/2",
            "http://example.com/deep/1",
            "http://example.com/deep/2",
        ] {
            assert!(delivered.contains(expected), "missing {expected}");
        }
        // Off-host and blacklisted seeds are never handed to Spider.
        assert_eq!(diagnostics.seeds, 2, "{diagnostics:?}");
        assert!(!requests.iter().any(|(_, target, ..)| target == "/cart"));
        // A page both seeded and linked is fetched once.
        assert_eq!(
            requests
                .iter()
                .filter(|(_, target, ..)| target == "/product/1")
                .count(),
            1
        );
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    #[test]
    fn should_trust_no_frontier_yield_of_a_crawl_that_lagged() {
        let counted = FrontierYieldCounts {
            pages: 400,
            product_pages: 1,
        };

        assert_eq!(trusted_frontier_yield(counted, 0), counted);
        assert_eq!(
            trusted_frontier_yield(counted, 3),
            FrontierYieldCounts::default()
        );
    }

    /// The root links both products, which its walk fetches; the frontier's deep pages link none,
    /// so the crawl's frontier yield counts those two pages and no product page.
    #[tokio::test]
    async fn should_count_the_product_pages_only_the_frontier_pages_met() {
        let site = TestSite::spawn(Arc::new(carried_over_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest {
                    seeds: CrawlSeeds {
                        frontier: vec![example("/deep/1")],
                        ..CrawlSeeds::default()
                    },
                    product_pattern: Some(ProductUrlPattern::parse(r"/product/").unwrap()),
                    ..CrawlRequest::from_root("http://example.com/", CrawlPace::default())
                },
                Some("8388608"),
            )
            .await
            .unwrap();
        while pages.recv().await.is_some() {}
        site.finish().await;
        let diagnostics = diagnostics.await.unwrap();

        assert_eq!(
            diagnostics.frontier_yield,
            FrontierYieldCounts {
                pages: 2,
                product_pages: 0,
            },
            "{diagnostics:?}"
        );
    }

    /// Spider counts a link visited once it takes it to fetch: the walk from the root that runs
    /// out of its time while it fetches a page leaves that page unfetched, and the crawl fetches
    /// it with its frontier rather than leave it, cut short, for the next crawl.
    #[tokio::test]
    async fn should_fetch_with_the_frontier_a_page_the_walk_ran_out_of_time_fetching() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/slow/">slow</a>"#.to_string()),
            "/slow/" => SiteResponse::SlowHtml(
                Duration::from_millis(1_500),
                "200 OK",
                "<p>slow</p>".to_string(),
            ),
            "/carried/" => SiteResponse::Html("200 OK", "<p>carried</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let config = CrawlerConfig {
            concurrency_limit: 1,
            max_crawl_duration: Duration::from_millis(4_000),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: vec![example("/carried/")],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        let slow_requests = requests
            .iter()
            .filter(|(_, target, ..)| target == "/slow/")
            .count();
        assert_eq!(slow_requests, 2, "the walk began it: {requests:?}");
        assert!(
            delivered.contains("http://example.com/carried/"),
            "{delivered:?}"
        );
        assert!(
            delivered.contains("http://example.com/slow/"),
            "{delivered:?}"
        );
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// A link the known pages answer is no fetch the walk dropped: the frontier does not take it
    /// again, which would cost the request delay a second time.
    #[tokio::test]
    async fn should_not_take_again_with_the_frontier_a_link_the_known_pages_answered() {
        let delay = Duration::from_millis(1_500);
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/collections/maps/products/oak-chair">oak</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let config = CrawlerConfig {
            delay_millis: u64::try_from(delay.as_millis()).unwrap(),
            concurrency_limit: 1,
            // The walk takes two delays, a second take of the known link a third.
            max_crawl_duration: delay * 29 / 10,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            known: vec![example("/products/oak-chair")],
            ..CrawlSeeds::default()
        };

        let (_, diagnostics, _) = run_seeded_crawl(&spider, seeds).await;
        site.finish().await;

        assert_eq!(diagnostics.known_fetches_saved, 1, "{diagnostics:?}");
        assert!(!diagnostics.ran_out_of_time, "{diagnostics:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
    }

    /// How a [`trap_site`] links its trap pages.
    #[derive(Clone, Copy)]
    enum TrapLinks {
        /// In the spelling the shop answers, with a trailing slash.
        Slashed,
        /// Without the trailing slash, which the shop redirects to the slashed spelling.
        RedirectedToSlash,
    }

    impl TrapLinks {
        const fn suffix(self) -> &'static str {
            match self {
                Self::Slashed => "/",
                Self::RedirectedToSlash => "",
            }
        }
    }

    /// A budget too short for a [`trap_site`]'s trap.
    const TRAP_BUDGET: Duration = Duration::from_millis(5_000);

    /// What a [`trap_site`]'s trap pages link besides the trap.
    #[derive(Clone, Copy)]
    enum TrapReveals {
        Nothing,
        /// Their pages beyond the second, which only the trap's own links lead to, link a listing
        /// page, `/map/c-3/page-1/`, with a product no crawl found yet.
        AListing,
    }

    /// A shop like gillmark.com: a listing page with an item opened on top, `/map/a-1/7/page-2/`,
    /// links the same item on the other pages, so the trap's URLs outnumber what a crawl can visit.
    fn trap_site(
        links: TrapLinks,
        reveals: TrapReveals,
    ) -> impl Fn(&str, usize) -> SiteResponse + Send + Sync + 'static {
        let suffix = links.suffix();
        move |target: &str, _previous: usize| {
            let trap_page = |path: &str| {
                let mut segments = path.trim_matches('/').split('/');
                let (Some(_), Some(category), Some(item), Some(page), None) = (
                    segments.next(),
                    segments.next(),
                    segments.next(),
                    segments.next(),
                    segments.next(),
                ) else {
                    return None;
                };
                let listing = match (reveals, page) {
                    (TrapReveals::Nothing, _) | (TrapReveals::AListing, "page-1" | "page-2") => "",
                    (TrapReveals::AListing, _) => r#"<a href="/map/c-3/page-1/">c</a>"#,
                };
                Some(
                    (1..=20)
                        .map(|page| {
                            format!(r#"<a href="/map/{category}/{item}/page-{page}{suffix}">p</a>"#)
                        })
                        .chain(std::iter::once(listing.to_owned()))
                        .collect::<String>(),
                )
            };
            match target {
                "/" => SiteResponse::Html("200 OK", "<p>home</p>".to_string()),
                "/map/b-2/page-1/" => SiteResponse::Html(
                    "200 OK",
                    format!(
                        r#"<a href="/product/p-1/">1</a><a href="/map/b-2/9/page-1{suffix}">open</a>"#
                    ),
                ),
                "/map/c-3/page-1/" => {
                    SiteResponse::Html("200 OK", r#"<a href="/product/p-2/">2</a>"#.to_string())
                }
                "/product/p-1/" | "/product/p-2/" => {
                    SiteResponse::Html("200 OK", "<p>product</p>".to_string())
                }
                path if !path.ends_with('/') && trap_page(path).is_some() => {
                    SiteResponse::Redirect(Box::leak(format!("{path}/").into_boxed_str()))
                }
                path => match trap_page(path) {
                    Some(body) => SiteResponse::SlowHtml(Duration::from_millis(30), "200 OK", body),
                    None => SiteResponse::Html("404 Not Found", String::new()),
                },
            }
        }
    }

    /// Continues a frontier of trap pages and one listing page on a [`trap_site`] that links its
    /// trap pages as `links` says and `reveals` what they reveal, within a `budget` too short for
    /// the trap, with the ListingSource's `shape_yields`.
    async fn continue_trap_frontier(
        links: TrapLinks,
        reveals: TrapReveals,
        budget: Duration,
        shape_yields: ShapeYields,
    ) -> (HashSet<String>, CrawlDiagnostics, CrawlDiscovery) {
        let site = TestSite::spawn(Arc::new(trap_site(links, reveals))).await;
        let config = CrawlerConfig {
            concurrency_limit: 1,
            max_pages_per_crawl: 50_000,
            max_crawl_duration: budget,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let suffix = links.suffix();
        let mut frontier: Vec<Url> = (1..=30)
            .map(|item| example(&format!("/map/a-1/{item}/page-2{suffix}")))
            .collect();
        frontier.push(example("/map/b-2/page-1/"));
        let SpiderCrawl {
            mut pages,
            diagnostics,
            discovery,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest {
                    seeds: CrawlSeeds {
                        frontier,
                        knows_stored_products: true,
                        shape_yields,
                        ..CrawlSeeds::default()
                    },
                    product_pattern: Some(ProductUrlPattern::parse(r"/product/").unwrap()),
                    ..CrawlRequest::from_root("http://example.com/", CrawlPace::default())
                },
                Some("8388608"),
            )
            .await
            .unwrap();
        let mut delivered = HashSet::new();
        while let Some(page) = pages.recv().await {
            delivered.insert(page.url.to_string());
        }
        site.finish().await;
        (
            delivered,
            diagnostics.await.unwrap(),
            discovery.await.unwrap(),
        )
    }

    /// The trap's shape is unproductive from earlier crawls: the crawl visits the listing page and
    /// its product first, spends the rest of its time in the trap and completes without carrying
    /// the trap over, judging the trap pages it visited unproductive again.
    #[tokio::test]
    async fn should_complete_a_crawl_that_ran_out_of_time_in_an_unproductive_shape() {
        let trap = "/map/{x}/{n}/{x}/".to_owned();
        let unproductive = ShapeYield {
            pages: 500,
            productive_pages: 0,
        };

        let (delivered, diagnostics, discovery) = continue_trap_frontier(
            TrapLinks::Slashed,
            TrapReveals::Nothing,
            TRAP_BUDGET,
            [(trap.clone(), unproductive)].into_iter().collect(),
        )
        .await;

        assert!(delivered.contains("http://example.com/map/b-2/page-1/"));
        assert!(delivered.contains("http://example.com/product/p-1/"));
        assert!(diagnostics.ran_out_of_time, "{diagnostics:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert_eq!(diagnostics.unproductive_shapes, 1);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
        assert!(discovery.set_aside > 0, "{discovery:?}");
        assert!(discovery.demoted_pages_judged >= 50, "{discovery:?}");
        let trap_yield = discovery
            .shape_yields
            .iter()
            .find(|(shape, _)| *shape == trap)
            .map(|(_, yields)| yields);
        assert!(
            trap_yield.is_some_and(|yields| yields.pages > 0 && yields.productive_pages == 0),
            "{discovery:?}"
        );
        assert!(
            discovery
                .shape_yields
                .iter()
                .any(|(shape, yields)| shape == "/map/{x}/{x}/"
                    && yields
                        == ShapeYield {
                            pages: 1,
                            productive_pages: 1
                        }),
            "{discovery:?}"
        );
    }

    /// A shop that links its trap pages without their trailing slash and redirects each to it:
    /// the crawl reaches the trap pages through the redirects of its unproductive URLs, so they
    /// count as pages it visited from them, and it completes as with the slashed links.
    #[tokio::test]
    async fn should_complete_a_crawl_that_ran_out_of_time_in_an_unproductive_shape_whose_links_redirect()
     {
        let unproductive = ShapeYield {
            pages: 500,
            productive_pages: 0,
        };

        let (_, diagnostics, discovery) = continue_trap_frontier(
            TrapLinks::RedirectedToSlash,
            TrapReveals::Nothing,
            TRAP_BUDGET,
            [("/map/{x}/{n}/{x}/".to_owned(), unproductive)]
                .into_iter()
                .collect(),
        )
        .await;

        assert!(diagnostics.ran_out_of_time, "{diagnostics:?}");
        assert!(diagnostics.redirects_followed > 0, "{diagnostics:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.demoted_pages_judged >= 50, "{discovery:?}");
        assert!(discovery.set_aside > 0, "{discovery:?}");
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// A trap page reveals a listing page the crawl has not visited: the crawl visits it and its
    /// product between two batches of the unproductive tier and still completes once it ran out of
    /// time in the tier. The budget lets the crawl finish one batch of the tier after the one of
    /// the carried trap pages, and not the whole tier their links make.
    #[tokio::test]
    async fn should_visit_a_listing_page_a_trap_page_reveals_and_complete_in_the_unproductive_shape()
     {
        let unproductive = ShapeYield {
            pages: 500,
            productive_pages: 0,
        };

        let (delivered, diagnostics, discovery) = continue_trap_frontier(
            TrapLinks::Slashed,
            TrapReveals::AListing,
            TRAP_BUDGET * 2,
            [("/map/{x}/{n}/{x}/".to_owned(), unproductive)]
                .into_iter()
                .collect(),
        )
        .await;

        assert!(delivered.contains("http://example.com/map/c-3/page-1/"));
        assert!(delivered.contains("http://example.com/product/p-2/"));
        assert!(diagnostics.ran_out_of_time, "{diagnostics:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// The same crawl without evidence against the trap visits its pages like any other and is
    /// cut short, carrying the trap over.
    #[tokio::test]
    async fn should_carry_over_a_trap_whose_shape_no_crawl_judged_yet() {
        let (_, diagnostics, discovery) = continue_trap_frontier(
            TrapLinks::Slashed,
            TrapReveals::Nothing,
            TRAP_BUDGET,
            ShapeYields::default(),
        )
        .await;

        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated
        );
        assert_eq!(discovery.unproductive, 0, "{discovery:?}");
        assert!(!discovery.frontier.is_empty(), "{discovery:?}");
    }

    #[tokio::test]
    async fn should_leave_what_a_cut_short_crawl_did_not_visit_as_its_frontier() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/slow">slow</a><a href="/product/1">1</a>"#.to_string(),
            ),
            "/slow" => SiteResponse::Hang,
            "/product/1" => {
                SiteResponse::Html("200 OK", r#"<a href="/product/2">2</a>"#.to_string())
            }
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let config = CrawlerConfig {
            request_timeout_secs: 5,
            concurrency_limit: 1,
            delay_millis: 300,
            max_crawl_duration: Duration::from_millis(1_200),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: (1..=20).map(|i| example(&format!("/seed/{i}"))).collect(),
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        site.finish().await;

        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated
        );
        assert!(diagnostics.ran_out_of_time, "{diagnostics:?}");
        assert!(!discovery.frontier.is_empty());
        for left in &discovery.frontier {
            assert!(
                !delivered.contains(left.as_str()),
                "{left} was visited but carried over"
            );
        }
        assert!(
            discovery
                .frontier
                .iter()
                .any(|url| url.path().starts_with("/seed/")),
            "unvisited seeds carry over: {discovery:?}"
        );
    }

    #[tokio::test]
    async fn should_carry_over_the_links_a_crawl_without_seeds_found_but_did_not_reach() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                (1..=30)
                    .map(|i| format!(r#"<a href="/item/{i}">{i}</a>"#))
                    .collect(),
            ),
            _ => {
                SiteResponse::SlowHtml(Duration::from_millis(200), "200 OK", "<p>p</p>".to_string())
            }
        }))
        .await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 100,
            max_crawl_duration: Duration::from_millis(1_500),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));

        let (delivered, diagnostics, discovery) =
            run_seeded_crawl(&spider, CrawlSeeds::default()).await;
        site.finish().await;

        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated
        );
        assert!(delivered.len() < 31, "{delivered:?}");
        assert_eq!(
            discovery.frontier.len(),
            31 - delivered.len(),
            "{discovery:?}"
        );
    }

    /// Spider fetches the crawl root's host alone and every link under the root's scheme, so a
    /// link to the `www` twin or under the other scheme can never be visited and must not keep
    /// a crawl that reached everything else from completing.
    #[tokio::test]
    async fn should_complete_a_crawl_whose_pages_link_the_www_twin_or_the_other_scheme() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/product/1">1</a>
                   <a href="http://www.example.com/product/2">twin</a>
                   <a href="https://example.com/product/3">other scheme</a>"#
                    .to_string(),
            ),
            "/product/1" | "/product/3" => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let (delivered, diagnostics, discovery) =
            run_seeded_crawl(&spider, CrawlSeeds::default()).await;
        let requests = site.finish().await;

        assert!(delivered.contains("http://example.com/product/3"));
        assert!(
            !requests.iter().any(|(host, ..)| host == "www.example.com"),
            "{requests:?}"
        );
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// Spider gives every crawl it runs the whole page budget again, while the budget bounds the
    /// whole crawl, link discovery and seed phase together.
    #[tokio::test]
    async fn should_bound_link_discovery_and_seed_phase_together_by_the_page_budget() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/slow">slow</a>"#.to_string()),
            "/slow" => SiteResponse::Hang,
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let config = CrawlerConfig {
            request_timeout_secs: 5,
            concurrency_limit: 2,
            max_pages_per_crawl: 4,
            max_crawl_duration: Duration::from_secs(2),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: (1..=10).map(|i| example(&format!("/seed/{i}"))).collect(),
            ..CrawlSeeds::default()
        };

        let (_, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        let seeds_fetched = requests
            .iter()
            .filter(|(_, target, ..)| target.starts_with("/seed/"))
            .count();
        let hanging_taken_again = requests
            .iter()
            .filter(|(_, target, ..)| target == "/slow")
            .count()
            .saturating_sub(1);
        // The root and the hanging page the walk dropped took two pages of the budget; the seed
        // phase, which may take the hanging page again with the seeds, the other two.
        assert_eq!(seeds_fetched + hanging_taken_again, 2, "{requests:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::PageBudgetReached);
        // The seeds it did not fetch, and the hanging page, which never answers.
        assert_eq!(
            discovery.frontier.len(),
            10 - seeds_fetched + 1,
            "{discovery:?}"
        );
    }

    /// A crawl seeded with `frontier` paths of a shop whose pages link nowhere, handing Spider at
    /// most two seeds per batch.
    async fn crawl_frontier_in_batches_of_two(
        frontier: &[String],
        max_pages_per_crawl: u32,
    ) -> (HashSet<String>, CrawlDiagnostics, CrawlDiscovery) {
        let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
            SiteResponse::Html("200 OK", "<p>p</p>".to_string())
        }))
        .await;
        let config = CrawlerConfig {
            max_pages_per_crawl,
            max_seed_urls: 2,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: frontier.iter().map(|path| example(path)).collect(),
            ..CrawlSeeds::default()
        };
        let crawl = run_seeded_crawl(&spider, seeds).await;
        site.finish().await;
        crawl
    }

    fn seed_paths(count: usize) -> Vec<String> {
        (1..=count).map(|i| format!("/seed/{i}")).collect()
    }

    /// A frontier larger than one batch of seeds is not cut at the seed limit: a crawl whose
    /// pages run out seeds the longest-waiting URLs and carries the rest over for a later crawl.
    #[tokio::test]
    async fn should_carry_the_frontier_beyond_the_seed_limit_over_when_the_pages_run_out() {
        let frontier = seed_paths(5);

        let (delivered, diagnostics, discovery) =
            crawl_frontier_in_batches_of_two(&frontier, 3).await;

        assert_eq!(diagnostics.seeds, 2);
        assert_eq!(diagnostics.frontier_deferred, 3);
        assert_eq!(diagnostics.completion, CrawlCompletion::PageBudgetReached);
        assert!(
            delivered.contains("http://example.com/seed/1"),
            "{delivered:?}"
        );
        assert_eq!(
            discovery.frontier,
            ["/seed/3", "/seed/4", "/seed/5"].map(example),
            "the URLs beyond the seed limit are carried over, in their order"
        );
        assert_eq!(discovery.dropped, 0);
    }

    /// A crawl that visited its seeds with budget left goes on with the frontier beyond them, one
    /// batch at a time, so it does not end early with URLs it never tried.
    #[tokio::test]
    async fn should_visit_the_frontier_beyond_the_seed_limit_while_the_crawl_has_budget() {
        let frontier = seed_paths(5);

        let (delivered, diagnostics, discovery) =
            crawl_frontier_in_batches_of_two(&frontier, 100).await;

        for path in &frontier {
            assert!(
                delivered.contains(example(path).as_str()),
                "{path} not visited: {delivered:?}"
            );
        }
        assert_eq!(diagnostics.seeds, 2);
        assert_eq!(diagnostics.frontier_deferred, 3);
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// antiker-beschlag.de: each category links its page sizes and views, which combine on the
    /// next page. The frontier phase follows no link itself, so the pages a batch of pages finds,
    /// `/deep` here, are fetched before any query variant, and a variant of one parameter before
    /// one that combines two.
    #[tokio::test]
    async fn should_visit_every_page_of_the_frontier_before_its_query_variants() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/category" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/deep">d</a><a href="/category?af=20&ed=2">v</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 100,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: [
                "/category?af=10&ed=1",
                "/category?af=10",
                "/category",
                "/other",
            ]
            .map(example)
            .to_vec(),
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        let position = |target: &str| {
            requests
                .iter()
                .position(|(_, requested, ..)| requested == target)
                .unwrap_or_else(|| panic!("{target} not requested: {requests:?}"))
        };
        let last_page = ["/category", "/other", "/deep"]
            .map(position)
            .into_iter()
            .max();
        assert!(
            last_page < Some(position("/category?af=10")),
            "{requests:?}"
        );
        assert!(
            position("/category?af=10") < position("/category?af=10&ed=1"),
            "{requests:?}"
        );
        assert!(
            position("/category?af=10") < position("/category?af=20&ed=2"),
            "{requests:?}"
        );
        assert_eq!(diagnostics.seeds, 2, "the first batch holds the pages");
        assert_eq!(diagnostics.frontier_deferred, 2);
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(delivered.contains("http://example.com/deep"));
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// Spider counts the link as written visited, while the page arrives under the spelling the
    /// crawler stores, so the seed phase must not take the delivered page for an unvisited link.
    #[tokio::test]
    async fn should_fetch_a_page_linked_with_tracking_parameters_once() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/product/1?utm_source=newsletter">1</a>"#.to_string(),
            ),
            "/product/1" | "/deep/1" => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: vec![example("/deep/1")],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(delivered.contains("http://example.com/deep/1"));
        assert_eq!(
            requests
                .iter()
                .filter(|(_, target, ..)| target.starts_with("/product/1"))
                .count(),
            1,
            "{requests:?}"
        );
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    #[tokio::test]
    async fn should_keep_a_page_answered_with_a_rate_limit_in_the_frontier() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/limited">l</a>"#.to_string()),
            "/limited" => SiteResponse::WithHeaders("429 Too Many Requests", "Retry-After: 60\r\n"),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics, discovery) = run_seeded_crawl(&spider, CrawlSeeds::default()).await;
        site.finish().await;

        assert!(
            matches!(diagnostics.completion, CrawlCompletion::RateLimited(_)),
            "{diagnostics:?}"
        );
        assert_eq!(discovery.frontier, [example("/limited")]);
    }

    #[tokio::test]
    async fn should_skip_known_urls_in_either_spelling_on_an_incremental_crawl() {
        let site = TestSite::spawn(Arc::new(carried_over_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            known: vec![example("/product/1/")],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(delivered.contains("http://example.com/product/2"));
        assert!(
            !requests
                .iter()
                .any(|(_, target, ..)| target == "/product/1")
        );
        assert_eq!(diagnostics.known_skipped, 1);
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// marrisantiqueglass.com: every page's `<base>` names the shop's root, and a nested listing
    /// page links its products relatively from there.
    fn root_based_site(target: &str, _: usize) -> SiteResponse {
        let page = |links: &str| {
            format!(
                r#"<html><head><base href="http://example.com/"></head><body>{links}</body></html>"#
            )
        };
        match target {
            "/" => SiteResponse::Html("200 OK", page(r#"<a href="en-GB/latest/page_2">2</a>"#)),
            "/en-GB/latest/page_2" => SiteResponse::Html(
                "200 OK",
                page(
                    r#"<a href="en-GB/glass/vase/prod_1">Vase</a>
                       <a href="en-GB/glass/bowl/prod_2">Bowl</a>"#,
                ),
            ),
            "/en-GB/glass/vase/prod_1" | "/en-GB/glass/bowl/prod_2" => {
                SiteResponse::Html("200 OK", page(""))
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    #[tokio::test]
    async fn should_count_known_products_linked_relative_to_the_page_base_as_skipped() {
        let site = TestSite::spawn(Arc::new(root_based_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            known: vec![example("/en-GB/glass/vase/prod_1")],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(
            delivered.contains("http://example.com/en-GB/glass/bowl/prod_2"),
            "{delivered:?}"
        );
        assert!(
            requests
                .iter()
                .all(|(_, target, ..)| !target.starts_with("/en-GB/latest/en-GB/")),
            "{requests:?}"
        );
        assert_eq!(diagnostics.known_skipped, 1, "{diagnostics:?}");
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// A URL retired as a duplicate is skipped like a known product URL but is no product page
    /// of its own, so it never counts as one the crawl found linked.
    #[tokio::test]
    async fn should_skip_retired_duplicates_without_counting_them_as_known_products() {
        let site = TestSite::spawn(Arc::new(carried_over_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            known: vec![example("/product/2")],
            retired: vec![example("/product/1/")],
            ..CrawlSeeds::default()
        };

        let (_, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(
            !requests
                .iter()
                .any(|(_, target, ..)| target.starts_with("/product/")),
            "{requests:?}"
        );
        assert_eq!(diagnostics.known_skipped, 1);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// A Shopify storefront whose root links two stored products, one under two collections and
    /// one with a session parameter, and a product the ListingSource does not store yet.
    fn shopify_incremental_site(target: &str, _: usize) -> SiteResponse {
        match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<!doctype html><html><head>
                   <script>Shopify.shop = "shop.myshopify.com";</script>
                   </head><body>
                   <a href="/collections/chairs/products/oak-chair?variant=1">Oak</a>
                   <a href="/collections/sale/products/oak-chair">Oak on sale</a>
                   <a href="/products/pine-chair?sessionid=abc">Pine</a>
                   <a href="/products/elm-chair">Elm</a>
                   </body></html>"#
                    .to_string(),
            ),
            "/collections/chairs/products/oak-chair"
            | "/collections/sale/products/oak-chair"
            | "/products/pine-chair"
            | "/products/elm-chair" => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    fn is_stored_chair(target: &str) -> bool {
        target.contains("oak-chair") || target.contains("pine-chair")
    }

    #[tokio::test]
    async fn should_not_fetch_known_products_linked_with_session_parameters_or_under_a_collection()
    {
        let full_crawl_site = TestSite::spawn(Arc::new(shopify_incremental_site)).await;
        let spider =
            SpiderImpl::with_transport(test_config(), full_crawl_site.transport(&["example.com"]));
        let (_, full_crawl, _) = run_seeded_crawl(&spider, CrawlSeeds::default()).await;
        let full_crawl_requests = full_crawl_site.finish().await;
        let stored_chair_requests = full_crawl_requests
            .iter()
            .filter(|(_, target, ..)| is_stored_chair(target))
            .count();
        assert_eq!(stored_chair_requests, 3, "{full_crawl_requests:?}");
        assert_eq!(full_crawl.known_fetches_saved, 0);

        let site = TestSite::spawn(Arc::new(shopify_incremental_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            known: vec![
                example("/products/oak-chair"),
                example("/products/pine-chair"),
            ],
            ..CrawlSeeds::default()
        };
        let (delivered, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(
            !requests
                .iter()
                .any(|(_, target, ..)| is_stored_chair(target)),
            "{requests:?}"
        );
        assert_eq!(
            delivered,
            HashSet::from([
                "http://example.com/".to_string(),
                "http://example.com/products/elm-chair".to_string(),
            ])
        );
        // Spider drops the session parameter through the link decoder before its visited check,
        // so only the two collection links need answering.
        assert_eq!(diagnostics.known_fetches_saved, 2, "{diagnostics:?}");
        assert_eq!(diagnostics.known_skipped, 2, "{diagnostics:?}");
        assert_eq!(diagnostics.pages_received, 2, "{diagnostics:?}");
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
        assert!(discovery.frontier.is_empty(), "{discovery:?}");
    }

    /// swedishantiques.biz: the bare host serves a root page that links `twin_links` pages on
    /// `www.`, where the shop's pages live and link each other relatively.
    fn www_linked_site(twin_links: usize) -> HostSiteHandler {
        Arc::new(move |host, target, _| match (host, target) {
            ("example.com", "/") => SiteResponse::Html(
                "200 OK",
                (1..=twin_links)
                    .map(|i| format!(r#"<a href="https://www.example.com/category/{i}">c</a>"#))
                    .chain(std::iter::once(r#"<a href="/about">About</a>"#.to_string()))
                    .collect(),
            ),
            ("www.example.com", "/") => SiteResponse::Html(
                "200 OK",
                r#"<a href="/category/1">Chairs</a><a href="/product/1">Oak</a>"#.to_string(),
            ),
            ("www.example.com", "/category/1" | "/product/1") | ("example.com", "/about") => {
                SiteResponse::Html("200 OK", "<p>p</p>".to_string())
            }
            _ => SiteResponse::Html("404 Not Found", String::new()),
        })
    }

    #[tokio::test]
    async fn should_move_a_bare_root_whose_page_links_mostly_www_to_the_www_host() {
        let site = TestSite::spawn_for_hosts(www_linked_site(root_host::MIN_TWIN_LINKS)).await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requests = site.finish().await;

        assert_eq!(
            discovered,
            HashSet::from([
                "http://www.example.com/".to_string(),
                "http://www.example.com/category/1".to_string(),
                "http://www.example.com/product/1".to_string(),
            ])
        );
        assert_eq!(diagnostics.root_reroot, Some(www_move()));
        // The bare host is asked for robots.txt before its root page, which the preflight asks
        // for once; the crawl's robots.txt is read again from the host the crawl moved to.
        assert_eq!(
            requests
                .iter()
                .filter(|(host, ..)| host == "example.com")
                .map(|(_, target, ..)| target.as_str())
                .collect::<Vec<_>>(),
            ["/robots.txt", "/"]
        );
        assert!(
            requests
                .iter()
                .any(|(host, target, ..)| host == "www.example.com" && target == "/robots.txt")
        );
    }

    #[tokio::test]
    async fn should_keep_a_root_whose_page_links_the_twin_below_the_threshold() {
        let site = TestSite::spawn_for_hosts(www_linked_site(root_host::MIN_TWIN_LINKS - 1)).await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requests = site.finish().await;

        assert_eq!(
            discovered,
            HashSet::from([
                "http://example.com/".to_string(),
                "http://example.com/about".to_string(),
            ])
        );
        assert_eq!(diagnostics.root_reroot, None);
        assert!(
            requests.iter().all(|(host, ..)| host == "example.com"),
            "{requests:?}"
        );
    }

    /// A root that redirects to `www.` whose page links the bare host throughout is not moved
    /// back there: the redirect named the host the shop serves.
    #[tokio::test]
    async fn should_not_move_the_root_back_to_the_host_it_redirected_from() {
        let site = TestSite::spawn_for_hosts(Arc::new(|host, target, _| match (host, target) {
            ("example.com", "/") => SiteResponse::Redirect("http://www.example.com/"),
            ("www.example.com", "/") => SiteResponse::Html(
                "200 OK",
                (1..=2 * root_host::MIN_TWIN_LINKS)
                    .map(|i| format!(r#"<a href="http://example.com/category/{i}">c</a>"#))
                    .collect(),
            ),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert_eq!(
            discovered,
            HashSet::from(["http://www.example.com/".to_string()])
        );
        assert_eq!(diagnostics.root_reroot, None);
    }

    /// A bare root whose page links `www.` throughout, where `www.` redirects back to the bare
    /// host, as shops with stale absolute links do: the crawl stays on the bare host, and its
    /// diagnostics record no move.
    #[tokio::test]
    async fn should_record_no_move_when_the_twin_redirects_back() {
        let www_links = www_linked_site(2 * root_host::MIN_TWIN_LINKS);
        let site = TestSite::spawn_for_hosts(Arc::new(move |host, target, previous| {
            match (host, target) {
                ("www.example.com", "/") => SiteResponse::Redirect("http://example.com/"),
                _ => www_links(host, target, previous),
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert_eq!(
            discovered,
            HashSet::from([
                "http://example.com/".to_string(),
                "http://example.com/about".to_string(),
            ])
        );
        assert_eq!(diagnostics.root_reroot, None);
    }

    /// The move [`www_linked_site`] asks for, as the crawl records it.
    fn www_move() -> RootReroot {
        RootReroot {
            from: Url::parse("http://example.com/").unwrap(),
            to: Url::parse("http://www.example.com/").unwrap(),
            twin_links: root_host::MIN_TWIN_LINKS,
            root_links: 1,
        }
    }

    /// The preflight failure of a crawl whose bare root moves to `www.`, where `www.` answers
    /// `target` with `twin(target)` when it names an answer.
    async fn failure_after_the_move(
        config: CrawlerConfig,
        twin: fn(&str) -> Option<SiteResponse>,
    ) -> SpiderDiscoveryError {
        let www_links = www_linked_site(root_host::MIN_TWIN_LINKS);
        let site = TestSite::spawn_for_hosts(Arc::new(move |host, target, previous| {
            match (host, twin(target)) {
                ("www.example.com", Some(answer)) => answer,
                _ => www_links(host, target, previous),
            }
        }))
        .await;
        let spider =
            SpiderImpl::with_transport(config, site.transport(&["example.com", "www.example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();
        site.finish().await;
        error
    }

    /// The failure log of a preflight that moved the root to `www.` and failed there names the
    /// move, so the twin's failure is not taken for the configured host's.
    #[tokio::test]
    async fn should_record_the_move_when_the_preflight_then_fails_on_the_twin() {
        let dropped = failure_after_the_move(test_config(), |target| match target {
            "/" => Some(SiteResponse::Drop),
            _ => None,
        })
        .await;
        let redirected_away = failure_after_the_move(test_config(), |target| match target {
            "/" => Some(SiteResponse::Redirect("http://parked.example/")),
            _ => None,
        })
        .await;
        let robots_blocked = failure_after_the_move(test_config(), |target| match target {
            "/robots.txt" => Some(SiteResponse::Html(
                "200 OK",
                "User-agent: *\nDisallow: /\n".to_string(),
            )),
            _ => None,
        })
        .await;
        let out_of_time = failure_after_the_move(
            CrawlerConfig {
                preflight_deadline: Duration::from_millis(500),
                ..test_config()
            },
            |target| match target {
                "/" => Some(SiteResponse::Hang),
                _ => None,
            },
        )
        .await;

        assert_eq!(
            redirected_away.redirect_target(),
            Some("http://parked.example/")
        );
        assert!(
            matches!(
                out_of_time,
                SpiderDiscoveryError::Preflight {
                    reason: "crawl-root preflight exceeded its time budget",
                    ..
                }
            ),
            "{out_of_time:?}"
        );
        for (error, expected_kind) in [
            (dropped, CrawlFailureKind::AccessDenied),
            (redirected_away, CrawlFailureKind::RedirectProblem),
            (robots_blocked, CrawlFailureKind::RobotsBlocked),
            (out_of_time, CrawlFailureKind::ConnectError),
        ] {
            assert!(
                matches!(error, SpiderDiscoveryError::Preflight { kind, .. } if kind == expected_kind),
                "{error:?}"
            );
            assert_eq!(error.root_reroot(), Some(&www_move()), "{error:?}");
        }
    }

    /// A twin that redirects back undoes the move, so a failure of the bare host after it is
    /// the bare host's own.
    #[tokio::test]
    async fn should_record_no_move_when_the_preflight_fails_after_the_twin_redirected_back() {
        let www_links = www_linked_site(root_host::MIN_TWIN_LINKS);
        let site = TestSite::spawn_for_hosts(Arc::new(move |host, target, previous| {
            match (host, target) {
                ("www.example.com", "/") => SiteResponse::Redirect("http://example.com/"),
                ("example.com", "/") if previous > 0 => SiteResponse::Drop,
                _ => www_links(host, target, previous),
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "www.example.com"]),
        );

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();
        site.finish().await;

        assert!(
            matches!(
                error,
                SpiderDiscoveryError::Preflight {
                    kind: CrawlFailureKind::AccessDenied,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.root_reroot(), None);
    }

    #[test]
    fn crawl_budget_should_extend_a_continuation_by_one_budget_per_truncation_up_to_three() {
        let configured = Duration::from_secs(600);
        let budget = |truncations| {
            crawl_budget(
                configured,
                CrawlBudgetScale::after_truncated_crawls(truncations),
                None,
            )
        };

        assert_eq!(budget(0), configured);
        assert_eq!(budget(1), configured * 2);
        assert_eq!(budget(2), configured * 3);
        assert_eq!(budget(u32::MAX), configured * 3);
        assert!(!CrawlBudgetScale::after_truncated_crawls(0).is_extended());
        assert!(CrawlBudgetScale::after_truncated_crawls(1).is_extended());
        // A `Crawl-delay` raise still applies on top of an extension.
        assert_eq!(
            crawl_budget(
                configured,
                CrawlBudgetScale::after_truncated_crawls(1),
                Some(Duration::from_secs(60)),
            ),
            Duration::from_secs(60 * u64::from(MIN_PAGES_WITHIN_CRAWL_DELAY))
        );
    }

    #[test]
    fn crawl_budget_should_leave_a_crawl_delay_limited_shop_room_for_the_inference_sample() {
        let configured = Duration::from_secs(600);

        assert_eq!(
            crawl_budget(configured, CrawlBudgetScale::STANDARD, None),
            configured
        );
        assert_eq!(
            crawl_budget(
                configured,
                CrawlBudgetScale::STANDARD,
                Some(Duration::from_secs(1))
            ),
            configured
        );
        // antieksite.nl: `Crawl-delay: 30` left 20 pages in 600 s.
        assert_eq!(
            crawl_budget(
                configured,
                CrawlBudgetScale::STANDARD,
                Some(Duration::from_secs(30))
            ),
            Duration::from_secs(30 * u64::from(MIN_PAGES_WITHIN_CRAWL_DELAY))
        );
        assert_eq!(
            crawl_budget(
                configured,
                CrawlBudgetScale::STANDARD,
                Some(Duration::from_secs(600))
            ),
            MAX_DELAY_LIMITED_CRAWL_DURATION
        );
    }

    /// An endless chain of slow pages: only a stop ends the crawl before
    /// its wall-clock budget.
    fn endless_chain_site(target: &str, _: usize) -> SiteResponse {
        match target.strip_prefix("/chain/") {
            Some(hop) => {
                let hop: usize = hop.parse().unwrap_or(0);
                SiteResponse::SlowHtml(
                    Duration::from_millis(20),
                    "200 OK",
                    format!(r#"<a href="/chain/{}">next</a>"#, hop + 1),
                )
            }
            None if target == "/" => {
                SiteResponse::Html("200 OK", r#"<a href="/chain/1">chain</a>"#.to_string())
            }
            None => SiteResponse::Html("404 Not Found", String::new()),
        }
    }

    /// The root links a page the shop rate limits and the head of a slow,
    /// endless chain of pages, so a crawl that keeps going is visible.
    fn rate_limited_site(limited: SiteResponse) -> SiteHandler {
        Arc::new(move |target: &str, previous: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/limited">limited</a><a href="/chain/1">chain</a>"#.to_string(),
            ),
            "/limited" => limited.clone(),
            _ => endless_chain_site(target, previous),
        })
    }

    /// A shop that asked for less traffic during link discovery gets no seed phase: the seeds
    /// carry over to the crawl its rate-limit hold allows.
    #[tokio::test]
    async fn should_fetch_no_seed_after_a_rate_limit_answer() {
        let site = TestSite::spawn(rate_limited_site(SiteResponse::WithHeaders(
            "429 Too Many Requests",
            "Retry-After: 60\r\n",
        )))
        .await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 1_000,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: (1..=5).map(|i| example(&format!("/seed/{i}"))).collect(),
            ..CrawlSeeds::default()
        };

        let (_, diagnostics, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requests = site.finish().await;

        assert!(
            matches!(diagnostics.completion, CrawlCompletion::RateLimited(_)),
            "{diagnostics:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|(_, target, ..)| target.starts_with("/seed/")),
            "{requests:?}"
        );
        for kept in ["/limited", "/seed/1", "/seed/5"] {
            assert!(
                discovery.frontier.contains(&example(kept)),
                "{kept} carries over: {discovery:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_stop_the_crawl_on_a_rate_limit_answer_and_record_retry_after() {
        for (answer, retry_count, expected) in [
            (
                SiteResponse::WithHeaders("429 Too Many Requests", "Retry-After: 1800\r\n"),
                2,
                RateLimitSignal {
                    status: 429,
                    retry_after: Some(Duration::from_secs(1800)),
                },
            ),
            (
                SiteResponse::WithHeaders("503 Service Unavailable", "Retry-After: 120\r\n"),
                0,
                RateLimitSignal {
                    status: 503,
                    retry_after: Some(Duration::from_secs(120)),
                },
            ),
        ] {
            let site = TestSite::spawn(rate_limited_site(answer)).await;
            let config = CrawlerConfig {
                retry_count,
                max_pages_per_crawl: 1_000,
                ..test_config()
            };
            let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));

            let (discovered, diagnostics) =
                run_crawl(&spider, "http://example.com/").await.unwrap();

            assert_eq!(diagnostics.rate_limit, Some(expected), "{diagnostics:?}");
            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::RateLimited),
                "{diagnostics:?}"
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some(RATE_LIMIT_ANSWER_STOPPED_CRAWL)
            );
            assert_eq!(
                diagnostics.completion,
                CrawlCompletion::RateLimited(expected),
                "{diagnostics:?}"
            );
            assert_eq!(
                diagnostics.stopped_early,
                Some(CrawlStopReason::RateLimited),
                "{diagnostics:?}"
            );
            let counted = match expected.status {
                429 => diagnostics.status_counts.rate_limited,
                _ => diagnostics.status_counts.server_error,
            };
            assert_eq!(counted, 1, "{diagnostics:?}");
            assert!(
                discovered.contains("http://example.com/"),
                "pages delivered before the answer are kept: {discovered:?}"
            );
            // A 429 is not retried per page; the 503 case runs without retries.
            assert_eq!(
                site.requests_for("/limited").await,
                1,
                "{}",
                expected.status
            );
            // Stopped: the chain, which the hard timeout alone would walk for
            // seconds, ends within a few hops of the answer.
            assert_eq!(
                site.requests_for("/chain/50").await,
                0,
                "crawl went on after the {} answer",
                expected.status
            );
            site.finish().await;
        }
    }

    #[tokio::test]
    async fn should_stop_the_crawl_and_keep_its_frontier_when_the_crawler_shuts_down() {
        let site = TestSite::spawn(Arc::new(endless_chain_site)).await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 1_000,
            max_crawl_duration: Duration::from_secs(60),
            ..test_config()
        };
        let (shutdown, shutdown_requested) = watch::channel(false);
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]))
            .with_shutdown(shutdown_requested);
        let SpiderCrawl {
            mut pages,
            diagnostics,
            discovery,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                Some("8388608"),
            )
            .await
            .unwrap();
        for _ in 0..3 {
            pages.recv().await.expect("the chain delivers pages");
        }

        shutdown.send_replace(true);
        // The run keeps taking the pages already delivered, as it does while it stops.
        let drain = tokio::spawn(async move { while pages.recv().await.is_some() {} });
        let diagnostics = tokio::time::timeout(Duration::from_secs(5), diagnostics)
            .await
            .expect("the crawl stops promptly, not at its wall-clock budget")
            .unwrap();
        drain.await.unwrap();
        let discovery = discovery.await.unwrap();
        site.finish().await;

        assert_eq!(
            diagnostics.stopped_early,
            Some(CrawlStopReason::Shutdown),
            "{diagnostics:?}"
        );
        assert_eq!(diagnostics.completion, CrawlCompletion::Stopped);
        assert!(
            !discovery.frontier.is_empty(),
            "the chain's next page is the frontier the next crawl resumes from"
        );
    }

    #[tokio::test]
    async fn should_stop_the_crawl_before_reporting_when_the_run_ends_early() {
        let site = TestSite::spawn(Arc::new(endless_chain_site)).await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 1_000,
            max_crawl_duration: Duration::from_secs(60),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                Some("8388608"),
            )
            .await
            .unwrap();
        for _ in 0..3 {
            pages.recv().await.expect("the chain delivers pages");
        }

        // The run returns early, as on a failed classification: it drops the
        // page channel and waits for the diagnostics before giving up its
        // spider ListingSource lock.
        drop(pages);
        let diagnostics = tokio::time::timeout(Duration::from_secs(5), diagnostics)
            .await
            .expect("the crawl stops promptly, not at its wall-clock budget")
            .unwrap();
        // Requests written before the stop may still be on their way to the
        // site's request log.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let served = site.requests.lock().await.len();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let log = site.finish().await;

        assert_eq!(
            log.len(),
            served,
            "requests after the run returned: {log:?}"
        );
        assert_eq!(
            diagnostics.stopped_early,
            Some(CrawlStopReason::RunEnded),
            "{diagnostics:?}"
        );
        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated,
            "{diagnostics:?}"
        );
    }

    #[tokio::test]
    async fn should_count_delivered_pages_by_status_class() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/missing">missing</a><a href="/product/1">product</a>"#.to_string(),
            ),
            "/product/1" => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            _ => SiteResponse::Html("404 Not Found", String::new()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert_eq!(
            diagnostics.status_counts,
            StatusCounts {
                success: 2,
                client_error: 1,
                ..StatusCounts::default()
            },
            "{diagnostics:?}"
        );
        assert_eq!(diagnostics.pages_received, 3);
        assert_eq!(diagnostics.rate_limit, None);
        assert_eq!(diagnostics.failure_kind, None);
        assert_eq!(diagnostics.completion, CrawlCompletion::Completed);
    }

    #[test]
    fn should_keep_the_library_root_signal_over_the_rate_limit_failure() {
        let mut diagnostics = page_diagnostics("https://example.com/", 429);
        diagnostics.apply_signal(DiagnosticSignal::new(
            CrawlFailureKind::CloudflareChallenge,
            "library_cloudflare_antibot",
        ));
        let signal = RateLimitSignal {
            status: 429,
            retry_after: None,
        };

        apply_rate_limit_signal(&mut diagnostics, signal);

        assert_eq!(diagnostics.rate_limit, Some(signal));
        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::CloudflareChallenge)
        );

        let mut diagnostics = page_diagnostics("https://example.com/", 429);
        apply_rate_limit_signal(&mut diagnostics, signal);
        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::RateLimited)
        );
        assert_eq!(
            diagnostics.diagnostic_reason.as_deref(),
            Some(RATE_LIMIT_ANSWER_STOPPED_CRAWL)
        );
    }

    #[tokio::test]
    async fn should_report_page_budget_when_crawl_stops_at_configured_limit() {
        let site = TestSite::spawn(Arc::new(regression_site)).await;
        let config = CrawlerConfig {
            max_pages_per_crawl: 2,
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert_eq!(diagnostics.completion, CrawlCompletion::PageBudgetReached);
        assert!(diagnostics.failure_kind.is_none(), "{diagnostics:?}");
        assert!(discovered.len() <= 2, "{discovered:?}");
    }

    #[tokio::test]
    async fn should_retry_preflight_once_after_dropped_connection() {
        let site = TestSite::spawn(Arc::new(|target: &str, previous: usize| {
            if target == "/" && previous == 0 {
                SiteResponse::Drop
            } else {
                regression_site(target, previous)
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();

        assert!(discovered.contains("http://example.com/product/1"));
        assert!(diagnostics.failure_kind.is_none());
        // One dropped preflight, one successful preflight, one Spider root fetch.
        assert_eq!(site.requests_for("/").await, 3);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_fail_preflight_as_access_denied_when_every_attempt_is_dropped() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/robots.txt" => SiteResponse::Html("404 Not Found", String::new()),
            _ => SiteResponse::Drop,
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::AccessDenied,
                source: Some(_),
                ..
            }
        ));
        assert_eq!(site.requests_for("/").await, 2);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_bound_the_whole_preflight_by_its_deadline() {
        let site = TestSite::spawn(Arc::new(|_: &str, _: usize| SiteResponse::Hang)).await;
        let config = CrawlerConfig {
            preflight_deadline: Duration::from_millis(300),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));

        let started = tokio::time::Instant::now();
        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::ConnectError,
                reason: "crawl-root preflight exceeded its time budget",
                ..
            }
        ));
        // Well under one request timeout (2 s) of the stalled site.
        assert!(started.elapsed() < Duration::from_secs(2));
        site.finish().await;
    }

    #[tokio::test]
    async fn should_reuse_the_preflight_client_for_the_crawl() {
        let site = TestSite::spawn(Arc::new(regression_site)).await;
        let transport = Arc::new(CountingTransport {
            inner: PinnedTransport {
                addr: site.addr,
                hosts: vec!["example.com"],
            },
            builds: AtomicUsize::new(0),
        });
        let spider = SpiderImpl::with_transport(test_config(), transport.clone());

        let (discovered, _) = run_crawl(&spider, "http://example.com/").await.unwrap();

        assert!(discovered.contains("http://example.com/product/1"));
        // One client for robots.txt read before the root, one for the single preflight hop,
        // none extra for the crawl.
        assert_eq!(transport.builds.load(Ordering::Relaxed), 2);
        site.finish().await;
    }

    struct CountingTransport {
        inner: PinnedTransport,
        builds: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl SpiderTransport for CountingTransport {
        async fn client_for(
            &self,
            url: &Url,
            timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            self.builds.fetch_add(1, Ordering::Relaxed);
            self.inner.client_for(url, timeout).await
        }
    }

    /// A page that says `nofollow` keeps its links uncrawled and out of the frontier; a page that
    /// says `noindex` is not stored but its links are followed (#2917).
    #[tokio::test]
    async fn should_honour_the_robots_directives_of_the_pages_it_crawls() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/hidden-index">a</a> <a href="/no-follow">b</a> <a href="/visible">c</a>
                <a href="/meta-none">f</a> <a href="/meta-noai">g</a>"#
                    .to_string(),
            ),
            "/meta-none" => SiteResponse::Html(
                "200 OK",
                r#"<head><meta name="robots" content="none"></head><a href="/behind-none">h</a>"#
                    .to_string(),
            ),
            "/meta-noai" => SiteResponse::Html(
                "200 OK",
                r#"<head><meta name="AuraHistoriaBot" content="noai"></head><a href="/via-noai">i</a>"#
                    .to_string(),
            ),
            "/hidden-index" => SiteResponse::HtmlWithHeaders(
                "200 OK",
                "X-Robots-Tag: noindex\r\n",
                r#"<a href="/via-noindex">d</a>"#.to_string(),
            ),
            "/no-follow" => SiteResponse::Html(
                "200 OK",
                r#"<head><meta name="robots" content="nofollow"></head><a href="/behind-nofollow">e</a>"#
                    .to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requested = site.requests.lock().await.clone();
        site.finish().await;

        assert!(
            discovered.contains("http://example.com/visible"),
            "{discovered:?}"
        );
        assert!(
            discovered.contains("http://example.com/no-follow"),
            "{discovered:?}"
        );
        assert!(
            discovered.contains("http://example.com/via-noindex"),
            "{discovered:?}"
        );
        assert!(
            !discovered.contains("http://example.com/hidden-index"),
            "{discovered:?}"
        );
        assert!(
            discovered.contains("http://example.com/via-noai"),
            "{discovered:?}"
        );
        for refused in ["/hidden-index", "/meta-none", "/meta-noai"] {
            assert!(
                !discovered.contains(&format!("http://example.com{refused}")),
                "{refused}: {discovered:?}"
            );
        }
        for unfollowed in ["/behind-nofollow", "/behind-none"] {
            assert!(
                !discovered.contains(&format!("http://example.com{unfollowed}")),
                "{unfollowed}: {discovered:?}"
            );
            assert!(
                requested.iter().all(|(_, target, ..)| target != unfollowed),
                "{unfollowed}: {requested:?}"
            );
        }
        assert_eq!(diagnostics.rejected_page_directive, 3, "{diagnostics:?}");
        assert_eq!(diagnostics.nofollow_pages, 2, "{diagnostics:?}");
        assert_eq!(diagnostics.failure_kind, None, "{diagnostics:?}");
    }

    /// Only a 2xx answer carries directives the spider honours: an error page that says
    /// `noindex, nofollow` counts as neither a `nofollow` page nor a page its directives refuse;
    /// its status alone decides, and a client error's links are not followed.
    #[tokio::test]
    async fn should_judge_an_error_page_by_its_status_and_not_by_its_directives() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/gone">a</a>"#.to_string()),
            "/gone" => SiteResponse::HtmlWithHeaders(
                "404 Not Found",
                "X-Robots-Tag: noindex, nofollow\r\n",
                r#"<head><meta name="robots" content="none"></head><a href="/behind-gone">b</a>"#
                    .to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requested = site.finish().await;

        assert!(
            requested.iter().any(|(_, target, ..)| target == "/gone"),
            "{requested:?}"
        );
        assert!(
            requested
                .iter()
                .all(|(_, target, ..)| target != "/behind-gone"),
            "{requested:?}"
        );
        assert_eq!(diagnostics.nofollow_pages, 0, "{diagnostics:?}");
        assert_eq!(diagnostics.rejected_page_directive, 0, "{diagnostics:?}");
    }

    /// A redirect carries no directives the spider honours either: the target of a redirect that
    /// says `nofollow` is still followed.
    #[tokio::test]
    async fn should_follow_the_target_of_a_redirect_that_says_nofollow() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/moved">a</a>"#.to_string()),
            "/moved" => SiteResponse::HtmlWithHeaders(
                "301 Moved Permanently",
                "Location: /target\r\nX-Robots-Tag: nofollow\r\n",
                String::new(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert!(
            discovered.contains("http://example.com/target"),
            "{discovered:?}"
        );
        assert_eq!(diagnostics.nofollow_pages, 0, "{diagnostics:?}");
    }

    /// The crawl root gives its links whatever it answers: a root that answers a client error
    /// with the shop's navigation is still the shop's entry.
    #[tokio::test]
    async fn should_follow_the_links_of_a_root_that_answers_a_client_error() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("404 Not Found", r#"<a href="/linked">a</a>"#.to_string()),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, _) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert!(
            discovered.contains("http://example.com/linked"),
            "{discovered:?}"
        );
    }

    /// A page that answers a client error does not exist for the crawl, so its links are neither
    /// followed nor kept for the frontier: an error template that links its neighbours relatively,
    /// as antikum.de's 404 page does, would otherwise nest them under every missing path.
    #[tokio::test]
    async fn should_neither_follow_nor_keep_the_links_of_a_page_that_answers_a_client_error() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", r#"<a href="/kategorie/">k</a>"#.to_string()),
            "/kategorie/" => {
                SiteResponse::Html("200 OK", r#"<a href="./impressum/">i</a>"#.to_string())
            }
            "/kategorie/impressum/" => SiteResponse::Html(
                "404 Not Found",
                r#"<a href="./oeffnungszeiten/">o</a><a href="/behind-gone">b</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (delivered, _, discovery) = run_seeded_crawl(&spider, CrawlSeeds::default()).await;
        let requested = site.finish().await;

        assert!(
            delivered.contains("http://example.com/kategorie/"),
            "{delivered:?}"
        );
        assert!(
            requested
                .iter()
                .any(|(_, target, ..)| target == "/kategorie/impressum/"),
            "{requested:?}"
        );
        for unfollowed in ["/kategorie/impressum/oeffnungszeiten/", "/behind-gone"] {
            assert!(
                requested.iter().all(|(_, target, ..)| target != unfollowed),
                "{unfollowed}: {requested:?}"
            );
            assert!(
                discovery
                    .frontier
                    .iter()
                    .all(|url| url.path() != unfollowed),
                "{unfollowed}: {discovery:?}"
            );
        }
    }

    /// A frontier URL that now answers a client error adds none of its links to the frontier the
    /// crawl leaves, so a trap an earlier crawl stored dies out instead of growing.
    #[tokio::test]
    async fn should_keep_no_link_of_a_frontier_page_that_answers_a_client_error() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html("200 OK", "<p>root</p>".to_string()),
            "/gone/" => SiteResponse::Html(
                "404 Not Found",
                r#"<a href="./impressum/">i</a><a href="/behind-gone">b</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: vec![example("/gone/")],
            ..CrawlSeeds::default()
        };

        let (_, _, discovery) = run_seeded_crawl(&spider, seeds).await;
        let requested = site.finish().await;

        assert!(
            requested.iter().any(|(_, target, ..)| target == "/gone/"),
            "{requested:?}"
        );
        for unfollowed in ["/gone/impressum/", "/behind-gone"] {
            assert!(
                requested.iter().all(|(_, target, ..)| target != unfollowed),
                "{unfollowed}: {requested:?}"
            );
            assert!(
                discovery
                    .frontier
                    .iter()
                    .all(|url| url.path() != unfollowed),
                "{unfollowed}: {discovery:?}"
            );
        }
    }

    /// A crawl root whose own directives forbid following its links is the shop's opt-out: a
    /// crawl that finds nothing else is a robots refusal, not a transient failure.
    #[tokio::test]
    async fn should_refuse_the_crawl_when_the_root_opts_out_by_its_directives() {
        for (headers, head) in [
            ("X-Robots-Tag: nofollow\r\n", ""),
            ("X-Robots-Tag: none\r\n", ""),
            ("", r#"<meta name="robots" content="none">"#),
        ] {
            let body = format!(r#"<head>{head}</head><a href="/linked">a</a>"#);
            let site = TestSite::spawn(Arc::new(move |target: &str, _: usize| match target {
                "/" => SiteResponse::HtmlWithHeaders("200 OK", headers, body.clone()),
                _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(
                diagnostics.pages_received, 1,
                "{headers}{head}: {diagnostics:?}"
            );
            assert!(
                diagnostics.root_directives_forbid_crawl,
                "{headers}{head}: {diagnostics:?}"
            );
            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::RobotsBlocked),
                "{headers}{head}: {diagnostics:?}"
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some(CRAWL_ROOT_DIRECTIVES_FORBID_CRAWL),
                "{headers}{head}: {diagnostics:?}"
            );
        }
    }

    /// A root that only says `noindex` is not stored but lets the crawl follow its links, so it is
    /// no opt-out: a crawl that stores what it finds below the root succeeds, and one whose pages
    /// below the root fail is judged by how they fail.
    #[tokio::test]
    async fn should_not_refuse_the_crawl_when_the_root_only_refuses_capture() {
        for linked in [
            SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
            SiteResponse::Html("500 Internal Server Error", "<p>p</p>".to_string()),
        ] {
            let linked = Arc::new(linked);
            let site = TestSite::spawn(Arc::new(move |target: &str, _: usize| match target {
                "/" => SiteResponse::Html(
                    "200 OK",
                    r#"<head><meta name="robots" content="noindex"></head><a href="/product/vase">a</a>"#
                        .to_string(),
                ),
                "/product/vase" => linked.as_ref().clone(),
                _ => SiteResponse::Html("404 Not Found", String::new()),
            }))
            .await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
            site.finish().await;

            assert_eq!(diagnostics.rejected_page_directive, 1, "{diagnostics:?}");
            assert!(!diagnostics.root_directives_forbid_crawl, "{diagnostics:?}");
            assert_ne!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::RobotsBlocked),
                "{diagnostics:?}"
            );
        }
    }

    /// A root that says `nofollow` keeps its own links out of the crawl, not the frontier seeds an
    /// earlier crawl found: those are crawled, and the crawl is no refusal.
    #[tokio::test]
    async fn should_crawl_the_seeds_when_the_root_says_nofollow() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::HtmlWithHeaders(
                "200 OK",
                "X-Robots-Tag: nofollow\r\n",
                r#"<a href="/linked">a</a>"#.to_string(),
            ),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));
        let seeds = CrawlSeeds {
            frontier: vec![example("/deep/1"), example("/deep/2")],
            ..CrawlSeeds::default()
        };

        let (delivered, diagnostics, _) = run_seeded_crawl(&spider, seeds).await;
        let requested = site.finish().await;

        assert!(
            delivered.contains("http://example.com/deep/1")
                && delivered.contains("http://example.com/deep/2"),
            "{delivered:?}"
        );
        assert!(
            requested.iter().all(|(_, target, ..)| target != "/linked"),
            "{requested:?}"
        );
        assert_eq!(diagnostics.failure_kind, None, "{diagnostics:?}");
    }

    /// A link the shop builds wrongly, such as `/collection//<slug>/new-arrivals` on a shop that
    /// answers it with HTTP 500 while it serves `/collection//<slug>`, is not stored (#2890).
    #[tokio::test]
    async fn should_not_store_a_page_that_answers_a_page_error() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                r#"<a href="/collection//miroir-7005945/new-arrivals">new</a>
                   <a href="/collection//miroir-7005945">product</a>
                   <a href="/collection/bad-request-1">bad</a>"#
                    .to_string(),
            ),
            "/collection//miroir-7005945/new-arrivals" => {
                SiteResponse::Html("500 Internal Server Error", String::new())
            }
            "/collection/bad-request-1" => SiteResponse::Html("400 Bad Request", String::new()),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert!(
            discovered.contains("http://example.com/collection//miroir-7005945"),
            "{discovered:?}"
        );
        assert!(
            !discovered.contains("http://example.com/collection//miroir-7005945/new-arrivals"),
            "{discovered:?}"
        );
        assert!(
            !discovered.contains("http://example.com/collection/bad-request-1"),
            "{discovered:?}"
        );
        assert_eq!(diagnostics.rejected_page_error, 2, "{diagnostics:?}");
        assert_eq!(diagnostics.failure_kind, None);
    }

    #[tokio::test]
    async fn should_leave_status_retries_to_spider() {
        let site = TestSite::spawn(Arc::new(|target: &str, previous: usize| {
            if target == "/" && previous < 2 {
                SiteResponse::Html("503 Service Unavailable", String::new())
            } else {
                regression_site(target, previous)
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();

        assert!(
            discovered.contains("http://example.com/product/1"),
            "spider should have retried the 503 root: {diagnostics:?}"
        );
        assert!(diagnostics.failure_kind.is_none());
        // Preflight accepts the 503 without retrying; Spider retries it once.
        assert_eq!(site.requests_for("/").await, 3);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_reject_off_host_root_redirect_without_retry() {
        let site = TestSite::spawn(Arc::new(|target: &str, previous: usize| {
            if target == "/" {
                SiteResponse::Redirect(
                    "https://user:secret@other.example/landing?sessionid=abc&ref=7#top",
                )
            } else {
                regression_site(target, previous)
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::RedirectProblem,
                ..
            }
        ));
        // Logged as the crawler would store it: no credentials, session id or fragment.
        assert_eq!(
            error.redirect_target(),
            Some("https://other.example/landing?ref=7")
        );
        assert_eq!(site.requests_for("/").await, 1);
        site.finish().await;
    }

    /// Transport that refuses a port, as the public-target policy does, and pins the rest.
    struct PortRefusingTransport {
        refused_port: u16,
        inner: Arc<dyn SpiderTransport>,
    }

    #[async_trait::async_trait]
    impl SpiderTransport for PortRefusingTransport {
        async fn client_for(
            &self,
            url: &Url,
            timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            if url.port() == Some(self.refused_port) {
                return Err(SpiderTransportError::Target(PublicTargetError::InvalidPort));
            }
            self.inner.client_for(url, timeout).await
        }
    }

    /// A root that redirects to a target the policy refuses fails as that: the reason names the
    /// redirect and the rule, and the log carries the target.
    #[tokio::test]
    async fn should_name_the_redirect_and_the_rule_when_the_root_redirects_to_a_refused_port() {
        let site = TestSite::spawn(Arc::new(|target: &str, previous: usize| {
            if target == "/" {
                SiteResponse::Redirect("http://example.com:40542/store/")
            } else {
                regression_site(target, previous)
            }
        }))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            Arc::new(PortRefusingTransport {
                refused_port: 40542,
                inner: site.transport(&["example.com"]),
            }),
        );

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::InvalidUrl,
                reason: "crawl-root redirect target refused: port is not permitted",
                ..
            }
        ));
        assert_eq!(
            error.redirect_target(),
            Some("http://example.com:40542/store/")
        );
        site.finish().await;
    }

    #[tokio::test]
    async fn should_bound_root_redirect_chain() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| {
            if target == "/robots.txt" {
                return SiteResponse::Html("404 Not Found", String::new());
            }
            let hop: usize = target.trim_start_matches("/hop").parse().unwrap_or(0);
            SiteResponse::Redirect(Box::leak(format!("/hop{}", hop + 1).into_boxed_str()))
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::RedirectProblem,
                reason: "crawl-root redirect limit exceeded",
                ..
            }
        ));
        assert_eq!(
            error.redirect_target(),
            Some(format!("http://example.com/hop{MAX_ROOT_REDIRECTS}").as_str())
        );
        // robots.txt, then the root and each redirect hop.
        assert_eq!(site.requests.lock().await.len(), MAX_ROOT_REDIRECTS + 2);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_map_unsafe_target_to_invalid_url_without_retry() {
        let spider = SpiderImpl::with_transport(
            test_config(),
            Arc::new(RejectingTransport(PublicTargetError::UnsafeResolution)),
        );

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::InvalidUrl,
                source: Some(_),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn should_map_dns_failure_to_connect_error() {
        let spider = SpiderImpl::with_transport(
            test_config(),
            Arc::new(RejectingTransport(PublicTargetError::ResolutionTimeout)),
        );

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::ConnectError,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn should_reject_invalid_root_url_before_any_request() {
        let site = TestSite::spawn(Arc::new(regression_site)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "not a url").await.unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::InvalidUrl,
                ..
            }
        ));
        assert!(site.finish().await.is_empty());
    }

    /// A site whose root links the pages in `links`, one slow page that keeps the crawl running
    /// while the redirects are answered, and the answers of `pages`.
    fn redirecting_site(
        links: &'static [&'static str],
        pages: fn(&str) -> Option<SiteResponse>,
    ) -> SiteHandler {
        Arc::new(move |target: &str, _previous: usize| match target {
            "/" => SiteResponse::Html(
                "200 OK",
                links
                    .iter()
                    .map(|link| format!(r#"<a href="{link}">page</a>"#))
                    .chain([r#"<a href="/slow">slow</a>"#.to_string()])
                    .collect(),
            ),
            "/slow" => {
                SiteResponse::SlowHtml(Duration::from_millis(300), "200 OK", "<p>slow</p>".into())
            }
            "/robots.txt" => {
                SiteResponse::Html("200 OK", "User-agent: *\nDisallow: /private/\n".into())
            }
            _ => {
                pages(target).unwrap_or_else(|| SiteResponse::Html("404 Not Found", String::new()))
            }
        })
    }

    fn category_redirect_pages(target: &str) -> Option<SiteResponse> {
        match target {
            "/category" => Some(SiteResponse::Redirect("/category/")),
            "/category/" => Some(SiteResponse::Html(
                "200 OK",
                r#"<a href="/category/item-1">item</a>"#.into(),
            )),
            "/category/item-1" => Some(SiteResponse::Html("200 OK", "<p>item</p>".into())),
            _ => None,
        }
    }

    /// A category link the shop answers with a redirect to its slashed spelling is requested
    /// there, as a page of the crawl stored in the spelling fetched, and what it links is found.
    #[tokio::test]
    async fn should_follow_an_in_crawl_redirect_to_the_slashed_spelling() {
        let site = TestSite::spawn(redirecting_site(&["/category"], category_redirect_pages)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        site.finish().await;

        assert!(discovered.contains("http://example.com/category/"));
        assert!(discovered.contains("http://example.com/category/item-1"));
        assert!(!discovered.contains("http://example.com/category"));
        assert_eq!(diagnostics.redirects_followed, 1);
        assert_eq!(diagnostics.redirects_rejected, 0);
    }

    /// The two spellings of a page are requested once, whether the crawl met the slashed one by
    /// a link or by the redirect.
    #[tokio::test]
    async fn should_request_a_trailing_slash_twin_once() {
        let site = TestSite::spawn(redirecting_site(
            &["/category", "/category/"],
            category_redirect_pages,
        ))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, _) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requests = site.requests_for("/category/").await;
        site.finish().await;

        assert!(discovered.contains("http://example.com/category/item-1"));
        assert_eq!(requests, 1);
    }

    /// A redirect off the crawl root's host, to a port the policy refuses or to a page robots.txt
    /// disallows is counted as rejected and never requested.
    #[tokio::test]
    async fn should_reject_in_crawl_redirects_to_refused_targets() {
        fn refused_pages(target: &str) -> Option<SiteResponse> {
            match target {
                "/off-host" => Some(SiteResponse::Redirect("http://other.example/page")),
                "/off-port" => Some(SiteResponse::Redirect("http://example.com:40542/page")),
                "/to-robots" => Some(SiteResponse::Redirect("/private/page")),
                _ => None,
            }
        }
        let site = TestSite::spawn(redirecting_site(
            &["/off-host", "/off-port", "/to-robots"],
            refused_pages,
        ))
        .await;
        let spider = SpiderImpl::with_transport(
            test_config(),
            site.transport(&["example.com", "other.example"]),
        );

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let log = site.finish().await;

        assert_eq!(diagnostics.redirects_followed, 0);
        assert_eq!(diagnostics.redirects_rejected, 3);
        assert!(discovered.contains("http://example.com/off-host"));
        assert!(
            !log.iter()
                .any(|(host, target, ..)| host.starts_with("other.example")
                    || target == "/page"
                    || target == "/private/page"),
            "{log:?}"
        );
    }

    /// A chain of redirects is followed as far as the root's own chain is.
    #[tokio::test]
    async fn should_bound_the_chain_of_in_crawl_redirects() {
        fn chain(target: &str) -> Option<SiteResponse> {
            let hop = target.strip_prefix("/hop")?.parse::<usize>().ok()?;
            Some(SiteResponse::Redirect(Box::leak(
                format!("/hop{}", hop + 1).into_boxed_str(),
            )))
        }
        let site = TestSite::spawn(redirecting_site(&["/hop0"], chain)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let log = site.finish().await;

        let hops = log
            .iter()
            .filter(|(_, target, ..)| target.starts_with("/hop"))
            .count();
        assert_eq!(hops, MAX_REDIRECT_HOPS + 1);
        assert_eq!(diagnostics.redirects_followed, MAX_REDIRECT_HOPS);
        assert_eq!(diagnostics.redirects_rejected, 1);
    }

    fn site_with_robots(robots: SiteResponse) -> SiteHandler {
        Arc::new(move |target: &str, previous: usize| {
            if target == "/robots.txt" {
                robots.clone()
            } else {
                regression_site(target, previous)
            }
        })
    }

    #[tokio::test]
    async fn should_never_request_links_robots_txt_disallows() {
        let site = TestSite::spawn(site_with_robots(SiteResponse::Html(
            "200 OK",
            "User-agent: *\nDisallow: /product/\n".to_string(),
        )))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();

        assert!(!discovered.contains("http://example.com/product/1"));
        assert!(discovered.contains("http://example.com/category/1"));
        assert_eq!(diagnostics.robots_policy, Some("rules"));
        assert_eq!(site.requests_for("/product/1").await, 0);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_apply_the_group_naming_the_crawler_over_the_wildcard_group() {
        let site = TestSite::spawn(site_with_robots(SiteResponse::Html(
            "200 OK",
            "User-agent: *\nAllow: /\n\nUser-agent: AuraHistoriaBot\nDisallow: /product\n"
                .to_string(),
        )))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (discovered, _) = run_crawl(&spider, "http://example.com/").await.unwrap();

        assert!(discovered.contains("http://example.com/category/1"));
        assert_eq!(site.requests_for("/product/1").await, 0);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_refuse_the_crawl_when_robots_txt_disallows_the_root_or_is_unreachable() {
        for (robots, expected_kind) in [
            (
                SiteResponse::Html("200 OK", "User-agent: *\nDisallow: /\n".to_string()),
                CrawlFailureKind::RobotsBlocked,
            ),
            (
                SiteResponse::Html("200 OK", "User-agent: *\nCrawl-delay: 120\n".to_string()),
                CrawlFailureKind::RobotsBlocked,
            ),
            (
                SiteResponse::Html("503 Service Unavailable", String::new()),
                CrawlFailureKind::ServerError,
            ),
        ] {
            let site = TestSite::spawn(site_with_robots(robots)).await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

            assert!(
                matches!(error, SpiderDiscoveryError::Preflight { kind, .. } if kind == expected_kind),
                "{error:?}"
            );
            assert_eq!(
                error
                    .robots_unreachable()
                    .and_then(RobotsUnreachable::status),
                (expected_kind == CrawlFailureKind::ServerError).then_some(503),
                "{error:?}"
            );
            // robots.txt is read before the root, so a refused origin sees no page request.
            assert_eq!(site.requests_for("/").await, 0, "{error:?}");
            assert_eq!(site.requests_for("/robots.txt").await, 1, "{error:?}");
            assert_eq!(site.requests_for("/category/1").await, 0);
            site.finish().await;
        }
    }

    /// A crawl root that redirects on its own origin to a path robots.txt disallows is refused
    /// before that path is requested.
    #[tokio::test]
    async fn should_refuse_a_root_redirect_robots_txt_disallows_without_requesting_it() {
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| match target {
            "/robots.txt" => {
                SiteResponse::Html("200 OK", "User-agent: *\nDisallow: /de/\n".to_string())
            }
            "/" => SiteResponse::Redirect("/de/"),
            _ => SiteResponse::Html("200 OK", "<p>p</p>".to_string()),
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(
            matches!(
                error,
                SpiderDiscoveryError::Preflight {
                    kind: CrawlFailureKind::RobotsBlocked,
                    reason: "robots.txt disallows where the crawl root redirects",
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(site.requests_for("/de/").await, 0);
        assert_eq!(site.requests_for("/").await, 1);
        site.finish().await;
    }

    /// robots.txt that admits the crawl is read once, before the crawl root, and its policy
    /// paces and filters the crawl the preflight then establishes on the same origin.
    #[tokio::test]
    async fn should_read_robots_txt_once_before_the_crawl_root() {
        let site = TestSite::spawn(site_with_robots(SiteResponse::Html(
            "200 OK",
            "User-agent: *\nCrawl-delay: 0.01\n".to_string(),
        )))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let requests = site.finish().await;

        let targets: Vec<&str> = requests
            .iter()
            .map(|(_, target, ..)| target.as_str())
            .collect();
        assert_eq!(targets.first(), Some(&"/robots.txt"), "{targets:?}");
        assert_eq!(
            targets
                .iter()
                .filter(|target| **target == "/robots.txt")
                .count(),
            1,
            "{targets:?}"
        );
        assert!(targets.contains(&"/"), "{targets:?}");
        assert_eq!(diagnostics.robots_crawl_delay_ms, Some(10));
    }

    /// A shop whose crawl root answers but whose robots.txt connection is closed unanswered
    /// refuses the crawler as a root that does so does, so the crawl is denied, not unreachable.
    #[tokio::test]
    async fn should_deny_the_crawl_when_the_shop_drops_robots_txt() {
        let site = TestSite::spawn(site_with_robots(SiteResponse::Drop)).await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let error = run_crawl(&spider, "http://example.com/").await.unwrap_err();

        assert!(
            matches!(
                error,
                SpiderDiscoveryError::Preflight {
                    kind: CrawlFailureKind::AccessDenied,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(site.requests_for("/").await, 0);
        assert_eq!(site.requests_for("/category/1").await, 0);
        site.finish().await;
    }

    #[tokio::test]
    async fn should_crawl_everything_when_robots_txt_answers_4xx() {
        for status in ["404 Not Found", "403 Forbidden"] {
            let site =
                TestSite::spawn(site_with_robots(SiteResponse::Html(status, String::new()))).await;
            let spider =
                SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

            let (discovered, diagnostics) =
                run_crawl(&spider, "http://example.com/").await.unwrap();

            assert!(
                discovered.contains("http://example.com/product/1"),
                "{status}"
            );
            assert_eq!(diagnostics.robots_policy, Some("unavailable_allow_all"));
            site.finish().await;
        }
    }

    fn local_filter() -> LocalFilter {
        LocalFilter {
            page_directives: JudgedDirectives::walking_from(
                &Url::parse("https://example.com/").unwrap(),
            ),
            configured_root: Url::parse("https://example.com/").unwrap(),
            root_redirect_rejected: false,
            refused_links: RefusedLinks::default(),
            deny_list: Arc::new(
                RegexSet::new(
                    CrawledUrl::spider_deny_patterns()
                        .iter()
                        .map(|p| p.as_str()),
                )
                .unwrap(),
            ),
            seen: Bloom::new_for_fp_rate(1_000, 0.0001).unwrap(),
            found_links: FoundLinks::new(
                Arc::new(FollowRules::new(
                    Url::parse("https://example.com/").unwrap(),
                    whitelist_for("https://example.com/"),
                    Arc::new(RegexSet::empty()),
                )),
                FrontierOrder::default(),
                None,
            ),
            known_pages: Arc::default(),
            redirects: RedirectFollower::new(
                broadcast::channel(1).0,
                CrawlRobots {
                    deny_list: RobotsRules::parse("").deny_list(),
                    crawl_delay: None,
                    rules: None,
                    policy: "unavailable_allow_all",
                },
            ),
            politeness: Arc::default(),
        }
    }

    /// Storage keeps a page linked in both trailing-slash spellings under the slashed one: the
    /// slashed spelling is admitted after the unslashed one so its row moves there, and an
    /// unslashed spelling after the slashed one is a duplicate of the stored page.
    #[rstest::rstest]
    #[case::unslashed_then_slashed(
        &["https://example.com/p/1", "https://example.com/p/1/", "https://example.com/p/1"],
        &[true, true, false]
    )]
    #[case::slashed_then_unslashed(
        &["https://example.com/p/1/", "https://example.com/p/1", "https://example.com/p/1/"],
        &[true, false, false]
    )]
    #[case::query_keeps_its_page(
        &["https://example.com/p/1/?q=1", "https://example.com/p/1?q=1", "https://example.com/p/1/"],
        &[true, false, true]
    )]
    #[case::root(&["https://example.com/", "https://example.com"], &[true, false])]
    fn should_admit_each_page_once_and_its_slashed_spelling_after_the_unslashed_one(
        #[case] delivered: &[&str],
        #[case] admitted: &[bool],
    ) {
        let mut filter = local_filter();

        let results: Vec<bool> = delivered
            .iter()
            .map(|url| match filter.admit(url) {
                Ok(_) => true,
                Err(LocalRejection::Duplicate) => false,
                Err(other) => panic!("{url}: {other:?}"),
            })
            .collect();

        assert_eq!(results, admitted, "{delivered:?}");
    }

    #[test]
    fn should_only_raise_the_spider_delay_with_the_crawl_delay() {
        assert_eq!(crawl_delay_millis(500, None), 500);
        assert_eq!(
            crawl_delay_millis(500, Some(Duration::from_secs(30))),
            30_000
        );
        assert_eq!(
            crawl_delay_millis(500, Some(Duration::from_millis(100))),
            500
        );
    }

    /// A retried page waits the crawl's own delay, `Crawl-delay` included, never Spider's
    /// own short default backoff, so a 5xx page is not re-requested faster than the shop asked.
    #[test]
    fn should_back_off_a_page_retry_by_the_crawl_delay() {
        let delay_millis =
            crawl_request_delay_millis(500, Some(Duration::from_secs(45)), Duration::ZERO);
        let strategy = PageRetryStrategy {
            max_retries: 2,
            backoff: Duration::from_millis(delay_millis),
        };
        let outcome = AttemptOutcome {
            attempt: 1,
            status_code: spider::reqwest::StatusCode::SERVICE_UNAVAILABLE,
            should_retry: true,
            content_truncated: false,
            waf_check: false,
            anti_bot_tech: &AntiBotTech::None,
            proxy_configured: false,
            url: "https://example.com/",
            profile_key: None,
            html_length: 0,
            bytes_transferred: None,
            error_status: None,
            final_redirect_destination: None,
        };

        let directive = strategy.on_retry(&outcome);

        assert!(directive.should_retry);
        assert_eq!(directive.backoff, Some(Duration::from_secs(45)));
    }

    /// A crawl paced faster than Spider's own retry backoff keeps that backoff as the floor.
    #[test]
    fn should_keep_spiders_own_retry_backoff_as_the_floor() {
        let strategy = PageRetryStrategy {
            max_retries: 2,
            backoff: Duration::from_millis(500),
        };
        let outcome = |attempt| AttemptOutcome {
            attempt,
            status_code: spider::reqwest::StatusCode::SERVICE_UNAVAILABLE,
            should_retry: true,
            content_truncated: false,
            waf_check: false,
            anti_bot_tech: &AntiBotTech::None,
            proxy_configured: false,
            url: "https://example.com/",
            profile_key: None,
            html_length: 0,
            bytes_transferred: None,
            error_status: None,
            final_redirect_destination: None,
        };

        assert_eq!(
            strategy.on_retry(&outcome(1)).backoff,
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            strategy.on_retry(&outcome(2)).backoff,
            Some(Duration::from_secs(2))
        );
    }

    /// A delay above the former 60 s cap reaches Spider whole: its static delay is not capped,
    /// and its latency throttle may lengthen it but never clamps it back below.
    #[test]
    fn should_keep_a_request_delay_above_the_former_cap_whole() {
        let delay_millis =
            crawl_request_delay_millis(500, Some(Duration::from_secs(90)), Duration::from_secs(1));

        let throttle = auto_throttle_config(delay_millis);

        assert_eq!(delay_millis, 90_000);
        assert_eq!(throttle.min_delay_ms, 90_000);
        assert!(throttle.max_delay_ms >= throttle.min_delay_ms);
    }

    #[test]
    fn should_raise_the_spider_delay_to_the_politeness_group_spacing() {
        assert_eq!(crawl_request_delay_millis(500, None, Duration::ZERO), 500);
        assert_eq!(
            crawl_request_delay_millis(500, None, Duration::from_secs(2)),
            2_000
        );
        assert_eq!(
            crawl_request_delay_millis(500, Some(Duration::from_secs(5)), Duration::from_secs(2)),
            5_000
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_start_a_crawl_only_after_its_politeness_group_pause() {
        let groups = Arc::new(PolitenessGroups::default());
        groups.record_rate_limit("a.shopnetzwerk.com", Some(Duration::from_secs(8)));
        let spider = SpiderImpl::with_transport(CrawlerConfig::default(), Arc::new(Unresolved))
            .with_politeness_groups(Arc::clone(&groups));
        let started = tokio::time::Instant::now();

        spider
            .wait_for_politeness_turn(&Url::parse("https://b.shopnetzwerk.com/").unwrap())
            .await;
        let shop_wait = started.elapsed();
        spider
            .wait_for_politeness_turn(&Url::parse("https://example.com/").unwrap())
            .await;

        assert_eq!(shop_wait, Duration::from_secs(8));
        assert_eq!(started.elapsed(), shop_wait);
    }

    /// A transport that resolves no host, so no crawl is placed on an edge.
    struct Unresolved;

    #[async_trait::async_trait]
    impl SpiderTransport for Unresolved {
        async fn client_for(
            &self,
            _url: &Url,
            _timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            unreachable!("the politeness wait only locates the root")
        }
    }

    /// A transport that resolves every host onto Shopify's edge.
    struct EdgeTransport;

    #[async_trait::async_trait]
    impl SpiderTransport for EdgeTransport {
        async fn client_for(
            &self,
            _url: &Url,
            _timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            unreachable!("the politeness wait only locates the root")
        }

        async fn locate(&self, url: &Url, _timeout: Duration) {
            crate::network::politeness::observe_resolution(
                url.host_str().unwrap(),
                &[std::net::SocketAddr::from(([23, 227, 38, 65], 443))],
            );
        }
    }

    /// A shop on its own domain waits for another shop of its edge from its first crawl on:
    /// the root is located before the wait.
    #[tokio::test(start_paused = true)]
    async fn should_start_a_crawl_on_a_shared_edge_only_after_the_edge_pause() {
        let groups = Arc::new(PolitenessGroups::default());
        crate::network::politeness::observe_resolution(
            "edge-pause-a.example",
            &[std::net::SocketAddr::from(([23, 227, 38, 74], 443))],
        );
        groups.record_rate_limit("edge-pause-a.example", Some(Duration::from_secs(8)));
        let spider = SpiderImpl::with_transport(CrawlerConfig::default(), Arc::new(EdgeTransport))
            .with_politeness_groups(Arc::clone(&groups));
        let started = tokio::time::Instant::now();

        spider
            .wait_for_politeness_turn(&Url::parse("https://edge-pause-b.example/").unwrap())
            .await;

        assert_eq!(started.elapsed(), Duration::from_secs(8));
    }

    #[tokio::test(start_paused = true)]
    async fn should_end_the_politeness_wait_when_the_crawler_shuts_down() {
        let groups = Arc::new(PolitenessGroups::default());
        groups.record_rate_limit("a.shopnetzwerk.com", Some(Duration::from_secs(8)));
        let (_shutdown, shutdown_requested) = watch::channel(true);
        let spider = SpiderImpl::with_transport(CrawlerConfig::default(), Arc::new(Unresolved))
            .with_shutdown(shutdown_requested)
            .with_politeness_groups(groups);
        let started = tokio::time::Instant::now();

        spider
            .wait_for_politeness_turn(&Url::parse("https://b.shopnetzwerk.com/").unwrap())
            .await;

        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn should_report_rate_limit_answers_and_successes_to_the_politeness_group() {
        let filter = local_filter();
        let signal = RateLimitSignal {
            status: 429,
            retry_after: Some(Duration::from_secs(8)),
        };

        filter.report_answer("https://a.shopnetzwerk.com/p/1", 429, Some(signal));
        let raised = filter.politeness.spacing("b.shopnetzwerk.com");
        for _ in 0..200 {
            filter.report_answer("https://a.shopnetzwerk.com/p/2", 200, None);
        }

        assert!(raised >= Duration::from_secs(1));
        assert_eq!(
            filter.politeness.spacing("b.shopnetzwerk.com"),
            politeness_group("b.shopnetzwerk.com").min_spacing
        );
        let now = tokio::time::Instant::now();
        assert!(
            filter
                .politeness
                .reserve_start("b.shopnetzwerk.com", now)
                .start()
                - now
                >= Duration::from_secs(7)
        );
    }

    #[tokio::test]
    async fn should_report_site_refusing_the_crawler_as_root_access_denied() {
        let site = TestSite::spawn(Arc::new(|_: &str, _: usize| {
            SiteResponse::Html("403 Forbidden", String::new())
        }))
        .await;
        let spider = SpiderImpl::with_transport(test_config(), site.transport(&["example.com"]));

        let (_, diagnostics) = run_crawl(&spider, "http://example.com/").await.unwrap();
        let request_log = site.finish().await;

        // A refused robots.txt allows the crawl (RFC 9309), so Spider fetches
        // the root and its own reading of the 403 decides.
        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::AccessDenied),
            "{diagnostics:?}"
        );
        assert_eq!(
            diagnostics.diagnostic_reason.as_deref(),
            Some("library_blocked_status")
        );
        assert_eq!(diagnostics.root_preflight_status, Some(403));
        assert_eq!(diagnostics.http_status, Some(403));
        assert!(
            request_log
                .iter()
                .all(|(_, _, user_agent, ..)| user_agent == CRAWLER_USER_AGENT),
            "{request_log:?}"
        );
    }

    #[tokio::test]
    async fn should_not_lose_pages_while_the_consumer_is_slow() {
        const LINKS: usize = 700;
        let site = TestSite::spawn(Arc::new(|target: &str, _: usize| {
            if target == "/" {
                let links: String = (0..LINKS)
                    .map(|i| format!(r#"<a href="/page/{i}">p</a>"#))
                    .collect();
                SiteResponse::Html("200 OK", links)
            } else {
                SiteResponse::Html("200 OK", "<p>page</p>".to_string())
            }
        }))
        .await;
        let config = CrawlerConfig {
            channel_size: 2,
            concurrency_limit: 16,
            max_pages_per_crawl: 2_000,
            max_crawl_duration: Duration::from_secs(60),
            ..test_config()
        };
        let spider = SpiderImpl::with_transport(config, site.transport(&["example.com"]));
        let SpiderCrawl {
            mut pages,
            diagnostics,
            ..
        } = spider
            .crawl_with_body_limit(
                CrawlRequest::from_root("http://example.com/", CrawlPace::default()),
                Some("8388608"),
            )
            .await
            .unwrap();

        // Let Spider finish the whole site (well past the broadcast capacity)
        // while nobody drains the page channel.
        let served = |site: &TestSite| {
            let requests = site.requests.clone();
            async move { requests.lock().await.len() }
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while served(&site).await < LINKS + 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "site never finished"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut received = 0usize;
        while pages.recv().await.is_some() {
            received += 1;
        }
        let diagnostics = diagnostics.await.unwrap();
        site.finish().await;

        assert_eq!(diagnostics.lagged, 0, "broadcast lagged: {diagnostics:?}");
        assert_eq!(diagnostics.pages_received, LINKS + 1, "{diagnostics:?}");
        assert_eq!(received, LINKS + 1);
        assert_eq!(received, diagnostics.accepted);
        assert!(diagnostics.failure_kind.is_none());
    }

    #[test]
    fn should_size_the_page_broadcast_by_fetch_concurrency() {
        assert_eq!(page_broadcast_capacity(0), MIN_PAGE_BROADCAST_SLOTS);
        assert_eq!(
            page_broadcast_capacity(CrawlerConfig::default().concurrency_limit),
            MIN_PAGE_BROADCAST_SLOTS
        );
        assert_eq!(page_broadcast_capacity(16), 32);
        assert_eq!(
            page_broadcast_capacity(usize::MAX),
            MAX_PAGE_BROADCAST_SLOTS
        );
    }

    #[test]
    fn should_resolve_relative_root_redirect_on_configured_host() {
        let configured = Url::parse("https://www.example.com/catalog").unwrap();
        let target = root_redirect_target(&configured, &configured, "/").unwrap();

        assert_eq!(target.as_str(), "https://www.example.com/");
    }

    #[test]
    fn should_allow_root_redirect_from_bare_host_to_www_host() {
        let configured = Url::parse("https://example.com/catalog").unwrap();
        let target =
            root_redirect_target(&configured, &configured, "https://www.example.com/").unwrap();

        assert_eq!(target.as_str(), "https://www.example.com/");
    }

    #[test]
    fn should_reject_root_redirect_to_unrelated_host() {
        let configured = Url::parse("https://example.com/catalog").unwrap();
        let error =
            root_redirect_target(&configured, &configured, "https://other.example/").unwrap_err();

        assert!(matches!(
            error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::RedirectProblem,
                ..
            }
        ));
        assert!(
            error
                .to_string()
                .contains("outside the configured bare/www host")
        );
    }

    #[test]
    fn should_bound_root_redirects() {
        assert_eq!(MAX_ROOT_REDIRECTS, 5);
    }

    #[test]
    fn should_require_a_bounded_spider_transport_body_limit() {
        assert_eq!(
            configured_spider_body_limit(Some("2097152"), 8 * 1024 * 1024).unwrap(),
            2_097_152
        );
        assert!(matches!(
            configured_spider_body_limit(None, 8 * 1024 * 1024),
            Err(SpiderDiscoveryError::Config(_))
        ));
        assert!(configured_spider_body_limit(Some("not-a-number"), 8 * 1024 * 1024).is_err());
        assert!(configured_spider_body_limit(Some("8388609"), 8 * 1024 * 1024).is_err());
    }

    #[test]
    fn should_use_conservative_website_defaults() {
        let config = CrawlerConfig::default();

        assert_eq!(config.concurrency_limit, 8);
        assert_eq!(config.max_pages_per_crawl, 500_000);
        assert!(config.bloom_capacity >= 2 * config.max_pages_per_crawl as usize);
        assert_eq!(config.max_response_body_bytes, 8 * 1024 * 1024);
        assert_eq!(config.max_crawl_duration, Duration::from_secs(10 * 60));
        assert_eq!(config.retry_count, 2);
        assert_eq!(config.preflight_retry.max_attempts, 2);
        assert_eq!(config.preflight_deadline, Duration::from_secs(90));
    }

    #[test]
    fn should_stop_spider_retries_for_truncated_bodies_and_rate_limits_only() {
        let strategy = PageRetryStrategy {
            max_retries: 2,
            backoff: Duration::from_millis(500),
        };
        let outcome = |status_code: u16, content_truncated: bool| AttemptOutcome {
            attempt: 1,
            status_code: spider::reqwest::StatusCode::from_u16(status_code).unwrap(),
            should_retry: true,
            content_truncated,
            waf_check: false,
            anti_bot_tech: &AntiBotTech::None,
            proxy_configured: false,
            url: "https://example.com/",
            profile_key: None,
            html_length: 0,
            bytes_transferred: None,
            error_status: None,
            final_redirect_destination: None,
        };

        assert_eq!(strategy.max_retries(), 2);
        assert!(!strategy.on_retry(&outcome(502, true)).should_retry);
        assert!(!strategy.on_retry(&outcome(429, false)).should_retry);
        assert!(strategy.on_retry(&outcome(502, false)).should_retry);
        assert!(strategy.on_retry(&outcome(503, false)).should_retry);
    }

    #[tokio::test]
    async fn should_classify_spider_transport_errors_like_policy() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let client = spider_client_builder(Duration::from_secs(2))
            .resolve("tls-handshake.example", addr)
            .build()
            .unwrap();

        // The host name deliberately contains the TLS needles: the request URL
        // in the top-level message must never classify a connect failure as TLS.
        let refused = client
            .get("http://tls-handshake.example/certificate")
            .send()
            .await
            .unwrap_err();

        // Windows may surface a refused loopback connection as a timeout.
        assert!(matches!(
            classify_reqwest_error(&refused),
            NetworkErrorKind::Connect | NetworkErrorKind::Timeout
        ));
        assert!(!is_tls_failure(&refused));
        let failure = preflight_request_error(refused);
        assert!(failure.retryable);
        assert!(matches!(
            failure.error,
            SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::ConnectError,
                source: Some(_),
                ..
            }
        ));
    }

    #[derive(Debug)]
    struct ChainedError {
        message: &'static str,
        source: Option<Box<ChainedError>>,
    }

    impl std::fmt::Display for ChainedError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::error::Error for ChainedError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.source
                .as_deref()
                .map(|source| source as &(dyn std::error::Error + 'static))
        }
    }

    #[test]
    fn should_detect_tls_failures_only_in_the_error_source_chain() {
        let tls = ChainedError {
            message: "error sending request for url (https://shop.example/)",
            source: Some(Box::new(ChainedError {
                message: "client error (Connect)",
                source: Some(Box::new(ChainedError {
                    message: "invalid peer certificate: UnknownIssuer",
                    source: None,
                })),
            })),
        };
        assert!(is_tls_failure(&tls));

        let url_only = ChainedError {
            message: "error sending request for url (https://tls-handshake.example/)",
            source: Some(Box::new(ChainedError {
                message: "tcp connect error: connection refused",
                source: None,
            })),
        };
        assert!(!is_tls_failure(&url_only));
    }

    #[test]
    fn should_map_public_target_errors_to_preflight_kinds() {
        for (target_error, expected_kind, expected_retry) in [
            (
                PublicTargetError::ResolutionTimeout,
                CrawlFailureKind::ConnectError,
                true,
            ),
            (
                PublicTargetError::Resolution,
                CrawlFailureKind::ConnectError,
                true,
            ),
            (
                PublicTargetError::UnsafeResolution,
                CrawlFailureKind::InvalidUrl,
                false,
            ),
            (
                PublicTargetError::IpLiteral,
                CrawlFailureKind::InvalidUrl,
                false,
            ),
            (
                PublicTargetError::InvalidPort,
                CrawlFailureKind::InvalidUrl,
                false,
            ),
        ] {
            let failure = preflight_transport_error(
                SpiderTransportError::Target(target_error),
                &Url::parse("https://example.com/").unwrap(),
                RootArrival::Configured,
            );
            assert_eq!(failure.retryable, expected_retry);
            assert!(matches!(
                failure.error,
                SpiderDiscoveryError::Preflight { kind, .. } if kind == expected_kind
            ));
        }
    }

    #[test]
    fn should_map_every_failure_kind_to_a_cooldown_profile() {
        use CrawlCooldownProfile::*;
        for (kind, profile) in [
            (CrawlFailureKind::EmptyCrawl, Transient),
            (CrawlFailureKind::TinyCrawl, Transient),
            (CrawlFailureKind::NoAcceptedPages, Transient),
            (CrawlFailureKind::RateLimited, Transient),
            (CrawlFailureKind::CloudflareChallenge, Transient),
            (CrawlFailureKind::BotProtection, Transient),
            (CrawlFailureKind::ConnectError, Transient),
            (CrawlFailureKind::ServerError, Transient),
            (CrawlFailureKind::RobotsBlocked, Recoverable),
            (CrawlFailureKind::TlsError, Recoverable),
            (CrawlFailureKind::RedirectProblem, Recoverable),
            (CrawlFailureKind::InvalidUrl, Recoverable),
            (CrawlFailureKind::AccessDenied, DurableBlock),
            (CrawlFailureKind::JavascriptRequired, DurableBlock),
        ] {
            assert_eq!(kind.cooldown_profile(), profile, "{kind}");
        }
    }

    fn page_diagnostics(url: &str, status_code: u16) -> CrawlDiagnostics {
        diagnostics_from_library_page(
            "https://example.com",
            url,
            status_code,
            None,
            AntiBotTech::None,
        )
    }

    fn library_outcome(status: CrawlStatus, meta: WebsiteMetaInfo) -> LibraryOutcome {
        LibraryOutcome {
            completion: CrawlCompletion::Completed,
            stopped: false,
            status,
            meta,
            initial_html_length: 0,
            initial_should_retry: false,
            initial_anti_bot: AntiBotTech::None,
        }
    }

    #[test]
    fn should_report_a_refused_root_as_root_access_denied() {
        for root_status in [401, 403] {
            let mut diagnostics = CrawlDiagnostics {
                root_preflight_status: Some(root_status),
                ..CrawlDiagnostics::default()
            };
            apply_library_outcome(
                &mut diagnostics,
                library_outcome(CrawlStatus::Idle, WebsiteMetaInfo::None),
            );
            apply_local_filter_outcome(&mut diagnostics);

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::AccessDenied)
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some(CRAWL_ROOT_ACCESS_DENIED)
            );
            assert_eq!(diagnostics.root_preflight_status, Some(root_status));
            assert_eq!(diagnostics.http_status, None);
        }
    }

    #[test]
    fn should_report_refused_root_page_as_access_denied() {
        for status in [401, 403] {
            let mut diagnostics = CrawlDiagnostics {
                root_preflight_status: Some(status),
                pages_received: 1,
                accepted: 1,
                ..page_diagnostics("https://example.com", status)
            };
            apply_library_outcome(
                &mut diagnostics,
                library_outcome(CrawlStatus::Idle, WebsiteMetaInfo::None),
            );
            apply_local_filter_outcome(&mut diagnostics);

            assert_eq!(
                diagnostics.failure_kind,
                Some(CrawlFailureKind::AccessDenied)
            );
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some(CRAWL_ROOT_ACCESS_DENIED)
            );
            assert_eq!(diagnostics.http_status, Some(status));
        }
    }

    /// Spider's own reading of a 403 root explains more than the status
    /// alone; the generic access-denied signal must not hide it.
    #[test]
    fn should_keep_library_classification_of_a_refused_root() {
        for (status, meta, expected_kind, expected_reason) in [
            (
                CrawlStatus::Blocked,
                WebsiteMetaInfo::RequiresJavascript,
                CrawlFailureKind::JavascriptRequired,
                "library_requires_javascript",
            ),
            (
                CrawlStatus::Blocked,
                WebsiteMetaInfo::Apache403,
                CrawlFailureKind::AccessDenied,
                "library_blocked_status",
            ),
        ] {
            let mut diagnostics = CrawlDiagnostics {
                root_preflight_status: Some(403),
                pages_received: 1,
                accepted: 1,
                ..page_diagnostics("https://example.com", 403)
            };
            apply_library_outcome(&mut diagnostics, library_outcome(status, meta));
            apply_local_filter_outcome(&mut diagnostics);

            assert_eq!(diagnostics.failure_kind, Some(expected_kind));
            assert_eq!(
                diagnostics.diagnostic_reason.as_deref(),
                Some(expected_reason)
            );
        }
    }

    #[test]
    fn should_report_refused_root_without_delivered_pages_as_access_denied() {
        let mut diagnostics = CrawlDiagnostics {
            root_preflight_status: Some(403),
            ..CrawlDiagnostics::default()
        };
        apply_library_outcome(
            &mut diagnostics,
            library_outcome(CrawlStatus::Idle, WebsiteMetaInfo::None),
        );
        apply_local_filter_outcome(&mut diagnostics);

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::AccessDenied)
        );
        assert_eq!(
            diagnostics.diagnostic_reason.as_deref(),
            Some(CRAWL_ROOT_ACCESS_DENIED)
        );
    }

    #[test]
    fn should_flag_no_accepted_pages_only_without_library_signal() {
        let mut diagnostics = CrawlDiagnostics {
            pages_received: 3,
            accepted: 0,
            rejected_blacklist: 3,
            ..CrawlDiagnostics::default()
        };
        apply_local_filter_outcome(&mut diagnostics);
        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::NoAcceptedPages)
        );

        let mut rate_limited = CrawlDiagnostics {
            pages_received: 1,
            accepted: 0,
            ..CrawlDiagnostics::default()
        };
        apply_library_outcome(
            &mut rate_limited,
            library_outcome(CrawlStatus::RateLimited, WebsiteMetaInfo::None),
        );
        apply_local_filter_outcome(&mut rate_limited);
        assert_eq!(
            rate_limited.failure_kind,
            Some(CrawlFailureKind::RateLimited)
        );

        let mut empty = CrawlDiagnostics::default();
        apply_local_filter_outcome(&mut empty);
        assert_eq!(empty.failure_kind, None);

        let mut accepted = CrawlDiagnostics {
            pages_received: 2,
            accepted: 1,
            ..CrawlDiagnostics::default()
        };
        apply_local_filter_outcome(&mut accepted);
        assert_eq!(accepted.failure_kind, None);
    }

    #[test]
    fn should_fill_initial_page_fields_from_library_outcome() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_library_outcome(
            &mut diagnostics,
            LibraryOutcome {
                completion: CrawlCompletion::HardTimeoutTruncated,
                stopped: false,
                status: CrawlStatus::Blocked,
                meta: WebsiteMetaInfo::None,
                initial_html_length: 1_234,
                initial_should_retry: true,
                initial_anti_bot: AntiBotTech::DataDome,
            },
        );

        // The status comes only from an actually delivered page.
        assert_eq!(diagnostics.http_status, None);
        assert_eq!(diagnostics.initial_html_length, Some(1_234));
        assert!(diagnostics.initial_should_retry);
        assert_eq!(
            diagnostics.completion,
            CrawlCompletion::HardTimeoutTruncated
        );
        assert_eq!(diagnostics.initial_anti_bot.as_deref(), Some("DataDome"));
        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::AccessDenied)
        );
    }

    #[test]
    fn should_store_url_when_creating_crawled_page_for_product_path() {
        let page = CrawledPage::new(CrawledUrl::new(
            url::Url::parse("https://example.com/product/1").unwrap(),
        ));

        assert_eq!(page.url.to_string(), "https://example.com/product/1");
    }

    #[test]
    fn should_store_url_when_creating_crawled_page_for_non_product_path() {
        let page = CrawledPage::new(CrawledUrl::new(
            url::Url::parse("https://example.com/about").unwrap(),
        ));

        assert_eq!(page.url.to_string(), "https://example.com/about");
    }

    #[test]
    fn should_not_request_zstd_when_building_spider_headers() {
        let headers = spider_request_headers();
        let accept_encoding = headers
            .get(reqwest::header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok());

        assert_eq!(accept_encoding, Some("gzip, br, deflate"));
    }

    #[test]
    fn should_accept_redirect_from_bare_host_to_www_host() {
        let original = Url::parse("https://moeblinger.de").unwrap();
        let resolved = Url::parse("https://www.moeblinger.de/").unwrap();

        assert!(is_same_or_www_host(&original, &resolved));
    }

    #[test]
    fn should_accept_redirect_from_www_host_to_bare_host() {
        let original = Url::parse("https://www.example.com").unwrap();
        let resolved = Url::parse("https://example.com/").unwrap();

        assert!(is_same_or_www_host(&original, &resolved));
    }

    #[test]
    fn should_reject_redirect_to_other_subdomain() {
        let original = Url::parse("https://example.com").unwrap();
        let resolved = Url::parse("https://catalog.example.com/").unwrap();

        assert!(!is_same_or_www_host(&original, &resolved));
    }

    #[test]
    fn should_reject_redirect_to_other_domain() {
        let original = Url::parse("https://example.com").unwrap();
        let resolved = Url::parse("https://other.com/").unwrap();

        assert!(!is_same_or_www_host(&original, &resolved));
    }

    #[test]
    fn should_map_rate_limited_library_status() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::RateLimited,
            WebsiteMetaInfo::None,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::RateLimited)
        );
    }

    #[test]
    fn should_map_blocked_library_status_to_access_denied() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::Blocked,
            WebsiteMetaInfo::None,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::AccessDenied)
        );
    }

    #[test]
    fn should_map_javascript_required_library_metadata() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::Blocked,
            WebsiteMetaInfo::RequiresJavascript,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::JavascriptRequired)
        );
    }

    #[test]
    fn should_map_empty_library_status_to_empty_crawl() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(&mut diagnostics, CrawlStatus::Empty, WebsiteMetaInfo::None);

        assert_eq!(diagnostics.failure_kind, Some(CrawlFailureKind::EmptyCrawl));
    }

    #[test]
    fn should_map_connect_error_library_status() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::ConnectError,
            WebsiteMetaInfo::None,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::ConnectError)
        );
    }

    #[test]
    fn should_map_server_error_library_status() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::ServerError,
            WebsiteMetaInfo::None,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::ServerError)
        );
    }

    #[test]
    fn should_map_invalid_library_status_to_invalid_url() {
        let mut diagnostics = CrawlDiagnostics::default();

        apply_website_status(
            &mut diagnostics,
            CrawlStatus::Invalid,
            WebsiteMetaInfo::None,
        );

        assert_eq!(diagnostics.failure_kind, Some(CrawlFailureKind::InvalidUrl));
    }

    #[test]
    fn should_map_cloudflare_antibot_page() {
        let diagnostics = diagnostics_from_library_page(
            "https://example.com",
            "https://example.com/",
            403,
            None,
            AntiBotTech::Cloudflare,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::CloudflareChallenge)
        );
    }

    #[test]
    fn should_map_non_cloudflare_antibot_page_to_bot_protection() {
        let diagnostics = diagnostics_from_library_page(
            "https://example.com",
            "https://example.com/",
            403,
            None,
            AntiBotTech::DataDome,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::BotProtection)
        );
    }

    #[test]
    fn should_not_map_cloudflare_from_normal_page_without_library_antibot_signal() {
        let diagnostics = page_diagnostics("https://example.com/cloudflare-cdn", 200);

        assert_eq!(diagnostics.failure_kind, None);
    }

    #[test]
    fn should_ignore_antibot_vendor_detection_on_served_pages() {
        let diagnostics = diagnostics_from_library_page(
            "https://example.com",
            "https://example.com/",
            200,
            None,
            AntiBotTech::Cloudflare,
        );

        assert_eq!(diagnostics.failure_kind, None);
    }

    #[test]
    fn should_map_library_final_redirect_to_other_domain() {
        let diagnostics = diagnostics_from_library_page(
            "https://example.com",
            "https://example.com/",
            200,
            Some("https://other.com/?PHPSESSID=abc"),
            AntiBotTech::None,
        );

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::RedirectProblem)
        );
        assert_eq!(
            diagnostics.redirect_url.as_deref(),
            Some("https://other.com/")
        );
        assert_eq!(diagnostics.final_url.as_deref(), Some("https://other.com/"));
    }

    #[test]
    fn should_record_no_redirect_target_for_a_root_that_did_not_redirect() {
        for destination in [None, Some("https://example.com/")] {
            let diagnostics = diagnostics_from_library_page(
                "https://example.com",
                "https://example.com/",
                200,
                destination,
                AntiBotTech::None,
            );

            assert_eq!(diagnostics.redirect_url, None, "{destination:?}");
            assert_eq!(
                diagnostics.final_url.as_deref(),
                Some("https://example.com/"),
                "{destination:?}"
            );
        }
    }

    #[test]
    fn should_map_library_permanent_address_status_to_tls_error() {
        let diagnostics = page_diagnostics("https://example.com/", 526);

        assert_eq!(diagnostics.failure_kind, Some(CrawlFailureKind::TlsError));
    }

    #[test]
    fn should_map_library_dns_status_to_connect_error() {
        let diagnostics = page_diagnostics("https://example.com/", 525);

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::ConnectError)
        );
    }

    #[test]
    fn should_map_library_too_many_redirects_status_to_redirect_problem() {
        let diagnostics = page_diagnostics("https://example.com/", 310);

        assert_eq!(
            diagnostics.failure_kind,
            Some(CrawlFailureKind::RedirectProblem)
        );
    }
}
