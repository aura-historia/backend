use super::job::{CrawlerCronJob, record_activity};
use super::metrics::emit_pass_record;
use super::stop::CronStop;
use crate::CrawlerReviewId;
use crate::domain_move::DetectedDomainMove;
use crate::logging::{SourceLogContext, error_in_source, warn_in_source};
use crate::metrics::{CrawlerMetric, MetricRecord};
use crate::network::policy::{
    DomainFailureKind, NetworkErrorKind, UrlRetry, domain_cooldown, url_on_crawl_host,
    url_retry_after_fetch_failure,
};
use crate::network::politeness::politeness_group;
use crate::scraper::candidate_service::{
    DeclaringPage, HeldPageDirectiveWithdrawal, MassRemovalHold, PageDirectiveRefusalRun,
};
use crate::scraper::candidate_service::{
    FetchFailureRequest, IdentityConflictRequest, RedirectUrlMove, RemovalCompletion,
    SchemaReviewWait, SchemaReviewWaitRequest, ScrapeCircuitOpenRequest, ScrapeCompletion,
    ScrapeHealthSnapshot, ScraperCandidate, ScraperCandidateService, UnsettledRedirect,
    UnsettledRedirectRequest, next_scrape_failure_streak,
};
use crate::scraper::css_selector::product_schema_service::ProductListingSchemaServiceError;
use crate::scraper::duplicate_retirement::{DuplicateEvidence, DuplicateRetirement};
use crate::scraper::raw_input::{crawler_provenance, crawler_verified_removal_input};
use crate::scraper::removal_guard::{HeldBatch, MASS_REMOVAL_HELD_ERROR_KIND, MassRemoval};
use crate::scraper::same_product::SameProductEvidence;
use crate::scraper::scrape_circuit::{BatchEvidence, FailedAnswer, ScrapeCircuitDecision};
use crate::scraper::scraper_service::domain::errors::{ListingRemoval, RemovalEvidenceKind};
use crate::scraper::scraper_service::domain::product::{
    current_fetch_failure, scrape_health_for_scraper_error, with_scrape_observation,
};
use crate::scraper::scraper_service::{
    DomainFetchHealth, DomainFetchStats, FetchFailureContext, FetchFailureSource, ScrapeMode,
    ScrapeOutcome, ScrapeRequest, ScrapeTelemetry, ScrapedProduct, ScraperError, ScraperService,
};
use crate::scraper::shared_redirect::{
    other_urls_needed, shared_redirect_removal, url_keeps_redirecting_to,
};
use crate::service::activity_history::{ActivityCounts, ScrapedPageOutcome, ScrapedPages};
use crate::service::raw_capture::{
    ProductListingRawCaptureItem, ProductListingRawCaptureOutcome, ProductListingRawCaptureService,
};
use crate::spider::classification::url_metadata::{CrawlerDisposition, CrawlerUrlWriteOutcome};
use crate::spider::local_lock::{
    LocalLockManager, ShopRequestTurn, UrlLock, WorkLock, WorkLockScope,
};
use listing_source_core::ListingSourceId;
use product_listing_normalization::{
    ProductListingNormalizationInput, RawProductListingProvenance,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tracing::{Instrument, debug, error, info, warn};

mod carried_identity;
mod declared_copy;
mod identity_claims;
mod page_directive_withdrawal;
mod page_identity_change;
mod pass_summary;
mod shared_group_batches;
mod url_outcome;

use carried_identity::{CarriedIdentity, settle_carried_identity};
use identity_claims::{ClaimedIdentities, IdentityClaim};

use page_directive_withdrawal::page_directive_withdrawal;
use page_identity_change::{
    PageIdentity, PageIdentityChange, report_page_identity_change, settle_page_identity,
};
use pass_summary::{PASS_COMPLETED_EVENT, PassSummary, PassTotals};
use shared_group_batches::SharedGroupBatches;

use url_outcome::{SkipReason, UrlOutcome, log_url_outcome};

/// Retry cooldown applied to URLs whose scrape failed on schema generation, review,
/// identity-conflict or LLM-budget outcomes rather than on transport, so the next pass
/// neither re-spends LLM budget on the same ListingSource nor refetches a page that waits
/// for the reviewer.
const SCHEMA_ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(30 * 60);
/// Upper bound of the retry delay of a page that keeps waiting on the same pending
/// product-schema review. Approval and rejection release waiting pages at once; the bound
/// keeps a page whose review stays pending, for example awaiting repair, from going unchecked
/// for much longer than a reviewer's working session.
const SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY: Duration = Duration::from_secs(4 * 60 * 60);
/// Upper bound of the retry delay of a never-captured URL that keeps answering an identity
/// conflict, as for an unsettled redirect. A conflict that outlasts the first hours is a shop's
/// page or a schema rule no rescrape changes; what does change it, a schema change or the end of
/// the identity's last holder, releases the URL at once, so the bound only notices a page that
/// changed by itself.
const UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY: Duration =
    Duration::from_secs(30 * 24 * 60 * 60);
/// Upper bound of the retry delay of a captured URL in an identity conflict: the scrape interval of
/// a captured product URL. Its listing is live, so a page that shows its product again, or a
/// removal, is noticed as soon as a capture would be.
const CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY: Duration = Duration::from_secs(24 * 60 * 60);
/// The scrape interval of a product URL, after which the first scrape that ends at an unsettled
/// redirect is due again; it matches the candidate query's recency condition.
const UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Upper bound of the recheck delay of a URL that keeps redirecting to the same target nothing
/// settles. A shop that sends removed products to an error page would otherwise have every such
/// URL fetched once a day forever; the bound still notices a redirect that disappears, or a
/// target a later schema judges, within a month.
const UNSETTLED_REDIRECT_MAX_RECHECK_DELAY: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// `last_error_kind` of a URL whose schema derived another identity than the captured one.
const SOURCE_LISTING_ID_CONFLICT_ERROR_KIND: &str = "SourceListingIdConflict";
/// Every scrape completion records its URL `ACTIVE`, sold pages included.
/// `DORMANT_SOLD` is scheduled exactly like `ACTIVE`, so the scraper no longer writes
/// it; rows that hold it stay valid.
const SCRAPED_URL_DISPOSITION: CrawlerDisposition = CrawlerDisposition::Active;

/// Context for scraping one ListingSource's candidates.
struct ScrapeBatchContext {
    scraper: Arc<dyn ScraperService>,
    scraper_candidates: Arc<dyn ScraperCandidateService>,
    lock_manager: Arc<LocalLockManager>,
    command_tx: mpsc::Sender<QueuedRawCapture>,
    budget_exhausted_listing_sources: Arc<Mutex<HashSet<ListingSourceId>>>,
    listing_source_id: ListingSourceId,
    listing_source_name: String,
    /// The host the batch's ListingSource is crawled on.
    crawl_host: String,
    batch_time_budget: Duration,
    stop: CronStop,
    /// The identities the batch's first scrapes claimed for capture.
    claimed_identities: Arc<ClaimedIdentities>,
}

/// Metadata applied only after durable raw capture succeeds.
struct CandidateMeta {
    listing_source_id: listing_source_core::ListingSourceId,
    original_url: url::Url,
    effective_url: url::Url,
    hash: String,
    schema_fingerprint: String,
    raw_input_sha256: Vec<u8>,
    source_listing_id: String,
    extracted_source_listing_id: Option<String>,
    /// The page shows another identity than at its last capture under unchanged schemas, reported
    /// once the write that records it applies.
    page_identity_change: Option<Box<PageIdentityChange>>,
    title: Option<String>,
    expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
    /// The batch's claim of the identity a first scrape captures, kept once the capture is
    /// durable and released otherwise.
    identity_claim: Option<Box<IdentityClaim>>,
}

struct RawCaptureRequest {
    item: ProductListingRawCaptureItem,
    on_success: RawCaptureSuccessAction,
    on_failure: RawCaptureFailureAction,
}

enum RawCaptureSuccessAction {
    MarkScraped(CandidateMeta),
    MarkRemoved(RemovalCompletion),
}

enum RawCaptureFailureAction {
    None,
    MarkScraperFailure {
        listing_source_id: ListingSourceId,
        url: url::Url,
        expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
    },
}

impl RawCaptureRequest {
    /// What the scraped page this request captures came to: a removal, or the page's listing
    /// captured for the first time or again.
    fn page_outcome(&self) -> ScrapedPageOutcome {
        match &self.on_success {
            RawCaptureSuccessAction::MarkRemoved(_) => ScrapedPageOutcome::Removed,
            RawCaptureSuccessAction::MarkScraped(meta)
                if meta.expected_last_captured_raw_input_sha256.is_none() =>
            {
                ScrapedPageOutcome::New
            }
            RawCaptureSuccessAction::MarkScraped(_) => ScrapedPageOutcome::Changed,
        }
    }
}

impl From<(ProductListingRawCaptureItem, CandidateMeta)> for RawCaptureRequest {
    fn from((item, meta): (ProductListingRawCaptureItem, CandidateMeta)) -> Self {
        Self {
            item,
            on_success: RawCaptureSuccessAction::MarkScraped(meta),
            on_failure: RawCaptureFailureAction::None,
        }
    }
}

impl ScrapeBatchContext {
    fn source_log_context(&self) -> SourceLogContext {
        SourceLogContext {
            listing_source_id: self.listing_source_id,
            listing_source_name: self.listing_source_name.clone(),
            domain: self.crawl_host.clone(),
        }
    }
}

struct QueuedRawCapture {
    request: RawCaptureRequest,
    enqueued_at: tokio::time::Instant,
}

#[derive(Default)]
struct ScrapeCandidateOutcome {
    capture: Option<RawCaptureRequest>,
    errored: bool,
    /// The page waits on a pending product-schema review: neither a success nor a failure.
    awaited_schema_review: Option<CrawlerReviewId>,
    skipped: bool,
    /// The URL lost a process-local URL or ListingSource lock race and stays
    /// eligible for a later pass without any durable state change.
    deferred: bool,
    scrape_health: DomainFetchHealth,
    /// The HTTP answer the candidate's fetch failed with, when it failed on one.
    http_failure: Option<FailedAnswer>,
    /// The failure opened the scrape circuit: the rest of the batch stops.
    circuit_opened: bool,
    /// The scrape-health snapshot an applied scrape-circuit write left behind, which the
    /// batch carries forward as the fence for its later writes.
    persisted_scrape_health: Option<ScrapeHealthSnapshot>,
    /// The failure refuses every URL of the origin, so the rest of the batch is deferred
    /// for this reason instead of each URL recording the same failure.
    origin_deferral: Option<DeferralReason>,
    /// The error kind the failure recorded on its URL; `None` for a review wait, which is no
    /// failure.
    failure_kind: Option<String>,
    /// The scrape ran: the URL was neither deferred nor skipped before its fetch.
    scraped: bool,
    /// The scrape verified the page's removal.
    removal: Option<CandidateRemoval>,
    /// What the URL's scrape came to, where the batch counters above cannot tell it; the batch
    /// derives it from them otherwise ([`ScrapeCandidateOutcome::url_outcome`]).
    named_outcome: Option<UrlOutcome>,
    telemetry: ScrapeTelemetry,
}

impl ScrapeCandidateOutcome {
    /// What the URL's scrape came to, for its outcome log.
    fn url_outcome(&self) -> UrlOutcome {
        if let Some(outcome) = &self.named_outcome {
            return outcome.clone();
        }
        if self.errored {
            return UrlOutcome::failed(self.failure_kind.as_deref().unwrap_or("Persistence"));
        }
        if self.awaited_schema_review.is_some() {
            return UrlOutcome::AwaitingSchemaReview;
        }
        if self.capture.is_some() {
            return UrlOutcome::Captured;
        }
        UrlOutcome::Unchanged
    }
}

/// A verified removal a candidate's scrape found.
enum CandidateRemoval {
    /// The page is still removed and its removal is the URL's last capture already: only the
    /// scrape metadata was refreshed.
    Rechecked,
    /// A removal the URL's last capture does not record, which its scraper batch captures once
    /// the mass-removal guard admits it.
    New(Box<NewRemoval>),
}

/// A new verified removal waiting for its scraper batch's mass-removal guard.
struct NewRemoval {
    candidate: ScraperCandidate,
    removal: ListingRemoval,
    input: ProductListingNormalizationInput,
    raw_input_sha256: Vec<u8>,
    /// What the scrape that found the removal did, for the URL's outcome log.
    telemetry: ScrapeTelemetry,
}

/// Why URLs of a scraper batch were left for a later pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeferralReason {
    /// The crawler is stopping.
    Stopping,
    /// The batch spent its time budget.
    TimeBudget,
    /// The ListingSource's pages wait on a pending product-schema review.
    SchemaReviewPending,
    /// robots.txt of the batch's origin could not be reached.
    RobotsUnreachable,
    /// The shop's host closed the connection of its robots.txt without an answer.
    RobotsConnectionDropped,
    /// robots.txt of the batch's origin asks for a longer `Crawl-delay` than the crawler honours.
    RobotsCrawlDelayTooLong,
    /// The URL's process-local lock was held.
    UrlLock,
    /// The ListingSource's scraper lock was held.
    SourceLock,
    /// A crawl of the ListingSource had the request turn of a shop whose platform limits each
    /// shop.
    ShopRequestTurn,
    /// The pass ran the most batches of the ListingSource's shared platform or edge when it had
    /// no other candidate left.
    SharedGroupFull,
}

impl DeferralReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Stopping => "stopping",
            Self::TimeBudget => "time_budget",
            Self::SchemaReviewPending => "schema_review_pending",
            Self::RobotsUnreachable => "robots_unreachable",
            Self::RobotsConnectionDropped => "robots_connection_dropped",
            Self::RobotsCrawlDelayTooLong => "robots_crawl_delay_too_long",
            Self::UrlLock => "url_lock",
            Self::SourceLock => "source_lock",
            Self::ShopRequestTurn => "shop_request_turn",
            Self::SharedGroupFull => "shared_group_full",
        }
    }

    /// The event that logs a batch this reason stopped, one per robots.txt failure, so a query
    /// for unreachable robots.txt does not also return the shops that drop the connection.
    const fn batch_stopped_event(self) -> &'static str {
        match self {
            Self::RobotsConnectionDropped => {
                "crawler.scraper.robots_connection_dropped_batch_stopped"
            }
            Self::RobotsCrawlDelayTooLong => {
                "crawler.scraper.robots_crawl_delay_too_long_batch_stopped"
            }
            _ => "crawler.scraper.robots_unreachable_batch_stopped",
        }
    }
}

#[derive(Default)]
struct ScrapeBatchOutcome {
    succeeded: usize,
    failed: usize,
    /// URLs whose scrape ran and neither failed nor waited on a product-schema review, by what
    /// they came to, which the activity history counts. Their unchanged pages are the part of
    /// `skipped` that needed no work.
    scraped_pages: ScrapedPages,
    /// URLs whose page waits on a pending product-schema review, counted apart from `failed`.
    awaiting_schema_review: usize,
    skipped: usize,
    /// `skipped` by reason, which the pass summary reports.
    skip_reasons: BTreeMap<&'static str, usize>,
    /// URLs left for a later pass: every candidate of a batch deferred as a whole plus URLs a
    /// running batch deferred, such as one that lost a URL lock race. Counted in the same unit
    /// as `succeeded`, `failed`, `awaiting_schema_review` and `skipped`.
    deferred_urls: usize,
    /// `deferred_urls` by reason, which the pass summary reports.
    deferred_reasons: BTreeMap<&'static str, usize>,
    /// The whole scraper batch was deferred before it scraped.
    deferred: bool,
    /// URLs whose failure recorded a failure kind, by kind such as `HTTP_503`: the pass publishes
    /// their sum as `UrlFailures` and logs the kinds in its summary, so no kind is a metric
    /// dimension.
    failure_kinds: BTreeMap<String, usize>,
}

impl ScrapeBatchOutcome {
    /// A batch of `urls` candidates deferred as a whole, before it scraped any, for `reason`.
    fn deferred_batch(reason: DeferralReason, urls: usize) -> Self {
        let mut outcome = Self {
            deferred: true,
            ..Self::default()
        };
        outcome.record_deferred(reason, urls);
        outcome
    }

    /// The batch's URLs that were not deferred: those that succeeded, failed, wait on a
    /// product-schema review or were skipped.
    fn processed_urls(&self) -> usize {
        self.succeeded + self.failed + self.awaiting_schema_review + self.skipped
    }

    fn url_failures(&self) -> u64 {
        self.failure_kinds.values().sum::<usize>() as u64
    }

    fn record_deferred(&mut self, reason: DeferralReason, urls: usize) {
        self.deferred_urls += urls;
        if urls > 0 {
            *self.deferred_reasons.entry(reason.as_str()).or_default() += urls;
        }
    }

    fn record_skipped(&mut self, reason: &'static str, urls: usize) {
        self.skipped += urls;
        if urls > 0 {
            *self.skip_reasons.entry(reason).or_default() += urls;
        }
    }
}

/// What one scraper pass publishes, aggregated in process while it ran: no per-source,
/// per-domain or per-URL figure leaves the pass as a metric.
#[derive(Default)]
struct ScraperPassMetrics {
    /// Absent when the due-URL count failed, which the pass warned about.
    due_urls: Option<u64>,
    succeeded: u64,
    failed: u64,
    url_failures: u64,
    products_captured: u64,
}

impl ScraperPassMetrics {
    fn record(&self) -> MetricRecord {
        let mut record = MetricRecord::default()
            .with_value(CrawlerMetric::ScrapesSucceeded, self.succeeded)
            .with_value(CrawlerMetric::ScrapesFailed, self.failed)
            .with_value(CrawlerMetric::UrlFailures, self.url_failures)
            .with_value(CrawlerMetric::ProductsCaptured, self.products_captured);
        if let Some(due_urls) = self.due_urls {
            record = record.with_value(CrawlerMetric::ScraperDueUrls, due_urls);
        }
        record
    }
}

struct ScheduledScrapeBatchOutcome {
    listing_source_id: ListingSourceId,
    listing_source_name: String,
    domain: String,
    outcome: ScrapeBatchOutcome,
    /// How long the batch's worker ran, zero for a batch the pass deferred without running it.
    elapsed: Duration,
}

/// Captures a batch of raw observations, then updates crawler-local metadata only for durable
/// capture outcomes, and returns how many observations the ingestion queue accepted. Worker
/// normalization owns canonical ProductListing mutation.
#[tracing::instrument(
    name = "crawler_flush_raw_capture_batch",
    skip(raw_capture, scraper_candidates, batch),
    fields(batch_size = batch.len())
)]
async fn flush_batch(
    raw_capture: &Arc<dyn ProductListingRawCaptureService>,
    scraper_candidates: &Arc<dyn ScraperCandidateService>,
    batch: Vec<QueuedRawCapture>,
    queue_depth: usize,
) -> u64 {
    let batch_size = batch.len();
    let oldest_item_age_ms = batch
        .iter()
        .map(|queued| queued.enqueued_at.elapsed().as_millis())
        .max()
        .unwrap_or(0);
    let observations = batch
        .iter()
        .map(|queued| queued.request.item.clone())
        .collect();

    let capture_started_at = tokio::time::Instant::now();
    let mut outcomes = raw_capture.capture(observations).await;
    let capture_latency_ms = capture_started_at.elapsed().as_millis();
    let expected = batch.len();
    let actual = outcomes.len();

    if actual != expected {
        warn!(
            expected,
            actual,
            "Raw ProductListing capture returned an incomplete result; unmatched URLs will be retried"
        );
    }

    outcomes.truncate(expected);
    if outcomes.len() < expected {
        outcomes.resize(expected, ProductListingRawCaptureOutcome::RetryableFailure);
    }

    let persisted_count = outcomes
        .iter()
        .filter(|outcome| **outcome == ProductListingRawCaptureOutcome::Persisted)
        .count();
    let discarded_unsendable_count = outcomes
        .iter()
        .filter(|outcome| **outcome == ProductListingRawCaptureOutcome::DiscardedUnsendable)
        .count();
    let discarded_missing_source_count = outcomes
        .iter()
        .filter(|outcome| **outcome == ProductListingRawCaptureOutcome::DiscardedMissingSource)
        .count();
    let persistence_failure_count = outcomes
        .iter()
        .filter(|outcome| **outcome == ProductListingRawCaptureOutcome::RetryableFailure)
        .count();
    let mut mark_as_scraped_count = 0;
    let mut stale_completion_count = 0;
    let mut mark_as_scraped_failure_count = 0;

    for (queued, outcome) in batch.into_iter().zip(outcomes) {
        match (
            outcome,
            queued.request.on_success,
            queued.request.on_failure,
        ) {
            // An unsendable observation is terminal: completing the scrape moves the URL to its
            // next due time instead of resubmitting the same oversized page at every pass.
            (
                ProductListingRawCaptureOutcome::Persisted
                | ProductListingRawCaptureOutcome::DiscardedUnsendable,
                RawCaptureSuccessAction::MarkScraped(mut meta),
                _,
            ) => {
                let write_result = if meta.original_url == meta.effective_url {
                    scraper_candidates
                        .mark_as_scraped(ScrapeCompletion {
                            listing_source_id: meta.listing_source_id,
                            url: meta.original_url.clone(),
                            hash: meta.hash.clone(),
                            schema_fingerprint: meta.schema_fingerprint.clone(),
                            raw_input_sha256: meta.raw_input_sha256.clone(),
                            source_listing_id: meta.source_listing_id.clone(),
                            extracted_source_listing_id: meta.extracted_source_listing_id.clone(),
                            page_identity_changed: meta.page_identity_change.is_some(),
                            title: meta.title.clone(),
                            disposition: SCRAPED_URL_DISPOSITION,
                            expected_last_captured_raw_input_sha256: meta
                                .expected_last_captured_raw_input_sha256
                                .clone(),
                        })
                        .await
                } else {
                    scraper_candidates
                        .move_redirected_url(RedirectUrlMove {
                            listing_source_id: meta.listing_source_id,
                            original_url: meta.original_url.clone(),
                            effective_url: meta.effective_url.clone(),
                            hash: meta.hash.clone(),
                            schema_fingerprint: meta.schema_fingerprint.clone(),
                            raw_input_sha256: meta.raw_input_sha256.clone(),
                            source_listing_id: meta.source_listing_id.clone(),
                            extracted_source_listing_id: meta.extracted_source_listing_id.clone(),
                            title: meta.title.clone(),
                            disposition: SCRAPED_URL_DISPOSITION,
                            expected_last_captured_raw_input_sha256: meta
                                .expected_last_captured_raw_input_sha256
                                .clone(),
                        })
                        .await
                };
                report_page_identity_change(meta.page_identity_change.as_deref(), &write_result);
                if matches!(write_result, Ok(CrawlerUrlWriteOutcome::Applied))
                    && let Some(claim) = meta.identity_claim.take()
                {
                    claim.keep();
                }
                match write_result {
                    Ok(CrawlerUrlWriteOutcome::Applied) => {
                        mark_as_scraped_count += 1;
                    }
                    Ok(CrawlerUrlWriteOutcome::NoopStale) => {
                        stale_completion_count += 1;
                        debug!(
                            listing_source_id = %meta.listing_source_id,
                            url = %meta.original_url,
                            crawler_url_write_outcome = "stale_noop",
                            "Skipped stale crawler scrape completion after durable raw capture"
                        );
                    }
                    Err(error) => {
                        mark_as_scraped_failure_count += 1;
                        warn!(listing_source_id = %meta.listing_source_id, error = %error, url = %meta.original_url, "Failed to mark product as scraped after raw capture");
                    }
                }
            }
            (
                ProductListingRawCaptureOutcome::Persisted
                | ProductListingRawCaptureOutcome::DiscardedUnsendable,
                RawCaptureSuccessAction::MarkRemoved(completion),
                _,
            ) => match scraper_candidates.mark_removed(&completion).await {
                Ok(CrawlerUrlWriteOutcome::Applied) => {
                    mark_as_scraped_count += 1;
                }
                Ok(CrawlerUrlWriteOutcome::NoopStale) => {
                    stale_completion_count += 1;
                    debug!(
                        listing_source_id = %completion.listing_source_id,
                        url = %completion.url,
                        crawler_url_write_outcome = "stale_noop",
                        "Skipped stale crawler removal completion after durable raw capture"
                    );
                }
                Err(error) => {
                    mark_as_scraped_failure_count += 1;
                    warn!(error = %error, listing_source_id = %completion.listing_source_id, url = %completion.url, "Raw removal capture committed but crawler scrape metadata update failed");
                }
            },
            (
                ProductListingRawCaptureOutcome::RetryableFailure,
                _,
                RawCaptureFailureAction::MarkScraperFailure {
                    listing_source_id,
                    url,
                    expected_last_captured_raw_input_sha256,
                },
            ) => match scraper_candidates
                .mark_scraper_failure(
                    &listing_source_id,
                    &url,
                    "RawCaptureFailed",
                    "verified removal raw capture did not commit",
                    expected_last_captured_raw_input_sha256.as_deref(),
                )
                .await
            {
                Ok(CrawlerUrlWriteOutcome::Applied) => {}
                Ok(CrawlerUrlWriteOutcome::NoopStale) => {
                    debug!(
                        listing_source_id = %listing_source_id,
                        url = %url,
                        crawler_url_write_outcome = "stale_noop",
                        "Skipped stale crawler raw-capture failure metadata"
                    );
                }
                Err(error) => {
                    warn!(
                        error = %error,
                        listing_source_id = %listing_source_id,
                        url = %url,
                        "Failed to persist raw-capture failure metadata"
                    );
                }
            },
            (
                ProductListingRawCaptureOutcome::RetryableFailure,
                _,
                RawCaptureFailureAction::None,
            ) => {}
            (ProductListingRawCaptureOutcome::DiscardedMissingSource, _, _) => {
                debug!(
                    outcome = "discarded_missing_source",
                    "Discarded crawler raw-capture completion without marking it persisted"
                );
            }
        }
    }

    macro_rules! log_batch {
        ($level:expr) => {
            tracing::event!(
                $level,
                event = "crawler.raw_capture.batch",
                batch_size,
                queue_depth,
                oldest_item_age_ms,
                capture_latency_ms,
                persisted_count,
                discarded_unsendable_count,
                discarded_missing_source_count,
                persistence_failure_count,
                mark_as_scraped_count,
                stale_completion_count,
                mark_as_scraped_failure_count,
                "Crawler raw capture batch complete"
            )
        };
    }
    // A batch that persisted nothing and lost nothing is a heartbeat: INFO carries only batches
    // that changed or lost something.
    let changed_or_lost = persisted_count
        + discarded_unsendable_count
        + discarded_missing_source_count
        + persistence_failure_count
        + stale_completion_count
        + mark_as_scraped_failure_count;
    if changed_or_lost == 0 {
        log_batch!(tracing::Level::DEBUG);
    } else {
        log_batch!(tracing::Level::INFO);
    }
    persisted_count as u64
}

#[allow(clippy::result_large_err)]
async fn enqueue_raw_capture(
    command_tx: &mpsc::Sender<QueuedRawCapture>,
    request: impl Into<RawCaptureRequest>,
) -> Result<Duration, mpsc::error::SendError<QueuedRawCapture>> {
    let queued = QueuedRawCapture {
        request: request.into(),
        enqueued_at: tokio::time::Instant::now(),
    };
    let wait_started_at = tokio::time::Instant::now();

    command_tx.send(queued).await?;

    Ok(wait_started_at.elapsed())
}

/// Records a verified removal of `candidate`. A recheck of a page that is still removed finds
/// the raw delete it would capture already recorded as the URL's last capture and refreshes only
/// the crawler scrape metadata, as an unchanged product page does. Any other removal is new and
/// waits for its batch's mass-removal guard ([`settle_new_removals`]) before it is captured.
#[tracing::instrument(
    name = "crawler_scrape_candidate",
    skip(candidate, ctx),
    fields(
        listing_source_id = %candidate.listing_source_id,
        url = %candidate.url
    )
)]
async fn handle_verified_removal(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    removal: ListingRemoval,
) -> ScrapeCandidateOutcome {
    let Some((input, raw_input_sha256)) = verified_removal_input(candidate) else {
        return errored_outcome("RemovalInput");
    };
    if candidate.last_captured_raw_input_sha256.as_deref() == Some(raw_input_sha256.as_slice()) {
        let refreshed = refresh_repeated_removal(candidate, ctx, &raw_input_sha256, &removal).await;
        return ScrapeCandidateOutcome {
            removal: Some(CandidateRemoval::Rechecked),
            named_outcome: refreshed.named_outcome.clone(),
            ..refreshed
        };
    }
    ScrapeCandidateOutcome {
        removal: Some(CandidateRemoval::New(Box::new(NewRemoval {
            candidate: candidate.clone(),
            removal,
            input,
            raw_input_sha256,
            telemetry: ScrapeTelemetry::default(),
        }))),
        ..Default::default()
    }
}

/// Queues the raw delete of a removal the URL's last capture does not record yet, after
/// forgetting that capture, and logs the evidence it is captured on.
#[tracing::instrument(
    name = "crawler_scrape_candidate",
    skip(ctx, new_removal),
    fields(
        listing_source_id = %new_removal.candidate.listing_source_id,
        url = %new_removal.candidate.url
    )
)]
async fn capture_new_removal(
    ctx: &ScrapeBatchContext,
    new_removal: NewRemoval,
) -> ScrapeCandidateOutcome {
    let NewRemoval {
        candidate,
        removal,
        input,
        raw_input_sha256,
        telemetry: _,
    } = new_removal;
    let candidate = &candidate;
    let provenance = match crawler_provenance(None, None) {
        Ok(provenance) => provenance,
        Err(error) => {
            warn!(error = %error, listing_source_id = %candidate.listing_source_id, "Failed to build verified-removal provenance");
            return errored_outcome("RemovalProvenance");
        }
    };
    match ctx
        .scraper_candidates
        .forget_capture_before_removal(
            &candidate.listing_source_id,
            &candidate.url,
            candidate.last_captured_raw_input_sha256.as_deref(),
        )
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => {
            debug!(
                crawler_url_write_outcome = "stale_noop",
                "Skipped verified removal of a URL another writer changed"
            );
            return skipped_outcome(SkipReason::StaleWrite);
        }
        Err(error) => {
            warn_in_source!(error = %error, "Failed to forget the last capture before a verified removal");
            return errored_outcome("RemovalCapturePreparation");
        }
    }

    log_verified_removal(candidate, &removal);
    let named_outcome = Some(UrlOutcome::removed(&removal));
    ScrapeCandidateOutcome {
        named_outcome,
        capture: Some(removal_capture_request(
            candidate,
            input,
            provenance,
            raw_input_sha256,
            removal,
        )),
        ..Default::default()
    }
}

/// Logs a removal about to be captured with what showed it, so every listing the crawler
/// withdraws can be traced to its evidence.
fn log_verified_removal(candidate: &ScraperCandidate, removal: &ListingRemoval) {
    let evidence = &removal.evidence;
    debug!(
        event = "crawler.scraper.verified_removal",
        listing_source_id = %candidate.listing_source_id,
        listing_source_name = %candidate.listing_source_name,
        domain = %candidate.crawl_host,
        url = %candidate.url,
        evidence = evidence.kind.as_str(),
        status = evidence.status,
        final_url = evidence.final_url.as_ref().map(url::Url::as_str),
        removed_page_templates = removal.removed_by_templates.len(),
        details = %removal.details,
        "Capturing a verified removal"
    );
}

async fn refresh_repeated_removal(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    raw_input_sha256: &[u8],
    removal: &ListingRemoval,
) -> ScrapeCandidateOutcome {
    match ctx
        .scraper_candidates
        .mark_removed(&RemovalCompletion {
            listing_source_id: candidate.listing_source_id,
            url: candidate.url.clone(),
            raw_input_sha256: raw_input_sha256.to_vec(),
            expected_last_captured_raw_input_sha256: Some(raw_input_sha256.to_vec()),
            removed_by_templates: removal.removed_by_templates.clone(),
            removed_by_redirect_target: removal.removed_by_redirect_target().cloned(),
            retired_as_duplicate: removal.retired_as_duplicate.clone(),
        })
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => unchanged_page_outcome(),
        Ok(CrawlerUrlWriteOutcome::NoopStale) => {
            debug!(
                crawler_url_write_outcome = "stale_noop",
                "Skipped stale crawler completion of a repeated removal"
            );
            skipped_outcome(SkipReason::StaleWrite)
        }
        Err(error) => {
            warn_in_source!(error = %error, "Failed to persist repeated removal scrape metadata");
            errored_outcome("RemovalPersistence")
        }
    }
}

/// The raw delete a verified removal of `candidate` captures, with its raw-input hash.
fn verified_removal_input(
    candidate: &ScraperCandidate,
) -> Option<(ProductListingNormalizationInput, Vec<u8>)> {
    let input = match crawler_verified_removal_input(&candidate.url) {
        Ok(input) => input,
        Err(error) => {
            warn!(error = %error, listing_source_id = %candidate.listing_source_id, "Failed to build verified-removal raw input");
            return None;
        }
    };
    match input.hash() {
        Ok(hash) => {
            let raw_input_sha256 = hash.as_bytes().to_vec();
            Some((input, raw_input_sha256))
        }
        Err(error) => {
            warn!(error = %error, listing_source_id = %candidate.listing_source_id, "Failed to hash verified-removal raw input");
            None
        }
    }
}

/// The capture of a verified removal, queued after
/// [`forget_capture_before_removal`](ScraperCandidateService::forget_capture_before_removal) left
/// the URL without a captured raw input, which is the fence of its completion writes.
fn removal_capture_request(
    candidate: &ScraperCandidate,
    input: ProductListingNormalizationInput,
    provenance: RawProductListingProvenance,
    raw_input_sha256: Vec<u8>,
    removal: ListingRemoval,
) -> RawCaptureRequest {
    let removed_by_redirect_target = removal.removed_by_redirect_target().cloned();
    RawCaptureRequest {
        item: ProductListingRawCaptureItem::crawler(
            candidate.listing_source_id,
            &candidate.source_record_key,
            input,
            provenance,
        ),
        on_success: RawCaptureSuccessAction::MarkRemoved(RemovalCompletion {
            listing_source_id: candidate.listing_source_id,
            url: candidate.url.clone(),
            raw_input_sha256,
            expected_last_captured_raw_input_sha256: None,
            removed_by_templates: removal.removed_by_templates,
            removed_by_redirect_target,
            retired_as_duplicate: removal.retired_as_duplicate,
        }),
        on_failure: RawCaptureFailureAction::MarkScraperFailure {
            listing_source_id: candidate.listing_source_id,
            url: candidate.url.clone(),
            expected_last_captured_raw_input_sha256: None,
        },
    }
}

async fn scrape_candidate_in_batch(
    candidate: ScraperCandidate,
    ctx: &ScrapeBatchContext,
    evidence: &BatchEvidence,
) -> ScrapeCandidateOutcome {
    if should_skip_candidate(&candidate, ctx).await {
        return skipped_outcome(SkipReason::LlmBudgetExhausted);
    }

    let Some(_lock) = UrlLock::try_acquire(&ctx.lock_manager, &candidate.url) else {
        debug!("Deferring URL - URL lock is currently held");
        return deferred_outcome();
    };

    let scrape_outcome = run_candidate_scrape(&candidate, ctx).await;
    let telemetry = scrape_outcome.telemetry.clone();
    let scrape_health = scrape_outcome.scrape_health.clone();
    let fetch_failure = scrape_outcome.fetch_failure;
    let mut outcome = match scrape_outcome.result {
        Ok(Some(scraped)) => handle_successful_scrape(&candidate, ctx, scraped).await,
        Ok(None) => unchanged_page_outcome(),
        Err(ScraperError::ProductListingRemoved(removal)) => {
            handle_verified_removal(&candidate, ctx, *removal).await
        }
        Err(ScraperError::RedirectToKnownProduct { destination, .. }) => {
            retire_duplicate_of_known_destination(&candidate, ctx, &destination).await
        }
        Err(error) => match error.unsettled_redirect_destination().cloned() {
            Some(destination) => {
                let redirect =
                    UnsettledRedirect::after(candidate.unsettled_redirect.as_ref(), destination);
                match shared_redirect_target_removal(&candidate, ctx, &error, &redirect).await {
                    Some(removal) => handle_verified_removal(&candidate, ctx, removal).await,
                    None => record_unsettled_redirect(&candidate, ctx, &error, redirect).await,
                }
            }
            None => {
                match page_directive_withdrawal(&candidate, &error, time::OffsetDateTime::now_utc())
                {
                    Some(removal) => handle_verified_removal(&candidate, ctx, removal).await,
                    None => {
                        handle_scrape_error(
                            &candidate,
                            ctx,
                            error,
                            fetch_failure,
                            scrape_health.clone(),
                            evidence,
                        )
                        .await
                    }
                }
            }
        },
    };
    if matches!(outcome.scrape_health, DomainFetchHealth::NotObserved) {
        outcome.scrape_health = scrape_health;
    }
    outcome.scraped = true;
    // A new removal is logged once the mass-removal guard has judged it.
    if let Some(CandidateRemoval::New(removal)) = &mut outcome.removal {
        removal.telemetry = telemetry.clone();
    } else {
        log_url_outcome(
            &ctx.source_log_context(),
            &candidate,
            &outcome.url_outcome(),
            &telemetry,
        );
    }
    outcome.telemetry = telemetry;
    outcome
}

fn skipped_outcome(reason: SkipReason) -> ScrapeCandidateOutcome {
    ScrapeCandidateOutcome {
        skipped: true,
        named_outcome: Some(UrlOutcome::Skipped(reason)),
        ..Default::default()
    }
}

/// A page whose fingerprints match its last scrape: nothing to capture, counted as skipped.
fn unchanged_page_outcome() -> ScrapeCandidateOutcome {
    ScrapeCandidateOutcome {
        skipped: true,
        named_outcome: Some(UrlOutcome::Unchanged),
        ..Default::default()
    }
}

fn errored_outcome(kind: &'static str) -> ScrapeCandidateOutcome {
    ScrapeCandidateOutcome {
        errored: true,
        named_outcome: Some(UrlOutcome::failed(kind)),
        ..Default::default()
    }
}

fn deferred_outcome() -> ScrapeCandidateOutcome {
    ScrapeCandidateOutcome {
        deferred: true,
        ..Default::default()
    }
}

async fn should_skip_candidate(candidate: &ScraperCandidate, ctx: &ScrapeBatchContext) -> bool {
    let exhausted = ctx.budget_exhausted_listing_sources.lock().await;
    if exhausted.contains(&candidate.listing_source_id) {
        debug!("Skipping URL — ListingSource LLM budget already exhausted in this batch");
        return true;
    }
    false
}

fn scrape_request(candidate: &ScraperCandidate, mode: ScrapeMode) -> ScrapeRequest {
    ScrapeRequest {
        listing_source_id: candidate.listing_source_id,
        url: candidate.url.clone(),
        crawl_host: candidate.crawl_host.clone(),
        source_record_key: candidate.source_record_key.clone(),
        last_source_listing_id: candidate.last_source_listing_id.clone(),
        product_url_pattern: candidate.url_pattern.clone(),
        last_scraped_hash: candidate.last_scraped_hash.clone(),
        last_scraped_schema_fingerprint: candidate.last_scraped_schema_fingerprint.clone(),
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
        mode,
    }
}

async fn run_candidate_scrape(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
) -> ScrapeOutcome {
    let mode = if candidate.is_circuit_probe {
        ScrapeMode::CircuitProbe
    } else {
        ScrapeMode::Normal
    };
    let (mut outcome, observed_scrape_health) = with_scrape_observation(
        ctx.source_log_context()
            .scope(ctx.scraper.scrape(scrape_request(candidate, mode))),
    )
    .await;
    if outcome.fetch_failure.is_none() {
        outcome.fetch_failure = current_fetch_failure();
    }
    if mode != ScrapeMode::CircuitProbe
        && matches!(outcome.scrape_health, DomainFetchHealth::NotObserved)
    {
        outcome.scrape_health = observed_scrape_health.unwrap_or_else(|| match &outcome.result {
            Ok(_) => DomainFetchHealth::Responsive,
            Err(error) => scrape_health_for_scraper_error(error),
        });
    }
    outcome
}

/// Retires a URL that redirects to a product URL its ListingSource already stores: the
/// destination is the page's canonical URL and is scraped under its own row, so the URL is
/// recorded `DUPLICATE` and never selected again instead of being fetched and skipped on every
/// pass. Nothing is captured for it: the product's listing is captured from its destination.
async fn retire_duplicate_of_known_destination(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    destination: &url::Url,
) -> ScrapeCandidateOutcome {
    let retirement = DuplicateRetirement {
        duplicate_of: destination.clone(),
        evidence: DuplicateEvidence::RedirectDestination,
    };
    match retire_as_duplicate(candidate, ctx, &retirement).await {
        Ok(write_outcome) => {
            debug!(
                event = "crawler.product_url_retired_duplicate_of_known_destination",
                listing_source_id = %candidate.listing_source_id,
                old_url = %candidate.url,
                new_url = %destination,
                crawler_url_write_outcome = ?write_outcome,
                "Retired a product URL that redirects to a product URL its ListingSource already stores"
            );
            skipped_outcome(SkipReason::DuplicateUrl)
        }
        Err(error) => {
            warn!(
                error = %error,
                listing_source_id = %candidate.listing_source_id,
                url = %candidate.url,
                "Failed to retire a product URL that redirects to a known destination"
            );
            errored_outcome("DuplicateRetirement")
        }
    }
}

/// Retires a URL whose page derives a `source_listing_id` another product URL of its
/// ListingSource already carries, as the shop's spelling of the same product (for example
/// another category or sort parameter). The row that carries the identity keeps its scrape state
/// and is the one captured; nothing is captured for this URL
/// (`docs/crawler/networking.md#duplicate-source-listing-ids`). The retirement records the
/// carrier and the `evidence` of one product.
async fn retire_duplicate_of_known_identity(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    source_listing_id: &str,
    carrier: &url::Url,
    evidence: SameProductEvidence,
) -> ScrapeCandidateOutcome {
    let retirement = DuplicateRetirement {
        duplicate_of: carrier.clone(),
        evidence: DuplicateEvidence::SameProduct(evidence),
    };
    match retire_as_duplicate(candidate, ctx, &retirement).await {
        Ok(write_outcome) => {
            debug!(
                event = "crawler.product_url_retired_duplicate_of_known_identity",
                listing_source_id = %candidate.listing_source_id,
                old_url = %candidate.url,
                new_url = %carrier,
                source_listing_id = %source_listing_id,
                duplicate_evidence = retirement.evidence.as_str(),
                crawler_url_write_outcome = ?write_outcome,
                "Retired a product URL whose source listing id another product URL of its ListingSource already carries"
            );
            skipped_outcome(SkipReason::DuplicateUrl)
        }
        Err(error) => {
            warn!(
                error = %error,
                listing_source_id = %candidate.listing_source_id,
                url = %candidate.url,
                "Failed to retire a product URL whose source listing id is already carried"
            );
            errored_outcome("DuplicateRetirement")
        }
    }
}

async fn retire_as_duplicate(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    retirement: &DuplicateRetirement,
) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
    ctx.scraper_candidates
        .retire_as_duplicate(
            &candidate.listing_source_id,
            &candidate.url,
            retirement,
            candidate.last_captured_raw_input_sha256.as_deref(),
        )
        .await
}

/// Records a scrape that ended at a redirect nothing settles: the URL keeps its listing, neither
/// retired nor removed, and is checked again after a delay that doubles with each consecutive
/// scrape ending at the same target, from its normal scrape interval up to
/// [`UNSETTLED_REDIRECT_MAX_RECHECK_DELAY`]. Only the first scrape of such a streak warns; the
/// pass summary counts the rest per ListingSource
/// (`docs/crawler/networking.md#redirect-removal-evidence`).
async fn record_unsettled_redirect(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error: &ScraperError,
    redirect: UnsettledRedirect,
) -> ScrapeCandidateOutcome {
    let recheck_delay = unsettled_redirect_recheck_delay(redirect.streak);
    if redirect.is_first() {
        warn!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            reason = %error,
            "Leaving a redirected product URL until its next scrape"
        );
    } else {
        debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            reason = %error,
            unsettled_redirect_streak = redirect.streak,
            recheck_delay_hours = recheck_delay.as_secs() / 3600,
            "Leaving a product URL that keeps redirecting to the same unsettled target"
        );
    }
    persist_unsettled_redirect(
        candidate,
        ctx,
        scraper_error_kind(error),
        &error.to_string(),
        redirect,
        recheck_delay,
    )
    .await;
    skipped_outcome(SkipReason::UnsettledRedirect)
}

/// Records the scrape of `candidate` as scraped without a capture with the outcome and the
/// unsettled redirect it ended at, due again after `recheck_delay`.
async fn persist_unsettled_redirect(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    outcome_kind: &str,
    outcome_message: &str,
    redirect: UnsettledRedirect,
    recheck_delay: Duration,
) {
    let request = UnsettledRedirectRequest {
        listing_source_id: candidate.listing_source_id,
        url: candidate.url.clone(),
        outcome_kind: outcome_kind.to_owned(),
        outcome_message: outcome_message.to_owned(),
        redirect,
        next_retry_at: time::OffsetDateTime::now_utc()
            + time::Duration::seconds(recheck_delay.as_secs() as i64),
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
    };
    match ctx
        .scraper_candidates
        .mark_unsettled_redirect(request)
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler unsettled-redirect outcome"
        ),
        Err(error) => warn_in_source!(
            error = %error,
            url = %candidate.url,
            "Failed to persist crawler unsettled-redirect outcome"
        ),
    }
}

/// The removal a redirect outside the product URL pattern that no cached schema judges shows when
/// the URL keeps redirecting to a page many product URLs of its ListingSource share
/// (`docs/crawler/networking.md#redirect-removal-evidence`). `None` for any other unsettled
/// redirect, and whenever the other URLs cannot be counted: the rule fails closed.
async fn shared_redirect_target_removal(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error: &ScraperError,
    redirect: &UnsettledRedirect,
) -> Option<ListingRemoval> {
    let removed_by_redirect_target = candidate.removed_by_redirect_target.as_ref();
    if !matches!(error, ScraperError::RedirectTargetUnverified { .. })
        || !url_keeps_redirecting_to(redirect, removed_by_redirect_target)
    {
        return None;
    }
    let other_urls = match ctx
        .scraper_candidates
        .count_urls_at_redirect_target(
            &candidate.listing_source_id,
            &redirect.destination,
            &candidate.url,
            other_urls_needed(),
        )
        .await
    {
        Ok(other_urls) => other_urls,
        Err(error) => {
            warn_in_source!(
                error = %error,
                url = %candidate.url,
                "Failed to count the product URLs at a redirect target; leaving the URL unsettled"
            );
            return None;
        }
    };
    shared_redirect_removal(
        &candidate.url,
        redirect,
        removed_by_redirect_target,
        other_urls,
    )
}

/// The scrape interval doubled for each earlier consecutive scrape that ended at the same
/// unsettled redirect, capped at [`UNSETTLED_REDIRECT_MAX_RECHECK_DELAY`].
fn unsettled_redirect_recheck_delay(streak: u32) -> Duration {
    doubling_delay(
        UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY,
        streak,
        UNSETTLED_REDIRECT_MAX_RECHECK_DELAY,
    )
}

/// `first` doubled for each outcome of a run before its `streak`-th, capped at `max`.
fn doubling_delay(first: Duration, streak: u32, max: Duration) -> Duration {
    2_u32
        .checked_pow(streak.saturating_sub(1))
        .and_then(|factor| first.checked_mul(factor))
        .map_or(max, |delay| delay.min(max))
}

async fn handle_successful_scrape(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    scraped: ScrapedProduct,
) -> ScrapeCandidateOutcome {
    let url_moved = candidate.url != scraped.effective_url;
    if let Some(captured_identity) = candidate
        .last_source_listing_id
        .as_deref()
        .filter(|identity| *identity != scraped.source_listing_id)
    {
        return reject_identity_conflict(candidate, ctx, captured_identity, &scraped).await;
    }
    let identity_claim = match settle_carried_identity(candidate, ctx, &scraped).await {
        CarriedIdentity::Capture(claim) => claim,
        CarriedIdentity::Settled(outcome) => return *outcome,
    };
    let page_identity_change = match settle_page_identity(candidate, ctx, &scraped).await {
        PageIdentity::Capture(change) => change,
        PageIdentity::Parked(outcome) => return *outcome,
    };
    let provenance = match crawler_provenance(
        Some(scraped.hash.as_str()),
        Some(scraped.schema_fingerprint.as_str()),
    ) {
        Ok(provenance) => provenance,
        Err(error) => {
            warn!(error = %error, listing_source_id = %candidate.listing_source_id, "Failed to build crawler raw-capture provenance");
            return errored_outcome("RawCaptureProvenance");
        }
    };
    let meta = CandidateMeta {
        listing_source_id: candidate.listing_source_id,
        original_url: candidate.url.clone(),
        effective_url: scraped.effective_url.clone(),
        hash: scraped.hash,
        schema_fingerprint: scraped.schema_fingerprint,
        raw_input_sha256: scraped.raw_input_sha256,
        source_listing_id: scraped.source_listing_id,
        extracted_source_listing_id: scraped.extracted_source_listing_id,
        page_identity_change,
        title: scraped.title,
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
        identity_claim: identity_claim.map(Box::new),
    };

    if !url_moved
        && candidate.last_captured_raw_input_sha256.as_deref()
            == Some(meta.raw_input_sha256.as_slice())
    {
        let write_result = ctx
            .scraper_candidates
            .mark_as_scraped(ScrapeCompletion {
                listing_source_id: meta.listing_source_id,
                url: meta.original_url.clone(),
                hash: meta.hash.clone(),
                schema_fingerprint: meta.schema_fingerprint.clone(),
                raw_input_sha256: meta.raw_input_sha256.clone(),
                source_listing_id: meta.source_listing_id.clone(),
                extracted_source_listing_id: meta.extracted_source_listing_id.clone(),
                page_identity_changed: meta.page_identity_change.is_some(),
                title: meta.title.clone(),
                disposition: SCRAPED_URL_DISPOSITION,
                expected_last_captured_raw_input_sha256: meta
                    .expected_last_captured_raw_input_sha256
                    .clone(),
            })
            .await;
        report_page_identity_change(meta.page_identity_change.as_deref(), &write_result);
        return match write_result {
            Ok(CrawlerUrlWriteOutcome::Applied) => {
                if let Some(claim) = meta.identity_claim {
                    claim.keep();
                }
                unchanged_page_outcome()
            }
            Ok(CrawlerUrlWriteOutcome::NoopStale) => {
                debug!(
                    listing_source_id = %meta.listing_source_id,
                    url = %meta.original_url,
                    crawler_url_write_outcome = "stale_noop",
                    "Skipped stale active crawler scrape completion"
                );
                skipped_outcome(SkipReason::StaleWrite)
            }
            Err(error) => {
                warn_in_source!(error = %error, url = %meta.original_url, "Failed to persist unchanged raw scrape metadata");
                errored_outcome("UnchangedPersistence")
            }
        };
    }

    ScrapeCandidateOutcome {
        capture: Some(RawCaptureRequest {
            item: ProductListingRawCaptureItem::crawler(
                candidate.listing_source_id,
                &candidate.source_record_key,
                scraped.raw_input,
                provenance,
            )
            .acquired_at(scraped.acquired_at),
            on_success: RawCaptureSuccessAction::MarkScraped(meta),
            on_failure: RawCaptureFailureAction::None,
        }),
        ..Default::default()
    }
}

/// A page a redirect took to another page whose schema derives another identity than the one the
/// URL's listing was captured under is not captured: the redirect may lead to another product,
/// whose identity would start a second listing (`persist_identity_conflict`).
async fn reject_identity_conflict(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured_identity: &str,
    scraped: &ScrapedProduct,
) -> ScrapeCandidateOutcome {
    warn!(
        event = "crawler.product_url_move_rejected_identity_conflict",
        listing_source_id = %candidate.listing_source_id,
        listing_source_name = %candidate.listing_source_name,
        domain = %candidate.crawl_host,
        url = %candidate.url,
        captured_identity = %captured_identity,
        source_identity = %scraped.source_listing_id,
        "Rejecting scrape because crawler identity changed"
    );
    let error_message = format!(
        "extracted source listing id `{}` differs from the captured `{captured_identity}`",
        scraped.source_listing_id
    );
    persist_identity_conflict(candidate, ctx, None, &error_message).await
}

/// Records an identity conflict (`SourceListingIdConflict`) instead of a capture: a redirected
/// page with another identity, or a page that shows another known product
/// (`carried_identity`), which records the `carried_identity` the page showed. The conflict is a
/// schema outcome a human resolves, so the URL keeps it with a retry delay that grows with each
/// conflict in a row instead of being refetched on every scheduler pass; a change of the
/// ListingSource's product schemas releases it at once, and so does the end of the last carrier
/// of `carried_identity` (`docs/crawler/scheduling-and-retries.md#identity-conflicts`).
async fn persist_identity_conflict(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    carried_identity: Option<&str>,
    error_message: &str,
) -> ScrapeCandidateOutcome {
    let request = IdentityConflictRequest {
        url_failure: schema_retry_failure(
            candidate,
            SOURCE_LISTING_ID_CONFLICT_ERROR_KIND,
            error_message,
            identity_conflict_retry_delay(candidate),
        ),
        carried_identity: carried_identity.map(str::to_owned),
    };
    let written = ctx
        .scraper_candidates
        .mark_identity_conflict(&request)
        .await;
    log_url_failure_write(&candidate.url, written);
    ScrapeCandidateOutcome {
        errored: true,
        failure_kind: Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND.to_owned()),
        ..Default::default()
    }
}

struct HttpFailure {
    url: url::Url,
    kind: NetworkErrorKind,
    status_code: Option<u16>,
    retry_after: Option<Duration>,
    /// Where the URL, on its ListingSource's crawl host, redirected to another host, when that
    /// refused the fetch. A redirect onto the crawl host leads to the shop's own pages, and one
    /// from a URL left on a host the source moved away from shows what became of that host, so
    /// neither shows a move away from the crawl host.
    redirect_off_host: Option<url::Url>,
    expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
    fetch_stats: Option<DomainFetchStats>,
}

impl HttpFailure {
    /// The answer the fetch failed with, as the scrape circuit's trip rules read it: an
    /// off-host redirect by its target, any other failure by its status.
    fn answer(&self, status_code: Option<u16>) -> Option<FailedAnswer> {
        match &self.redirect_off_host {
            Some(target) => FailedAnswer::redirect_off_host(&self.url, target),
            None => FailedAnswer::of(self.kind, status_code),
        }
    }
}

fn http_failure(
    candidate: &ScraperCandidate,
    error: &ScraperError,
    context: Option<FetchFailureContext>,
) -> Option<HttpFailure> {
    let (error_kind, error_status_code, error_retry_after) = match error {
        ScraperError::HttpError { kind, .. } => (*kind, None, None),
        ScraperError::HttpErrorWithMetadata(metadata) => {
            (metadata.kind, metadata.status_code, metadata.retry_after)
        }
        ScraperError::RedirectOffHost { .. } => (NetworkErrorKind::UnsafeTarget, None, None),
        _ => return None,
    };
    let redirect_off_host = match error {
        ScraperError::RedirectOffHost { url, target, .. }
            if url_on_crawl_host(url, &candidate.crawl_host)
                && !url_on_crawl_host(target, &candidate.crawl_host) =>
        {
            Some(target.as_ref().clone())
        }
        _ => None,
    };
    let context = context.unwrap_or(FetchFailureContext {
        url: candidate.url.clone(),
        kind: error_kind,
        status_code: error_status_code,
        retry_after: error_retry_after,
        source: FetchFailureSource::Primary,
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
        fetch_stats: None,
    });
    Some(HttpFailure {
        url: context.url,
        kind: context.kind,
        status_code: context.status_code.or(error_status_code),
        retry_after: context.retry_after.or(error_retry_after),
        redirect_off_host,
        expected_last_captured_raw_input_sha256: context.expected_last_captured_raw_input_sha256,
        fetch_stats: context.fetch_stats,
    })
}

async fn handle_scrape_error(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error: ScraperError,
    fetch_failure: Option<FetchFailureContext>,
    scrape_health: DomainFetchHealth,
    evidence: &BatchEvidence,
) -> ScrapeCandidateOutcome {
    let error_message = error.to_string();
    let record = if let Some(failure) = http_failure(candidate, &error, fetch_failure) {
        persist_http_failure(candidate, ctx, &error_message, failure, evidence).await
    } else {
        persist_non_http_failure(candidate, ctx, &error, &error_message).await;
        ScrapeFailureRecord {
            error_kind: scraper_error_kind(&error).to_owned(),
            ..Default::default()
        }
    };
    record_batch_error_state(ctx, &error).await;
    let awaited_schema_review = match &error {
        ScraperError::PendingSchemaReview { review_id, .. } => Some(*review_id),
        _ => None,
    };

    ScrapeCandidateOutcome {
        errored: awaited_schema_review.is_none(),
        awaited_schema_review,
        scrape_health,
        http_failure: record.answer,
        circuit_opened: record.circuit_opened,
        persisted_scrape_health: record.persisted_scrape_health,
        origin_deferral: origin_deferral(&error),
        // A wait is no URL failure, so `UrlFailures` leaves it out as `ScrapesFailed` does.
        failure_kind: awaited_schema_review.is_none().then_some(record.error_kind),
        ..Default::default()
    }
}

/// What persisting a scrape failure recorded, and for an HTTP failure what it did to
/// the ListingSource's scrape circuit.
#[derive(Default)]
struct ScrapeFailureRecord {
    /// The error kind recorded on the URL.
    error_kind: String,
    /// The HTTP answer the fetch failed with, when it failed on one.
    answer: Option<FailedAnswer>,
    circuit_opened: bool,
    /// The scrape-health snapshot an applied scrape-circuit write left behind.
    persisted_scrape_health: Option<ScrapeHealthSnapshot>,
}

async fn persist_http_failure(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error_message: &str,
    failure: HttpFailure,
    evidence: &BatchEvidence,
) -> ScrapeFailureRecord {
    let status_code = failure.status_code.or(match failure.kind {
        NetworkErrorKind::HttpStatus(code) => Some(code),
        _ => None,
    });
    let retry = url_retry(candidate, &failure);
    if let UrlRetry::Parked { page_errors } = retry {
        warn!(
            event = "crawler.scraper.product_url_parked_after_page_errors",
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            url = %failure.url,
            status_code = ?status_code,
            page_error_streak = page_errors,
            retry_after_days = retry.delay().as_secs() / (24 * 60 * 60),
            "Parking a product URL that answered page errors on every fetch in a row"
        );
    }
    let next_retry_at =
        time::OffsetDateTime::now_utc() + time::Duration::seconds(retry.delay().as_secs() as i64);
    let error_kind = crawler_url_error_kind(failure.kind, status_code);
    let url_failure = FetchFailureRequest {
        listing_source_id: candidate.listing_source_id,
        url: failure.url.clone(),
        error_kind: error_kind.clone(),
        error_message: error_message.to_owned(),
        status_code: status_code.map(i32::from),
        next_retry_at,
        expected_last_captured_raw_input_sha256: failure
            .expected_last_captured_raw_input_sha256
            .clone(),
    };

    let answer = failure.answer(status_code);
    let decision = evidence.decide(
        &candidate.scrape_health,
        &candidate.url,
        failure.kind,
        answer.as_ref(),
        failure.retry_after,
    );
    let (circuit_opened, persisted_scrape_health) = match decision {
        ScrapeCircuitDecision::UrlLocal => {
            persist_url_failure(ctx, url_failure).await;
            (false, None)
        }
        ScrapeCircuitDecision::DeferRateLimited => {
            info!(
                event = "crawler.scraper.rate_limit_deferred",
                listing_source_id = %candidate.listing_source_id,
                listing_source_name = %candidate.listing_source_name,
                domain = %candidate.crawl_host,
                politeness_group = %politeness_group(&candidate.crawl_host).key,
                url = %candidate.url,
                retry_after_seconds = failure.retry_after.map(|value| value.as_secs()),
                next_retry_at = %url_failure.next_retry_at,
                "Deferred a rate-limited URL without opening the scrape circuit"
            );
            persist_url_failure(ctx, url_failure).await;
            (false, None)
        }
        ScrapeCircuitDecision::RecordFailure(domain_kind) => (
            false,
            record_scrape_failure(candidate, ctx, url_failure, domain_kind, status_code).await,
        ),
        ScrapeCircuitDecision::Open(domain_kind) => (
            true,
            open_scrape_circuit(
                candidate,
                ctx,
                url_failure,
                domain_kind,
                status_code,
                &failure,
                evidence,
            )
            .await,
        ),
    };
    if !circuit_opened && matches!(answer, Some(FailedAnswer::RedirectOffHost { .. })) {
        record_domain_move_evidence(candidate, ctx, &failure).await;
    }
    ScrapeFailureRecord {
        error_kind,
        answer,
        circuit_opened,
        persisted_scrape_health,
    }
}

/// Records a page that redirected to the same page on another host, without opening the scrape
/// circuit, as evidence of a domain move, so a moved shop whose pages come due one at a time is
/// detected too.
async fn record_domain_move_evidence(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    failure: &HttpFailure,
) {
    let Some(detected) = failure
        .redirect_off_host
        .as_ref()
        .and_then(|target| DetectedDomainMove::of_redirect(&candidate.crawl_host, target))
    else {
        return;
    };
    if let Err(error) = ctx
        .scraper_candidates
        .record_domain_move_evidence(&candidate.listing_source_id, &detected, &failure.url)
        .await
    {
        warn_in_source!(
            event = "crawler.domain_move_evidence_write_failed",
            url = %failure.url,
            error = %error,
            "Failed to record a redirect to another host as domain move evidence"
        );
    }
}

/// When the URL that `failure` names is fetched again. The page-error run the candidate was
/// selected with is its own: a schema seed is drawn only without a fetch failure since its last
/// scrape, so its run starts with this failure.
fn url_retry(candidate: &ScraperCandidate, failure: &HttpFailure) -> UrlRetry {
    let prior_page_errors = if failure.url == candidate.url {
        candidate.page_error_streak
    } else {
        0
    };
    url_retry_after_fetch_failure(failure.kind, prior_page_errors)
}

/// Persists the URL failure and the ListingSource's scrape failure as evidence, without a
/// cooldown: the ListingSource keeps being scraped until the evidence is sustained.
async fn record_scrape_failure(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    url_failure: FetchFailureRequest,
    domain_kind: DomainFailureKind,
    status_code: Option<u16>,
) -> Option<ScrapeHealthSnapshot> {
    let persisted = write_scrape_failure(
        candidate,
        ctx,
        url_failure,
        domain_kind,
        status_code,
        None,
        None,
    )
    .await;
    match &persisted {
        Ok(Some(snapshot)) => debug!(
            event = "crawler.scraper.scrape_failure_recorded",
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            error_kind = %domain_kind.as_str(),
            status_code = ?status_code,
            failure_streak = snapshot.scrape_failure_streak,
            "Recorded scrape failure without opening the scrape circuit"
        ),
        Ok(None) => debug!(
            event = "crawler.scraper.scrape_failure_record_stale",
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            error_kind = %domain_kind.as_str(),
            "Skipped stale scrape failure record"
        ),
        Err(error) => warn!(
            event = "crawler.scraper.scrape_failure_record_failed",
            error = %error,
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            error_kind = %domain_kind.as_str(),
            "Failed to persist scrape failure"
        ),
    }
    persisted.ok().flatten()
}

/// Persists the URL failure and opens the scrape circuit for `domain_kind`
/// with its cooldown, fenced by the candidate's scrape-health snapshot.
async fn open_scrape_circuit(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    url_failure: FetchFailureRequest,
    domain_kind: DomainFailureKind,
    status_code: Option<u16>,
    failure: &HttpFailure,
    evidence: &BatchEvidence,
) -> Option<ScrapeHealthSnapshot> {
    let retry_after = failure.retry_after;
    let failure_streak = next_scrape_failure_streak(&candidate.scrape_health, domain_kind);
    let domain_cooldown = domain_cooldown(domain_kind, failure_streak, retry_after);
    let next_scrape_at =
        time::OffsetDateTime::now_utc() + time::Duration::seconds(domain_cooldown.as_secs() as i64);
    // A shop whose pages all redirect to one other host has most likely moved there.
    let detected_domain_move = (domain_kind == DomainFailureKind::RedirectOffHostBurst)
        .then(|| {
            DetectedDomainMove::of_redirect(
                &candidate.crawl_host,
                failure.redirect_off_host.as_ref()?,
            )
        })
        .flatten();
    let persisted = write_scrape_failure(
        candidate,
        ctx,
        url_failure,
        domain_kind,
        status_code,
        Some(next_scrape_at),
        detected_domain_move,
    )
    .await;
    match &persisted {
        Ok(Some(snapshot)) => warn!(
            event = "crawler.scraper.scrape_circuit_opened",
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            politeness_group = %politeness_group(&candidate.crawl_host).key,
            error_kind = %domain_kind.as_str(),
            status_code = ?status_code,
            failure_streak = snapshot.scrape_failure_streak,
            retry_after_seconds = retry_after.map(|value| value.as_secs()),
            next_scrape_at = %next_scrape_at,
            spider_active_on_source = ctx
                .lock_manager
                .is_work_locked(WorkLockScope::Spider, candidate.listing_source_id),
            batch_attempted_urls = evidence.attempted_urls() + 1,
            batch_slow_host_urls = evidence.slow_host_urls()
                + usize::from(domain_kind.is_slow_host()),
            batch_refusal_run_urls = failure
                .answer(status_code)
                .map(|answer| evidence.refusal_run_with(&answer, &candidate.url)),
            redirect_host = failure
                .redirect_off_host
                .as_ref()
                .and_then(url::Url::host_str),
            cooldown_seconds = domain_cooldown.as_secs(),
            latency_smoothed_ms = failure
                .fetch_stats
                .map(|stats| stats.smoothed_latency.as_millis()),
            latency_samples = failure.fetch_stats.map(|stats| stats.latency_samples),
            fetch_attempt_timeout_ms = failure
                .fetch_stats
                .map(|stats| stats.attempt_timeout.as_millis()),
            "Opened scrape circuit"
        ),
        Ok(None) => debug!(
            event = "crawler.scraper.scrape_circuit_open_stale",
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            politeness_group = %politeness_group(&candidate.crawl_host).key,
            error_kind = %domain_kind.as_str(),
            "Skipped stale scrape circuit opening"
        ),
        Err(error) => warn!(
            event = "crawler.scraper.scrape_circuit_open_failed",
            error = %error,
            listing_source_id = %candidate.listing_source_id,
            listing_source_name = %candidate.listing_source_name,
            domain = %candidate.crawl_host,
            politeness_group = %politeness_group(&candidate.crawl_host).key,
            error_kind = %domain_kind.as_str(),
            "Failed to persist scrape circuit opening"
        ),
    }
    persisted.ok().flatten()
}

/// Writes the URL failure and the fenced scrape-circuit failure. Returns the scrape-health
/// snapshot the write left behind when it applied, `None` when the fence was
/// stale.
async fn write_scrape_failure(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    url_failure: FetchFailureRequest,
    domain_kind: DomainFailureKind,
    status_code: Option<u16>,
    next_scrape_at: Option<time::OffsetDateTime>,
    detected_domain_move: Option<DetectedDomainMove>,
) -> Result<Option<ScrapeHealthSnapshot>, sqlx::Error> {
    let outcome = ctx
        .scraper_candidates
        .mark_fetch_failure_and_open_scrape_circuit(ScrapeCircuitOpenRequest {
            url_failure,
            expected_scrape_health: candidate.scrape_health.clone(),
            scrape_error_kind: domain_kind,
            scrape_status_code: status_code.map(i32::from),
            next_scrape_at,
            detected_domain_move,
        })
        .await?;
    if outcome.url_failure == CrawlerUrlWriteOutcome::NoopStale {
        debug!(
            listing_source_id = %candidate.listing_source_id,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler fetch failure metadata"
        );
    }
    Ok(match outcome.scrape_circuit {
        CrawlerUrlWriteOutcome::Applied => {
            let failure_streak = outcome
                .persisted_failure_streak
                .expect("applied scrape circuit must report its streak");
            Some(ScrapeHealthSnapshot {
                scrape_failure_streak: i32::try_from(failure_streak)
                    .expect("scrape failure streak must fit persisted INT"),
                last_scrape_error_kind: Some(domain_kind.as_str().to_owned()),
                next_scrape_at,
            })
        }
        CrawlerUrlWriteOutcome::NoopStale => None,
    })
}

async fn persist_url_failure(ctx: &ScrapeBatchContext, request: FetchFailureRequest) {
    let written = ctx
        .scraper_candidates
        .mark_fetch_failure(
            &request.listing_source_id,
            &request.url,
            &request.error_kind,
            &request.error_message,
            request.status_code,
            request.next_retry_at,
            request.expected_last_captured_raw_input_sha256.as_deref(),
        )
        .await;
    log_url_failure_write(&request.url, written);
}

/// Logs a URL failure write that did not apply.
fn log_url_failure_write(url: &url::Url, written: Result<CrawlerUrlWriteOutcome, sqlx::Error>) {
    match written {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            url = %url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler fetch failure metadata"
        ),
        Err(error) => warn_in_source!(
            error = %error,
            url = %url,
            "Failed to persist scraper fetch failure metadata"
        ),
    }
}

/// How a scrape error that is not an HTTP failure is recorded on its URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NonHttpFailureRecord {
    /// The page waits on this pending product-schema review: the URL is retried after a
    /// delay that grows while it keeps waiting on the same review.
    SchemaReviewWait(CrawlerReviewId),
    /// Another schema-work outcome: the URL is retried after the schema cooldown.
    SchemaRetryCooldown,
    /// A page that answered no product to capture and no failure: the URL counts as scraped and
    /// returns at its scrape interval, keeping its listing.
    ScrapedWithoutCapture,
    /// Any other failure: recorded without delaying the next scrape.
    ScraperFailure,
}

impl NonHttpFailureRecord {
    fn of(error: &ScraperError) -> Self {
        match error {
            ScraperError::PendingSchemaReview { review_id, .. } => {
                Self::SchemaReviewWait(*review_id)
            }
            ScraperError::EmptyDocument { .. } | ScraperError::NonHtmlAnswer { .. } => {
                Self::ScrapedWithoutCapture
            }
            ScraperError::SchemaRegenerationExhausted { .. }
            | ScraperError::FreshSchemaImplausible { .. }
            | ScraperError::SchemaClassificationRejected { .. }
            | ScraperError::LlmBudgetExceeded { .. } => Self::SchemaRetryCooldown,
            error if is_schema_generation_validation_failure(error) => Self::SchemaRetryCooldown,
            _ => Self::ScraperFailure,
        }
    }
}

async fn persist_non_http_failure(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error: &ScraperError,
    error_message: &str,
) {
    let error_kind = scraper_error_kind(error);
    match NonHttpFailureRecord::of(error) {
        NonHttpFailureRecord::SchemaReviewWait(review_id) => {
            persist_schema_review_wait(candidate, ctx, review_id, error_kind, error_message).await;
        }
        NonHttpFailureRecord::SchemaRetryCooldown => {
            persist_schema_retry_cooldown(candidate, ctx, error_kind, error_message).await;
        }
        NonHttpFailureRecord::ScrapedWithoutCapture => {
            persist_scraped_without_capture(candidate, ctx, error_kind, error_message).await;
        }
        NonHttpFailureRecord::ScraperFailure => {
            persist_scraper_failure(candidate, ctx, error_kind, error_message).await;
        }
    }
}

async fn persist_scraped_without_capture(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    outcome_kind: &str,
    outcome_message: &str,
) {
    match ctx
        .scraper_candidates
        .mark_scraped_without_capture(
            &candidate.listing_source_id,
            &candidate.url,
            outcome_kind,
            outcome_message,
            candidate.last_captured_raw_input_sha256.as_deref(),
        )
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler scrape outcome"
        ),
        Err(error) => warn_in_source!(error = %error, "Failed to persist scraper outcome"),
    }
}

/// Records a schema outcome on the URL with the bounded schema cooldown, so the URL waits
/// for the schemas to change instead of being retried on every scheduler pass.
async fn persist_schema_retry_cooldown(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error_kind: &str,
    error_message: &str,
) {
    persist_url_failure(
        ctx,
        schema_retry_failure(
            candidate,
            error_kind,
            error_message,
            SCHEMA_ERROR_RETRY_COOLDOWN,
        ),
    )
    .await;
}

/// The failure record of a schema outcome on `candidate`'s URL, due again after `retry_delay`.
fn schema_retry_failure(
    candidate: &ScraperCandidate,
    error_kind: &str,
    error_message: &str,
    retry_delay: Duration,
) -> FetchFailureRequest {
    FetchFailureRequest {
        listing_source_id: candidate.listing_source_id,
        url: candidate.url.clone(),
        error_kind: error_kind.to_owned(),
        error_message: error_message.to_owned(),
        status_code: None,
        next_retry_at: time::OffsetDateTime::now_utc()
            + time::Duration::seconds(retry_delay.as_secs() as i64),
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
    }
}

/// Records that the page waits on a pending product-schema review. The retry delay grows
/// with each consecutive wait on the same review, so pages that cannot succeed before the
/// reviewer decides stop refetching every schema cooldown; approval or rejection releases them
/// at once.
async fn persist_schema_review_wait(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    review_id: CrawlerReviewId,
    error_kind: &str,
    error_message: &str,
) {
    let wait = SchemaReviewWait::after(candidate.schema_review_wait, review_id);
    let next_retry_at = time::OffsetDateTime::now_utc()
        + time::Duration::seconds(schema_review_wait_retry_delay(wait.streak).as_secs() as i64);
    let request = SchemaReviewWaitRequest {
        url_failure: FetchFailureRequest {
            listing_source_id: candidate.listing_source_id,
            url: candidate.url.clone(),
            error_kind: error_kind.to_owned(),
            error_message: error_message.to_owned(),
            status_code: None,
            next_retry_at,
            expected_last_captured_raw_input_sha256: candidate
                .last_captured_raw_input_sha256
                .clone(),
        },
        wait,
    };
    match ctx
        .scraper_candidates
        .mark_waiting_on_schema_review(request)
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler schema review wait"
        ),
        Err(error) => warn_in_source!(
            error = %error,
            url = %candidate.url,
            "Failed to persist crawler schema review wait"
        ),
    }
}

/// The schema cooldown doubled for each earlier consecutive wait on the same review, capped
/// at [`SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY`].
fn schema_review_wait_retry_delay(streak: u32) -> Duration {
    doubling_delay(
        SCHEMA_ERROR_RETRY_COOLDOWN,
        streak,
        SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY,
    )
}

/// The retry delay of the identity conflict `candidate` records now, the next of its run: the
/// schema cooldown doubled for each earlier conflict of the run, capped at
/// [`CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY`] for a URL whose listing was captured and at
/// [`UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY`] for one never captured. Nothing a rescrape
/// sees changes before the schemas or the other URL do, and either change releases the URL at
/// once.
fn identity_conflict_retry_delay(candidate: &ScraperCandidate) -> Duration {
    let max_delay = if candidate.last_source_listing_id.is_some() {
        CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
    } else {
        UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
    };
    doubling_delay(
        SCHEMA_ERROR_RETRY_COOLDOWN,
        candidate.identity_conflict_streak.saturating_add(1),
        max_delay,
    )
}

async fn persist_scraper_failure(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    error_kind: &str,
    error_message: &str,
) {
    match ctx
        .scraper_candidates
        .mark_scraper_failure(
            &candidate.listing_source_id,
            &candidate.url,
            error_kind,
            error_message,
            candidate.last_captured_raw_input_sha256.as_deref(),
        )
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale crawler failure metadata"
        ),
        Err(error) => warn_in_source!(error = %error, "Failed to persist scraper failure metadata"),
    }
}

async fn record_batch_error_state(ctx: &ScrapeBatchContext, error: &ScraperError) {
    if let ScraperError::LlmBudgetExceeded {
        listing_source_id,
        max_calls,
        ..
    } = error
    {
        let mut exhausted = ctx.budget_exhausted_listing_sources.lock().await;
        if exhausted.insert(*listing_source_id) {
            info!(
                listing_source_id = %listing_source_id,
                max_calls,
                "LLM call budget exhausted for ListingSource; skipping remaining URLs in batch"
            );
        }
    } else if matches!(
        error,
        ScraperError::ProductListingRemoved(_)
            | ScraperError::NotProductPage { .. }
            | ScraperError::EmptyDocument { .. }
            | ScraperError::NonHtmlAnswer { .. }
            | ScraperError::RedirectToKnownProduct { .. }
            | ScraperError::PendingSchemaReview { .. }
    ) || is_robots_rules_refusal(error)
    {
        debug!(error = %error, "Scraper run failed");
    } else {
        warn_in_source!(error = %error, "Scraper run failed");
    }
}

/// Returns a short, stable, machine-readable kind label for a [`ScraperError`].
///
/// These labels are persisted in `listing_source_urls.last_error_kind` so that
/// operators can filter / aggregate by error category without having to parse
/// the free-text message.  The `HttpError` variant is included for completeness
/// even though the caller currently only invokes this helper for non-HTTP errors.
fn scraper_error_kind(e: &ScraperError) -> &'static str {
    match e {
        ScraperError::HttpError { .. }
        | ScraperError::HttpErrorWithMetadata(_)
        | ScraperError::RedirectOffHost { .. } => "HttpError",
        ScraperError::ProductListingRemoved(_) => "ProductListingRemoved",
        ScraperError::NotProductPage { .. } => "NotProductPage",
        ScraperError::EmptyDocument { .. } => "EmptyDocument",
        ScraperError::NonHtmlAnswer { .. } => "NonHtmlAnswer",
        // These labels are persisted as `last_error_kind` of a URL left at a redirect.
        ScraperError::RedirectToKnownProduct { .. } => "RedirectToKnownProduct",
        ScraperError::RedirectDestinationUnsettled { .. } => "RedirectDestinationUnsettled",
        ScraperError::RedirectTargetUnverified { .. } => "RedirectTargetUnverified",
        ScraperError::RedirectDestinationLookup(_) => "RedirectDestinationLookup",
        ScraperError::SchemaClassificationRejected { .. } => "SchemaClassificationRejected",
        ScraperError::NoHost { .. } => "NoHost",
        error if is_schema_generation_validation_failure(error) => {
            "SchemaGenerationValidationFailed"
        }
        ScraperError::SchemaServiceError(_) => "SchemaServiceError",
        ScraperError::RemovedPageSchemaDatabaseError(_) => "RemovedPageSchemaDatabaseError",
        ScraperError::SchemaRegenerationExhausted { .. } => "SchemaRegenerationExhausted",
        // The label predates plausibility checks and stays stable for persisted rows.
        ScraperError::FreshSchemaImplausible { .. } => "FreshSchemaNormalizationFailed",
        ScraperError::LlmBudgetExceeded { .. } => "LlmBudgetExceeded",
        ScraperError::NormalizationError(_) => "NormalizationError",
        ScraperError::RawNormalizationInput(_) => "RawNormalizationInput",
        ScraperError::SchemaFingerprint(_) => "SchemaFingerprint",
        ScraperError::PendingSchemaReview { .. } => "PendingSchemaReview",
        ScraperError::ListingRowRegistration { .. } => "ListingRowRegistration",
    }
}

/// Model output that failed deterministic schema validation is a schema-generation
/// outcome, not an infrastructure failure; it receives the bounded schema cooldown.
fn is_schema_generation_validation_failure(error: &ScraperError) -> bool {
    matches!(
        error,
        ScraperError::SchemaServiceError(
            ProductListingSchemaServiceError::InvalidGeneratedSchema { .. }
                | ProductListingSchemaServiceError::StructuredResponseValidation { .. }
        )
    )
}

/// Why a failure defers the rest of its batch: robots.txt of the URL's origin could not be
/// reached, which disallows every URL there until it is fetched again, or the shop dropped the
/// connection of its robots.txt, which refuses the crawler before any page. A dropped connection
/// of a page leaves the batch running, since once it is a normal transient fault.
fn origin_deferral(error: &ScraperError) -> Option<DeferralReason> {
    match error.network_error_kind()? {
        NetworkErrorKind::RobotsUnreachable => Some(DeferralReason::RobotsUnreachable),
        NetworkErrorKind::RobotsConnectionDropped => Some(DeferralReason::RobotsConnectionDropped),
        NetworkErrorKind::RobotsCrawlDelayTooLong => Some(DeferralReason::RobotsCrawlDelayTooLong),
        _ => None,
    }
}

/// Refusals by robots.txt or by a page's own robots directives are the crawler honouring a
/// shop's policy, not a failure to report as a warning.
fn is_robots_rules_refusal(error: &ScraperError) -> bool {
    error
        .network_error_kind()
        .is_some_and(NetworkErrorKind::is_robots_rules_refusal)
}

/// The error kind a fetch failure records on its URL: its HTTP status, or its kind when the
/// failure is no status, as a bot challenge is whatever status it was answered with.
fn crawler_url_error_kind(kind: NetworkErrorKind, status_code: Option<u16>) -> String {
    match (kind, status_code) {
        (NetworkErrorKind::BotChallenge, _) | (_, None) => format!("{kind:?}"),
        (_, Some(status_code)) => format!("HTTP_{status_code}"),
    }
}

#[tracing::instrument(
    name = "crawler_scrape_batch_candidates",
    skip(candidates, ctx),
    fields(candidate_count = candidates.len())
)]
async fn scrape_batch_candidates(
    candidates: Vec<ScraperCandidate>,
    ctx: ScrapeBatchContext,
) -> ScrapeBatchOutcome {
    let Some(_source_lock) = WorkLock::try_acquire(
        &ctx.lock_manager,
        WorkLockScope::Scraper,
        ctx.listing_source_id,
    ) else {
        debug!("Deferring scraper batch - scraper ListingSource lock is currently held");
        return ScrapeBatchOutcome::deferred_batch(DeferralReason::SourceLock, candidates.len());
    };
    let Some(_turn) =
        ShopRequestTurn::try_acquire(&ctx.lock_manager, ctx.listing_source_id, &ctx.crawl_host)
    else {
        debug!("Deferring scraper batch - a crawl has the shop's request turn");
        return ScrapeBatchOutcome::deferred_batch(
            DeferralReason::ShopRequestTurn,
            candidates.len(),
        );
    };

    let mut outcome = ScrapeBatchOutcome::default();

    if candidates.is_empty() {
        return outcome;
    }
    let mut evidence = BatchEvidence::default();
    // Every candidate was selected with the same scrape-health snapshot; the batch
    // carries the snapshot forward from one fenced scrape-circuit write to the next.
    let mut scrape_health = candidates
        .first()
        .map(|candidate| candidate.scrape_health.clone())
        .unwrap_or_default();
    let candidate_count = candidates.len();
    let domain_move_undecided = candidates
        .iter()
        .any(|candidate| candidate.domain_move_undecided);
    let mut redirected_off_host = false;
    let batch_deadline = tokio::time::Instant::now() + ctx.batch_time_budget;
    // New removals wait for the batch's last URL, so the mass-removal guard judges the batch as
    // a whole; rechecked removals and listing pages are no live product pages and do not count
    // among the scraped URLs.
    let mut new_removals = Vec::new();
    let mut scraped_urls = 0;
    // The pages the batch found still offered, captured or unchanged, which the mass-removal
    // guard weighs towards its own confirmation; a page that failed to load shows nothing.
    let mut offered_pages: u64 = 0;
    for (candidate_index, mut candidate) in candidates.into_iter().enumerate() {
        if ctx.stop.is_requested() {
            let remaining = candidate_count - candidate_index;
            debug!(
                event = "crawler.scraper.batch_stopped",
                deferred_urls = remaining,
                "Deferring remaining scraper URLs because the crawler is stopping"
            );
            outcome.record_deferred(DeferralReason::Stopping, remaining);
            break;
        }
        // The first URL always runs, so every pass makes progress.
        if candidate_index > 0 && tokio::time::Instant::now() >= batch_deadline {
            let remaining = candidate_count - candidate_index;
            debug!(
                event = "crawler.scraper.batch_time_budget_reached",
                deferred_urls = remaining,
                "Deferring remaining scraper URLs to a later pass"
            );
            outcome.record_deferred(DeferralReason::TimeBudget, remaining);
            break;
        }
        let candidate_url = candidate.url.clone();
        let listing_page = is_listing_page(&candidate);
        candidate.scrape_health = scrape_health.clone();
        let candidate_outcome = scrape_candidate_in_batch(candidate, &ctx, &evidence).await;
        let rechecked = matches!(candidate_outcome.removal, Some(CandidateRemoval::Rechecked));
        // A product page the shop still serves; a recheck of a captured removal and a listing
        // page, whose scrape reads rows, show none.
        let offers_a_product = !rechecked && !listing_page;
        // A listing page found removed stays among the scraped URLs: the guard sets aside every
        // removal without a listing, and takes it out of them again.
        let new_removal = matches!(candidate_outcome.removal, Some(CandidateRemoval::New(_)));
        if let Some(kind) = &candidate_outcome.failure_kind {
            *outcome.failure_kinds.entry(kind.clone()).or_default() += 1;
        }
        if candidate_outcome.scraped && !rechecked && (!listing_page || new_removal) {
            scraped_urls += 1;
        }
        // A scraped page counts once among `scraped_pages` or `failed`: a capture once it is
        // queued, a new removal once the mass-removal guard judged it.
        if candidate_outcome.errored {
            outcome.failed += 1;
        } else if candidate_outcome.awaited_schema_review.is_some() {
            outcome.awaiting_schema_review += 1;
        } else if let Some(CandidateRemoval::New(removal)) = candidate_outcome.removal {
            new_removals.push(*removal);
        } else if let Some(pair) = candidate_outcome.capture {
            offered_pages += u64::from(offers_a_product);
            enqueue_candidate_capture(&ctx, pair, &mut outcome).await;
        } else if candidate_outcome.deferred {
            outcome.record_deferred(DeferralReason::UrlLock, 1);
        } else if candidate_outcome.skipped {
            let url_outcome = candidate_outcome.url_outcome();
            outcome.record_skipped(url_outcome.skip_label(), 1);
            if candidate_outcome.scraped {
                if matches!(url_outcome, UrlOutcome::Unchanged) {
                    offered_pages += u64::from(offers_a_product);
                }
                outcome
                    .scraped_pages
                    .record(uncaptured_page_outcome(&url_outcome));
            }
        } else {
            outcome.succeeded += 1;
            if candidate_outcome.scraped {
                offered_pages += u64::from(offers_a_product);
                outcome.scraped_pages.record(ScrapedPageOutcome::Unchanged);
            }
        }

        redirected_off_host |= matches!(
            candidate_outcome.http_failure,
            Some(FailedAnswer::RedirectOffHost { .. })
        );
        evidence.observe(
            &candidate_url,
            &candidate_outcome.scrape_health,
            candidate_outcome.http_failure,
        );
        if let Some(persisted) = candidate_outcome.persisted_scrape_health {
            scrape_health = persisted;
        }

        if candidate_outcome.circuit_opened {
            let remaining = candidate_count.saturating_sub(candidate_index + 1);
            warn!(
                event = "crawler.scraper.scrape_circuit_batch_stopped",
                listing_source_id = %ctx.listing_source_id,
                listing_source_name = %ctx.listing_source_name,
                domain = %ctx.crawl_host,
                politeness_group = %politeness_group(&ctx.crawl_host).key,
                attempted_urls = candidate_index + 1,
                skipped_urls = remaining,
                "Stopping remaining scraper URLs after a scrape circuit failure"
            );
            outcome.record_skipped("scrape_circuit_open", remaining);
            break;
        }

        if matches!(
            candidate_outcome.scrape_health,
            DomainFetchHealth::Responsive
        ) && scrape_health.scrape_failure_streak > 0
        {
            match ctx
                .scraper_candidates
                .close_scrape_circuit(&ctx.listing_source_id, &scrape_health)
                .await
            {
                Ok(CrawlerUrlWriteOutcome::Applied) => {
                    info!(
                        event = "crawler.scraper.scrape_circuit_closed",
                        listing_source_id = %ctx.listing_source_id,
                        listing_source_name = %ctx.listing_source_name,
                        domain = %ctx.crawl_host,
                        politeness_group = %politeness_group(&ctx.crawl_host).key,
                        previous_failure_streak = scrape_health.scrape_failure_streak,
                        last_error_kind = ?scrape_health.last_scrape_error_kind,
                        circuit_was_open = scrape_health.next_scrape_at.is_some(),
                        "Closed scrape circuit after responsive fetch"
                    );
                    scrape_health = ScrapeHealthSnapshot::default();
                }
                Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
                    event = "crawler.scraper.scrape_circuit_close_stale",
                    "Skipped stale scrape circuit close"
                ),
                Err(error) => warn_in_source!(
                    error = %error,
                    "Failed to close scrape circuit"
                ),
            }
        }

        // Every page of the ListingSource fails the same cached schemas until the reviewer
        // decides, so fetching the rest of the batch would only park each page as well.
        if let Some(review_id) = candidate_outcome.awaited_schema_review {
            let remaining = candidate_count.saturating_sub(candidate_index + 1);
            debug!(
                event = "crawler.scraper.batch_awaits_schema_review",
                review_id = %review_id,
                deferred_urls = remaining,
                "Deferring remaining scraper URLs until the pending schema review is decided"
            );
            outcome.record_deferred(DeferralReason::SchemaReviewPending, remaining);
            break;
        }

        // A failure that refuses the whole origin: the rest of the batch waits for a later
        // pass instead of each URL recording the same refusal.
        if let Some(reason) = candidate_outcome.origin_deferral {
            let remaining = candidate_count.saturating_sub(candidate_index + 1);
            // A batch's last URL, such as a circuit probe's only one, leaves nothing to defer.
            if remaining > 0 {
                debug!(
                    event = reason.batch_stopped_event(),
                    reason = reason.as_str(),
                    deferred_urls = remaining,
                    "Deferring remaining scraper URLs while robots.txt refuses their origin"
                );
            }
            outcome.record_deferred(reason, remaining);
            break;
        }
    }

    let scraped = BatchPages {
        urls: scraped_urls,
        offered: offered_pages,
    };
    settle_new_removals(new_removals, scraped, &ctx, &mut outcome).await;
    if domain_move_undecided && !redirected_off_host && outcome.scraped_pages.served() > 0 {
        clear_undecided_domain_move(&ctx).await;
    }
    outcome
}

/// Clears the ListingSource's suspected or candidate domain move after a batch whose pages its
/// crawl host served without redirecting any to another host: the shop did not move, so the
/// console stops offering the move and a later presentation URL change does not apply it.
async fn clear_undecided_domain_move(ctx: &ScrapeBatchContext) {
    match ctx
        .scraper_candidates
        .clear_undecided_domain_move(&ctx.listing_source_id, &ctx.crawl_host)
        .await
    {
        Ok(true) => info!(
            event = "crawler.domain_move_cleared",
            listing_source_id = %ctx.listing_source_id,
            listing_source_name = %ctx.listing_source_name,
            domain = %ctx.crawl_host,
            "Cleared an undecided domain move because the crawl host serves pages again"
        ),
        Ok(false) => {}
        Err(error) => warn!(
            event = "crawler.domain_move_clear_failed",
            listing_source_id = %ctx.listing_source_id,
            error = %error,
            "Failed to clear an undecided domain move"
        ),
    }
}

/// Captures a scraper batch's new removals, or holds every one back when they are a mass removal
/// of the URLs the batch scraped and no confirmation of the ListingSource's mass removal that
/// admits them is live: an operator's admits every batch, the scraper's own, given once its holds
/// [confirm it](self_confirmed_mass_removal), only one whose removals are all the shop's answers
/// (`docs/crawler/scheduling-and-retries.md#mass-removal-guard`). The confirmation is read when the
/// batch's removals are a mass removal; a read that fails holds the batch.
async fn settle_new_removals(
    removals: Vec<NewRemoval>,
    scraped: BatchPages,
    ctx: &ScrapeBatchContext,
    outcome: &mut ScrapeBatchOutcome,
) {
    let (removals, copies_of_gone_carriers) =
        set_aside_copies_of_gone_carriers(removals, ctx).await;
    for copy in copies_of_gone_carriers {
        let url_outcome = UrlOutcome::Skipped(SkipReason::DeclaredCarrierGone);
        log_url_outcome(
            &ctx.source_log_context(),
            &copy.candidate,
            &url_outcome,
            &copy.telemetry,
        );
        outcome.record_skipped(SkipReason::DeclaredCarrierGone.as_str(), 1);
        outcome.scraped_pages.record(ScrapedPageOutcome::Skipped);
    }
    // A URL that never captured a listing withdraws none, such as a declared copy put back after
    // its carrier went and found gone too, so the guard neither counts nor holds its removal: it
    // leaves both the removals and the scraped URLs, so it cannot dilute a mass removal of the
    // batch's captured listings either.
    let (removals, listingless): (Vec<_>, Vec<_>) = removals
        .into_iter()
        .partition(|removal| removal.candidate.last_source_listing_id.is_some());
    let scraped_urls = scraped.urls.saturating_sub(listingless.len());
    capture_removals(listingless, ctx, outcome).await;
    if let Some(mass_removal) = MassRemoval::of(removals.len(), scraped_urls) {
        let batch = HeldBatch::of(
            scraped.offered,
            removals.iter().map(|removal| removal.removal.evidence.kind),
        );
        let confirmed_until = match ctx
            .scraper_candidates
            .mass_removal_confirmed_until(&ctx.listing_source_id, batch)
            .await
        {
            Ok(Some(confirmed_until)) => confirmed_until,
            Ok(None) => match self_confirmed_mass_removal(mass_removal, batch, ctx).await {
                Some(confirmed_until) => confirmed_until,
                None => {
                    hold_mass_removal(removals, mass_removal, ctx, outcome).await;
                    return;
                }
            },
            Err(error) => {
                warn!(
                    event = "crawler.scraper.mass_removal_confirmation_unreadable",
                    listing_source_id = %ctx.listing_source_id,
                    error = %error,
                    "Failed to read the mass-removal confirmation; holding the batch's removals"
                );
                hold_mass_removal(removals, mass_removal, ctx, outcome).await;
                return;
            }
        };
        info!(
            event = "crawler.scraper.mass_removal_confirmed",
            listing_source_id = %ctx.listing_source_id,
            listing_source_name = %ctx.listing_source_name,
            domain = %ctx.crawl_host,
            confirmed_until = %confirmed_until,
            removals = mass_removal.removals(),
            scraped_urls = mass_removal.scraped_urls(),
            share = mass_removal.share(),
            "Capturing a mass removal confirmed for the ListingSource"
        );
    }
    capture_removals(removals, ctx, outcome).await;
}

/// Whether `candidate` is a listing page under its ListingSource's listing-row rule: a URL the
/// rule's pattern takes without a row key, whose scrape stores the items of its rows.
fn is_listing_page(candidate: &ScraperCandidate) -> bool {
    candidate
        .url_pattern
        .as_ref()
        .is_some_and(|pattern| pattern.listing_rows().is_some())
        && crate::spider::classification::listing_rows::row_key(&candidate.url).is_none()
}

/// What a scraper batch scraped: the URLs it fetched as live pages, and those of them it found
/// still offered.
#[derive(Debug, Clone, Copy)]
struct BatchPages {
    urls: usize,
    offered: u64,
}

/// Records the batch's held mass removal, which `batch` shows, in the ListingSource's episode of
/// holds and answers the end of the confirmation the scraper gave itself once the episode
/// [confirms it](crate::scraper::removal_guard::MassRemovalEpisode::confirms_itself), or one given
/// since the batch read it that admits the batch; `None` while the removal stays held. A record
/// that fails holds the batch.
async fn self_confirmed_mass_removal(
    mass_removal: MassRemoval,
    batch: HeldBatch,
    ctx: &ScrapeBatchContext,
) -> Option<time::OffsetDateTime> {
    match ctx
        .scraper_candidates
        .record_mass_removal_hold(&ctx.listing_source_id, batch)
        .await
    {
        Ok(MassRemovalHold::Held(episode)) => {
            debug!(
                listing_source_id = %ctx.listing_source_id,
                held_since = ?episode.map(|episode| episode.held_since),
                live_pages = ?episode.map(|episode| episode.live_pages),
                shop_answered = batch.shop_answered,
                "The ListingSource's mass removal stays held"
            );
            None
        }
        Ok(MassRemovalHold::Vetoed) => {
            debug!(
                listing_source_id = %ctx.listing_source_id,
                "The ListingSource's mass removal stays held: an operator revoked a confirmation"
            );
            None
        }
        Ok(MassRemovalHold::Confirmed { confirmed_until }) => Some(confirmed_until),
        Ok(MassRemovalHold::SelfConfirmed {
            episode,
            confirmed_until,
            rearmed_held_urls,
        }) => {
            info!(
                event = "crawler.scraper.mass_removal_self_confirmed",
                listing_source_id = %ctx.listing_source_id,
                listing_source_name = %ctx.listing_source_name,
                domain = %ctx.crawl_host,
                held_since = %episode.held_since,
                confirmed_until = %confirmed_until,
                rearmed_held_urls,
                removals = mass_removal.removals(),
                scraped_urls = mass_removal.scraped_urls(),
                "Confirming a mass removal the ListingSource's batches held for days"
            );
            Some(confirmed_until)
        }
        Err(error) => {
            warn!(
                event = "crawler.scraper.mass_removal_hold_unrecorded",
                listing_source_id = %ctx.listing_source_id,
                error = %error,
                "Failed to record the held mass removal; holding the batch's removals"
            );
            None
        }
    }
}

/// Captures each of `removals`, recording one outcome per URL.
async fn capture_removals(
    removals: Vec<NewRemoval>,
    ctx: &ScrapeBatchContext,
    outcome: &mut ScrapeBatchOutcome,
) {
    for removal in removals {
        let (candidate, telemetry) = (removal.candidate.clone(), removal.telemetry.clone());
        let capture = capture_new_removal(ctx, removal).await;
        // One record per URL, whatever the removal's capture came to.
        log_url_outcome(
            &ctx.source_log_context(),
            &candidate,
            &capture.url_outcome(),
            &telemetry,
        );
        if capture.errored {
            outcome.failed += 1;
        } else if let Some(request) = capture.capture {
            enqueue_candidate_capture(ctx, request, outcome).await;
        } else {
            outcome.record_skipped(SkipReason::StaleWrite.as_str(), 1);
            outcome.scraped_pages.record(ScrapedPageOutcome::Skipped);
        }
    }
}

/// Splits off from `removals` each declared copy whose carrier no longer carries when the batch
/// settles its removals: a carrier whose own removal is among them, or one a scrape of the batch
/// retired, put in an identity conflict or saw removed since the copy was judged. Withdrawing the
/// copy then would lose the product it still shows. A copy set aside writes nothing, so the next
/// pass judges it again, and captures it once its carrier is gone; a carrier that cannot be read
/// sets the copy aside too, failing closed.
async fn set_aside_copies_of_gone_carriers(
    removals: Vec<NewRemoval>,
    ctx: &ScrapeBatchContext,
) -> (Vec<NewRemoval>, Vec<NewRemoval>) {
    let removed: HashSet<String> = removals
        .iter()
        .map(|removal| removal.candidate.url.as_str().to_owned())
        .collect();
    let (mut kept, mut set_aside) = (Vec::new(), Vec::new());
    for removal in removals {
        let carries = match &removal.removal.retired_as_duplicate {
            None => true,
            Some(retirement) if removed.contains(retirement.duplicate_of.as_str()) => false,
            Some(retirement) => {
                still_carries(&removal.candidate, &retirement.duplicate_of, ctx).await
            }
        };
        if carries {
            kept.push(removal);
        } else {
            set_aside.push(removal);
        }
    }
    (kept, set_aside)
}

/// Whether `carrier` still carries a listing the page of `candidate` can be a declared copy of.
async fn still_carries(
    candidate: &ScraperCandidate,
    carrier: &url::Url,
    ctx: &ScrapeBatchContext,
) -> bool {
    let page = DeclaringPage::FirstScrape {
        url: &candidate.url,
    };
    match ctx
        .scraper_candidates
        .declared_carrier(
            &candidate.listing_source_id,
            page,
            std::slice::from_ref(carrier),
        )
        .await
    {
        Ok(found) => found.is_some(),
        Err(error) => {
            warn!(
                error = %error,
                listing_source_id = %candidate.listing_source_id,
                url = %candidate.url,
                "Failed to read whether the product URL a declared copy names still carries its listing; keeping the copy"
            );
            false
        }
    }
}

/// What a held URL records: what showed its removal and the page a redirect led to, read from the
/// evidence, then the batch's share that held it, then the removal's details, so the start an
/// operator reads names why the listing would be withdrawn even where the console cuts it.
fn held_removal_message(removal: &NewRemoval, mass_removal: MassRemoval) -> String {
    let evidence = &removal.removal.evidence;
    let led_to = evidence
        .final_url
        .as_ref()
        .filter(|final_url| **final_url != removal.candidate.url)
        .map(|final_url| format!(" ({final_url})"))
        .unwrap_or_default();
    format!(
        "{}{led_to}; held as {} of the {} URLs the batch scraped; {}",
        evidence.kind.description(),
        mass_removal.removals(),
        mass_removal.scraped_urls(),
        removal.removal.details,
    )
}

/// Records each removal of a mass removal as scraped without a capture, so its listing stays and
/// the URL returns at its normal scrape interval, and warns once for the batch.
async fn hold_mass_removal(
    removals: Vec<NewRemoval>,
    mass_removal: MassRemoval,
    ctx: &ScrapeBatchContext,
    outcome: &mut ScrapeBatchOutcome,
) {
    let mut evidence_kinds = BTreeMap::<&str, usize>::new();
    for removal in &removals {
        *evidence_kinds
            .entry(removal.removal.evidence.kind.as_str())
            .or_default() += 1;
    }
    let evidence_kinds = evidence_kinds
        .iter()
        .map(|(kind, count)| format!("{kind}={count}"))
        .collect::<Vec<_>>()
        .join(",");
    let sample_urls = removals
        .iter()
        .take(3)
        .map(|removal| removal.candidate.url.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    warn!(
        event = "crawler.scraper.mass_removal_held",
        listing_source_id = %ctx.listing_source_id,
        listing_source_name = %ctx.listing_source_name,
        domain = %ctx.crawl_host,
        removals = mass_removal.removals(),
        scraped_urls = mass_removal.scraped_urls(),
        share = mass_removal.share(),
        evidence_kinds = %evidence_kinds,
        sample_urls = %sample_urls,
        "Holding back every removal of a scraper batch that would remove most of the URLs it scraped"
    );
    for removal in removals {
        persist_held_removal(&removal, ctx, &held_removal_message(&removal, mass_removal)).await;
        log_url_outcome(
            &ctx.source_log_context(),
            &removal.candidate,
            &UrlOutcome::Skipped(SkipReason::MassRemovalHeld),
            &removal.telemetry,
        );
        outcome.record_skipped(SkipReason::MassRemovalHeld.as_str(), 1);
        outcome.scraped_pages.record(ScrapedPageOutcome::Skipped);
    }
}

/// Records a removal the mass-removal guard held as scraped without a capture. A removal a shared
/// redirect target showed keeps the redirect it ended at, so the URL's next scrape continues its
/// streak and still counts for the other URLs at the target: an operator's confirmation then
/// captures it on that scrape instead of starting the streak over
/// (`docs/crawler/networking.md#redirect-removal-evidence`). A held withdrawal after page-directive
/// refusals keeps its refusal run the same way, so the next refusal, or an operator's
/// confirmation, withdraws the listing (`docs/crawler/networking.md#page-robots-directives`).
async fn persist_held_removal(removal: &NewRemoval, ctx: &ScrapeBatchContext, message: &str) {
    let candidate = &removal.candidate;
    if removal.removal.evidence.kind == RemovalEvidenceKind::PersistentPageDirectiveRefusal {
        persist_held_page_directive_withdrawal(candidate, ctx, message).await;
        return;
    }
    match removal.removal.removed_by_redirect_target() {
        Some(target) => {
            let redirect =
                UnsettledRedirect::after(candidate.unsettled_redirect.as_ref(), target.clone());
            persist_unsettled_redirect(
                candidate,
                ctx,
                MASS_REMOVAL_HELD_ERROR_KIND,
                message,
                redirect,
                Duration::ZERO,
            )
            .await;
        }
        None => {
            persist_scraped_without_capture(candidate, ctx, MASS_REMOVAL_HELD_ERROR_KIND, message)
                .await;
        }
    }
}

/// Records a held page-directive withdrawal as held, with the refusal run that withdrew it.
async fn persist_held_page_directive_withdrawal(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    message: &str,
) {
    let request = HeldPageDirectiveWithdrawal {
        listing_source_id: candidate.listing_source_id,
        url: candidate.url.clone(),
        outcome_kind: MASS_REMOVAL_HELD_ERROR_KIND.to_owned(),
        outcome_message: message.to_owned(),
        refusals: PageDirectiveRefusalRun::after(
            candidate.page_directive_refusals,
            time::OffsetDateTime::now_utc(),
        ),
        expected_last_captured_raw_input_sha256: candidate.last_captured_raw_input_sha256.clone(),
    };
    match ctx
        .scraper_candidates
        .mark_page_directive_withdrawal_held(request)
        .await
    {
        Ok(CrawlerUrlWriteOutcome::Applied) => {}
        Ok(CrawlerUrlWriteOutcome::NoopStale) => debug!(
            listing_source_id = %candidate.listing_source_id,
            url = %candidate.url,
            crawler_url_write_outcome = "stale_noop",
            "Skipped stale held page-directive withdrawal"
        ),
        Err(error) => {
            warn_in_source!(error = %error, "Failed to persist held page-directive withdrawal")
        }
    }
}

/// What a scraped page that was neither captured nor failed came to, by its outcome log.
fn uncaptured_page_outcome(url_outcome: &UrlOutcome) -> ScrapedPageOutcome {
    match url_outcome {
        UrlOutcome::Skipped(_) => ScrapedPageOutcome::Skipped,
        _ => ScrapedPageOutcome::Unchanged,
    }
}

/// Queues a candidate's capture and counts the candidate as succeeded and its page by what the
/// capture records, or as failed when the collector is gone.
async fn enqueue_candidate_capture(
    ctx: &ScrapeBatchContext,
    request: RawCaptureRequest,
    outcome: &mut ScrapeBatchOutcome,
) {
    let page_outcome = request.page_outcome();
    match enqueue_raw_capture(&ctx.command_tx, request).await {
        Ok(queue_wait) => {
            outcome.succeeded += 1;
            outcome.scraped_pages.record(page_outcome);

            if queue_wait >= Duration::from_millis(10) {
                warn_in_source!(
                    event = "crawler.raw_capture.enqueue_wait",
                    queue_wait_ms = queue_wait.as_millis(),
                    "Raw ProductListing capture queue applied backpressure"
                );
            }
        }
        Err(_) => {
            error_in_source!("Command channel closed while scraper worker is running");
            outcome.failed += 1;
        }
    }
}

async fn run_raw_capture_collector(
    mut command_rx: mpsc::Receiver<QueuedRawCapture>,
    raw_capture: Arc<dyn ProductListingRawCaptureService>,
    scraper_candidates: Arc<dyn ScraperCandidateService>,
    capture_batch_size: usize,
    capture_max_batch_age: Duration,
) -> u64 {
    let capture_batch_size = capture_batch_size.max(1);
    let mut products_captured = 0u64;
    let capture_max_batch_age = capture_max_batch_age.max(Duration::from_millis(1));
    let mut pending = Vec::<QueuedRawCapture>::with_capacity(capture_batch_size);

    loop {
        if pending.is_empty() {
            match command_rx.recv().await {
                Some(item) => pending.push(item),
                None => break,
            }
        } else {
            let oldest_enqueued_at = pending
                .iter()
                .map(|item| item.enqueued_at)
                .min()
                .expect("pending batch is non-empty");
            let flush_deadline = oldest_enqueued_at + capture_max_batch_age;

            tokio::select! {
                received = command_rx.recv() => {
                    match received {
                        Some(item) => pending.push(item),
                        None => {
                            let batch = std::mem::take(&mut pending);
                            products_captured += flush_batch(
                                &raw_capture,
                                &scraper_candidates,
                                batch,
                                command_rx.len(),
                            )
                            .await;
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(flush_deadline) => {
                    let batch = std::mem::take(&mut pending);
                    products_captured += flush_batch(
                        &raw_capture,
                        &scraper_candidates,
                        batch,
                        command_rx.len(),
                    )
                    .await;
                }
            }
        }

        if pending.len() >= capture_batch_size {
            let batch = std::mem::take(&mut pending);
            products_captured +=
                flush_batch(&raw_capture, &scraper_candidates, batch, command_rx.len()).await;
        }
    }

    if !pending.is_empty() {
        products_captured +=
            flush_batch(&raw_capture, &scraper_candidates, pending, command_rx.len()).await;
    }
    products_captured
}

impl CrawlerCronJob {
    #[tracing::instrument(name = "crawler_run_scraper_once", skip(self))]
    pub(super) async fn run_scraper_once(&self) {
        let scraper_concurrency = self.config.scraper_concurrency;
        if scraper_concurrency == 0 {
            warn!(
                scraper_concurrency,
                "scraper_concurrency is 0, skipping scraper scheduler pass"
            );
            return;
        }
        if !self.admit_authoritative_scope_for_work("scraper").await {
            return;
        }

        let pass_start = tokio::time::Instant::now();
        self.rearm_declared_copies_of_gone_carriers().await;
        let due_urls = self.count_due_scraper_urls().await;
        debug!(
            concurrency = scraper_concurrency,
            push_batch_size = self.config.effective_push_batch_size(),
            push_queue_capacity = self.config.effective_push_queue_capacity(),
            push_max_batch_age_ms = self.config.effective_push_max_batch_age().as_millis(),
            push_max_concurrency = self.config.effective_push_max_concurrency(),
            "Scraper scheduler pass starting"
        );
        let mut seen_sources: HashSet<ListingSourceId> = HashSet::new();
        let mut active_sources: HashSet<ListingSourceId> = HashSet::new();
        let mut shared_group_batches = SharedGroupBatches::new(self.config.shopify_scraper_batches);
        let mut pending_sources: VecDeque<(ListingSourceId, Vec<ScraperCandidate>)> =
            VecDeque::new();
        let mut join_set: JoinSet<ScheduledScrapeBatchOutcome> = JoinSet::new();
        let (command_tx, command_rx) =
            mpsc::channel::<QueuedRawCapture>(self.config.effective_push_queue_capacity());

        let budget_exhausted_listing_sources = Arc::new(Mutex::new(HashSet::new()));

        let mut unique_listing_source_ids = HashSet::new();
        let mut totals = PassTotals::default();
        let mut started = false;
        let mut no_more_candidates = false;

        let raw_capture_collector = tokio::spawn(run_raw_capture_collector(
            command_rx,
            Arc::clone(&self.raw_capture),
            Arc::clone(&self.scraper_candidates),
            self.config.effective_push_batch_size(),
            self.config.effective_push_max_batch_age(),
        ));

        loop {
            while join_set.len() < scraper_concurrency && !self.stop.is_requested() {
                let pending_index = pending_sources.iter().position(|(source, candidates)| {
                    !active_sources.contains(source)
                        && candidates.first().is_none_or(|candidate| {
                            shared_group_batches.admits(&candidate.crawl_host)
                        })
                });
                if let Some(pending_index) = pending_index {
                    let (listing_source_id, candidates) = pending_sources
                        .remove(pending_index)
                        .expect("pending ListingSource index must remain valid");
                    active_sources.insert(listing_source_id);
                    totals.total += candidates.len();
                    let crawl_host = candidates
                        .first()
                        .map(|candidate| candidate.crawl_host.clone())
                        .unwrap_or_default();
                    let task = self.spawn_scrape_batch(
                        &mut join_set,
                        listing_source_id,
                        crawl_host.clone(),
                        candidates,
                        &command_tx,
                        &budget_exhausted_listing_sources,
                    );
                    shared_group_batches.started(task, &crawl_host);
                    continue;
                }

                if no_more_candidates {
                    break;
                }

                let mut excluded_listing_source_ids = seen_sources.clone();
                excluded_listing_source_ids.extend(active_sources.iter().copied());
                excluded_listing_source_ids
                    .extend(pending_sources.iter().map(|(source, _)| *source));
                let excluded_listing_source_ids: Vec<ListingSourceId> =
                    excluded_listing_source_ids.into_iter().collect();
                let candidates = match self
                    .scraper_candidates
                    .get_candidates(
                        self.config.effective_scraper_batch_size() as i64,
                        self.config.scraper_urls_per_source.max(1),
                        &excluded_listing_source_ids,
                    )
                    .await
                {
                    Ok(candidates) => candidates,
                    Err(e) => {
                        warn!(error = %e, "Failed to retrieve scraper candidates");
                        no_more_candidates = true;
                        break;
                    }
                };

                if candidates.is_empty() {
                    if !started && join_set.is_empty() && pending_sources.is_empty() {
                        debug!("No scraper candidates, skipping scheduler pass");
                        drop(command_tx);
                        if let Err(e) = raw_capture_collector.await {
                            error!(error = %e, "Scraper push collector task failed to join");
                        }
                        emit_pass_record(
                            ScraperPassMetrics {
                                due_urls,
                                ..ScraperPassMetrics::default()
                            }
                            .record(),
                            CrawlerMetric::ScraperPassDuration,
                            pass_start,
                        );
                        return;
                    }
                    no_more_candidates = true;
                    break;
                }

                if !started {
                    started = true;
                }

                let mut by_source: HashMap<ListingSourceId, Vec<ScraperCandidate>> = HashMap::new();
                for candidate in candidates {
                    unique_listing_source_ids.insert(candidate.listing_source_id);
                    seen_sources.insert(candidate.listing_source_id);
                    by_source
                        .entry(candidate.listing_source_id)
                        .or_default()
                        .push(candidate);
                }

                if by_source.is_empty() {
                    no_more_candidates = true;
                    break;
                }

                debug!(
                    listing_sources = by_source.len(),
                    "Candidates grouped by ListingSource"
                );
                pending_sources.extend(by_source.into_iter());
            }

            if no_more_candidates {
                for (_, candidates) in shared_group_batches.take_held_back(&mut pending_sources) {
                    totals.defer_batch(&candidates, DeferralReason::SharedGroupFull);
                }
            }

            if join_set.is_empty() {
                break;
            }

            match join_set.join_next_with_id().await {
                Some(Ok((task, scheduled))) => {
                    shared_group_batches.ended(task);
                    active_sources.remove(&scheduled.listing_source_id);
                    totals.observe_batch(&scheduled);
                }
                Some(Err(e)) => {
                    shared_group_batches.ended(e.id());
                    error!(error = %e, "Scraper batch worker task failed to join");
                    totals.failed += 1;
                }
                None => break,
            }
        }

        drop(command_tx);

        let products_captured = match raw_capture_collector.await {
            Ok(products_captured) => products_captured,
            Err(e) => {
                error!(error = %e, "Scraper push collector task failed to join");
                totals.failed += 1;
                0
            }
        };
        let PassTotals {
            total,
            succeeded,
            failed,
            awaiting_schema_review,
            skipped,
            unchanged,
            url_failures,
            deferred_urls,
            deferred_batches,
            summary: pass_summary,
        } = totals;

        let duration_ms = emit_pass_record(
            ScraperPassMetrics {
                due_urls,
                succeeded: succeeded as u64,
                failed: failed as u64,
                url_failures,
                products_captured,
            }
            .record(),
            CrawlerMetric::ScraperPassDuration,
            pass_start,
        );
        // `total`, `succeeded`, `failed`, `awaiting_schema_review`, `skipped`, `unchanged` and `deferred_urls`
        // are all counted in candidate URLs; a page that waits on a pending product-schema review
        // is no failure, so it is counted apart from `failed`. `deferred_batches` counts whole
        // scraper batches deferred before they scraped and is reported separately so expected
        // contention is not mistaken for failures or meaningful skips.
        macro_rules! log_pass {
            ($level:expr) => {
                tracing::event!(
                    $level,
                    event = PASS_COMPLETED_EVENT,
                    total,
                    succeeded,
                    failed,
                    awaiting_schema_review,
                    skipped,
                    unchanged,
                    deferred_urls,
                    deferred_batches,
                    duration_ms,
                    failure_kinds = %PassSummary::reasons_json(&pass_summary.failure_kinds()),
                    skip_reasons = %PassSummary::reasons_json(&pass_summary.skip_reasons()),
                    deferred_reasons = %PassSummary::reasons_json(&pass_summary.deferred_reasons()),
                    by_domain = %pass_summary.by_domain_json(),
                    by_domain_truncated = pass_summary.domains_left_out(),
                    "Scraper scheduler pass complete"
                )
            };
        }
        // A pass without candidates is a heartbeat: INFO carries only passes that scraped.
        if total == 0 {
            log_pass!(tracing::Level::DEBUG);
        } else {
            log_pass!(tracing::Level::INFO);
        }

        #[cfg(not(test))]
        {
            match self
                .scraper_candidates
                .get_listing_source_llm_usage(unique_listing_source_ids.into_iter().collect())
                .await
            {
                Ok(usages) => {
                    for usage in usages {
                        debug!(
                            listing_source_name = %usage.listing_source_name,
                            llm_calls_count = usage.llm_calls_count,
                            llm_calls_cap = self.config.scraper_max_llm_calls_per_listing_source,
                            llm_budget_exhausted = usage.llm_calls_count >= self.config.scraper_max_llm_calls_per_listing_source,
                            "ListingSource LLM usage summary"
                        );
                    }
                }
                Err(e) => {
                    warn!(error = %e, "Failed to load per-ListingSource LLM usage summary");
                }
            }
        }

        self.scraper_perf.record(succeeded as u64, duration_ms);
    }

    /// Scrapes `candidates`, one ListingSource's batch crawled on `crawl_host`, in a task of
    /// `join_set` that queues its captures on `command_tx`, and returns the task.
    fn spawn_scrape_batch(
        &self,
        join_set: &mut JoinSet<ScheduledScrapeBatchOutcome>,
        listing_source_id: ListingSourceId,
        crawl_host: String,
        candidates: Vec<ScraperCandidate>,
        command_tx: &mpsc::Sender<QueuedRawCapture>,
        budget_exhausted_listing_sources: &Arc<Mutex<HashSet<ListingSourceId>>>,
    ) -> tokio::task::Id {
        let listing_source_name = candidates
            .first()
            .map(|candidate| candidate.listing_source_name.clone())
            .unwrap_or_default();
        let ctx = ScrapeBatchContext {
            scraper: Arc::clone(&self.scraper_service),
            scraper_candidates: Arc::clone(&self.scraper_candidates),
            lock_manager: Arc::clone(&self.lock_manager),
            command_tx: command_tx.clone(),
            budget_exhausted_listing_sources: Arc::clone(budget_exhausted_listing_sources),
            listing_source_id,
            crawl_host: crawl_host.clone(),
            listing_source_name: listing_source_name.clone(),
            batch_time_budget: self.config.scraper_batch_time_budget,
            stop: self.stop.clone(),
            claimed_identities: Arc::default(),
        };
        let activity_history = self.activity_history.clone();
        let span = tracing::info_span!("scrape_batch", listing_source_id = %listing_source_id);
        join_set
            .spawn(
                async move {
                    let started = tokio::time::Instant::now();
                    let outcome = ctx
                        .source_log_context()
                        .scope(scrape_batch_candidates(candidates, ctx))
                        .await;
                    let elapsed = started.elapsed();
                    record_activity(
                        activity_history.as_deref(),
                        ActivityCounts::scrape_batch(outcome.scraped_pages, outcome.failed),
                    )
                    .await;
                    ScheduledScrapeBatchOutcome {
                        listing_source_id,
                        listing_source_name,
                        domain: crawl_host,
                        outcome,
                        elapsed,
                    }
                }
                .instrument(span),
            )
            .id()
    }

    /// Puts back into scraping the declared copies whose carrier stopped carrying a listing since
    /// the last pass, so the pass judges them again
    /// (`docs/crawler/scheduling-and-retries.md#declared-copies`). A failure leaves them retired
    /// until a later pass.
    async fn rearm_declared_copies_of_gone_carriers(&self) {
        match self
            .scraper_candidates
            .rearm_declared_copies_of_gone_carriers()
            .await
        {
            Ok(rearmed) => {
                for source in rearmed {
                    info!(
                        event = "crawler.scraper.declared_copies_rearmed",
                        listing_source_id = %source.listing_source_id,
                        urls = source.urls,
                        "Put back the declared copies of product URLs that no longer carry a listing"
                    );
                }
            }
            Err(error) => warn!(
                event = "crawler.scraper.declared_copies_rearm_failed",
                error = %error,
                "Failed to put back the declared copies of product URLs that no longer carry a listing"
            ),
        }
    }

    /// How many URLs are due when the pass starts; a failed count is warned about and left out of
    /// the pass's metrics.
    async fn count_due_scraper_urls(&self) -> Option<u64> {
        match self.scraper_candidates.count_due_urls().await {
            Ok(due_urls) => Some(due_urls),
            Err(error) => {
                warn!(error = %error, "Failed to count due scraper URLs");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pass_summary::BATCH_FINISHED_EVENT;
    use super::*;
    use crate::network::policy::{PARKED_PAGE_RETRY_DELAY, durable_retry_cooldown_for};
    use crate::scraper::candidate_service::{
        MockScraperCandidateService, ScrapeCircuitOpenOutcome, ScrapeHealthSnapshot,
    };
    use crate::scraper::scraper_service::domain::errors::RemovalEvidence;
    use crate::scraper::scraper_service::domain::product::record_transport_failure;
    use crate::scraper::scraper_service::{MockScraperService, ScrapedProduct};
    use crate::service::cron::config::CrawlerCronConfig;
    use crate::service::cron::test_support::{noop_listing_source_registration, scraper_candidate};
    use crate::service::listing_source_registration::{
        ListingSourceRegistrationService, ListingSourceSyncError,
        MockListingSourceRegistrationRepository, MockListingSourceRegistrationSource,
    };
    use crate::service::raw_capture::MockProductListingRawCaptureService;
    use crate::spider::candidate_service::MockSpiderCandidateService;
    use crate::spider::local_lock::LocalLockManager;
    use crate::spider::service::MockSpiderService;
    use listing_source_core::ListingSourceId;

    #[test]
    fn should_classify_invalid_generated_schemas_as_schema_generation_outcomes() {
        for error in [
            ProductListingSchemaServiceError::InvalidGeneratedSchema {
                source: application::error::box_error(std::io::Error::other("invalid rule")),
            },
            ProductListingSchemaServiceError::StructuredResponseValidation {
                source: application::error::box_error(std::io::Error::other("invalid")),
            },
        ] {
            let error = ScraperError::SchemaServiceError(error);
            assert!(is_schema_generation_validation_failure(&error));
            assert_eq!(
                scraper_error_kind(&error),
                "SchemaGenerationValidationFailed"
            );
        }

        let database = ScraperError::SchemaServiceError(
            ProductListingSchemaServiceError::DatabaseError(sqlx::Error::PoolTimedOut),
        );
        assert!(!is_schema_generation_validation_failure(&database));
        assert_eq!(scraper_error_kind(&database), "SchemaServiceError");
    }

    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    type ScraperCandidateResultFuture =
        Pin<Box<dyn Future<Output = Result<Vec<ScraperCandidate>, sqlx::Error>> + Send>>;

    fn empty_spider_dependencies() -> (MockSpiderCandidateService, MockSpiderService) {
        let mut spider_candidates = MockSpiderCandidateService::new();
        spider_candidates
            .expect_get_candidates()
            .returning(|_, _| Box::pin(async { Ok(vec![]) }));

        (spider_candidates, MockSpiderService::new())
    }

    fn no_raw_capture_service() -> Box<MockProductListingRawCaptureService> {
        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture.expect_capture().times(0);
        Box::new(raw_capture)
    }

    fn applied_scrape_circuit_open_outcome() -> ScrapeCircuitOpenOutcome {
        ScrapeCircuitOpenOutcome {
            url_failure: CrawlerUrlWriteOutcome::Applied,
            scrape_circuit: CrawlerUrlWriteOutcome::Applied,
            persisted_failure_streak: Some(1),
        }
    }

    fn successful_scrape_outcome() -> ScrapeOutcome {
        ScrapeOutcome {
            result: Ok(None),
            scrape_health: DomainFetchHealth::NotObserved,
            fetch_failure: None,
            telemetry: Default::default(),
        }
    }

    pub(super) fn scrape_outcome(
        result: Result<Option<ScrapedProduct>, ScraperError>,
    ) -> ScrapeOutcome {
        ScrapeOutcome {
            result,
            scrape_health: DomainFetchHealth::NotObserved,
            fetch_failure: None,
            telemetry: Default::default(),
        }
    }

    fn item(listing_source_id: ListingSourceId, product_id: &str) -> ProductListingRawCaptureItem {
        let url = url::Url::parse(&format!("https://example.test/products/{product_id}"))
            .unwrap_or_else(|error| panic!("test URL: {error}"));
        let input = crawler_verified_removal_input(&url)
            .unwrap_or_else(|error| panic!("test removal input: {error}"));
        let provenance = crawler_provenance(None, None)
            .unwrap_or_else(|error| panic!("test provenance: {error}"));
        ProductListingRawCaptureItem::crawler(listing_source_id, url.as_str(), input, provenance)
    }

    fn meta(listing_source_id: ListingSourceId, url: &str, hash: &str) -> CandidateMeta {
        let url = url::Url::parse(url).unwrap();
        CandidateMeta {
            listing_source_id,
            original_url: url.clone(),
            effective_url: url,
            hash: hash.to_owned(),
            schema_fingerprint: "schema-fingerprint".to_owned(),
            raw_input_sha256: vec![3; 32],
            source_listing_id: "source-id".to_owned(),
            extracted_source_listing_id: None,
            page_identity_change: None,
            identity_claim: None,
            title: Some("Chair".to_owned()),
            expected_last_captured_raw_input_sha256: None,
        }
    }

    fn queued(item: ProductListingRawCaptureItem, meta: CandidateMeta) -> QueuedRawCapture {
        QueuedRawCapture {
            request: (item, meta).into(),
            enqueued_at: tokio::time::Instant::now(),
        }
    }

    #[tokio::test]
    async fn should_mark_only_the_matching_successful_push_input_as_scraped() {
        let first_listing_source_id = ListingSourceId::new();
        let second_listing_source_id = ListingSourceId::new();
        let first_url = url::Url::parse("https://first.example/product").unwrap();
        let observed_raw_input_sha256 = vec![9; 32];
        let observed_raw_input_sha256_for_mark = observed_raw_input_sha256.clone();
        let mut push_service = MockProductListingRawCaptureService::new();
        push_service.expect_capture().once().returning(|products| {
            assert_eq!(products.len(), 2);
            Box::pin(async {
                vec![
                    ProductListingRawCaptureOutcome::Persisted,
                    ProductListingRawCaptureOutcome::RetryableFailure,
                ]
            })
        });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .once()
            .withf(move |completion| {
                completion.listing_source_id == first_listing_source_id
                    && completion.url == first_url
                    && completion.hash == "first"
                    && completion.disposition == CrawlerDisposition::Active
                    && completion
                        .expected_last_captured_raw_input_sha256
                        .as_deref()
                        == Some(observed_raw_input_sha256_for_mark.as_slice())
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let push_service: Arc<dyn ProductListingRawCaptureService> = Arc::new(push_service);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);
        let mut first_meta = meta(
            first_listing_source_id,
            "https://first.example/product",
            "first",
        );
        first_meta.expected_last_captured_raw_input_sha256 = Some(observed_raw_input_sha256);

        flush_batch(
            &push_service,
            &scraper_candidates,
            vec![
                queued(item(first_listing_source_id, "same-product-id"), first_meta),
                queued(
                    item(second_listing_source_id, "same-product-id"),
                    meta(
                        second_listing_source_id,
                        "https://second.example/product",
                        "second",
                    ),
                ),
            ],
            0,
        )
        .await;
    }

    #[tokio::test]
    async fn should_log_one_debug_unchanged_outcome_with_the_scrape_telemetry_when_a_page_is_unchanged()
     {
        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/product/unchanged").unwrap(),
        );
        let mut scraper = MockScraperService::new();
        scraper.expect_scrape().once().returning(|_| {
            Box::pin(async {
                ScrapeOutcome {
                    result: Ok(None),
                    scrape_health: DomainFetchHealth::Responsive,
                    fetch_failure: None,
                    telemetry: ScrapeTelemetry {
                        http_status: Some(200),
                        fetch_ms: Some(12),
                        process_ms: Some(3),
                        ..Default::default()
                    },
                }
            })
        });
        let ctx = scrape_candidate_context(MockScraperCandidateService::new(), scraper);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.skipped, "an unchanged page still counts as skipped");
        let outcomes = events.named("crawler.scraper.url_outcome");
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].level, tracing::Level::DEBUG);
        assert_eq!(outcomes[0].field("outcome"), Some("unchanged"));
        assert_eq!(outcomes[0].field("http_status"), Some("200"));
        assert_eq!(outcomes[0].field("fetch_ms"), Some("12"));
        assert_eq!(outcomes[0].field("domain"), Some("example.com"));
        assert_eq!(
            outcomes[0].field("listing_source_name"),
            Some("Example Shop")
        );
    }

    #[tokio::test]
    async fn should_log_a_batch_that_persisted_nothing_at_debug_when_raw_capture_flushes_idle() {
        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let mut push_service = MockProductListingRawCaptureService::new();
        push_service
            .expect_capture()
            .returning(|_| Box::pin(async { Vec::new() }));
        let push_service: Arc<dyn ProductListingRawCaptureService> = Arc::new(push_service);
        let scraper_candidates: Arc<dyn ScraperCandidateService> =
            Arc::new(MockScraperCandidateService::new());

        flush_batch(&push_service, &scraper_candidates, Vec::new(), 0).await;

        let batches = events.named("crawler.raw_capture.batch");
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].level, tracing::Level::DEBUG);
    }

    #[tokio::test]
    async fn should_log_a_batch_that_persisted_something_at_info_when_raw_capture_flushes() {
        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let listing_source_id = ListingSourceId::new();
        let mut push_service = MockProductListingRawCaptureService::new();
        push_service
            .expect_capture()
            .returning(|_| Box::pin(async { vec![ProductListingRawCaptureOutcome::Persisted] }));
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let push_service: Arc<dyn ProductListingRawCaptureService> = Arc::new(push_service);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);

        flush_batch(
            &push_service,
            &scraper_candidates,
            vec![queued(
                item(listing_source_id, "product"),
                meta(listing_source_id, "https://first.example/product", "hash"),
            )],
            0,
        )
        .await;

        let batches = events.named("crawler.raw_capture.batch");
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].level, tracing::Level::INFO);
        assert_eq!(batches[0].field("persisted_count"), Some("1"));
    }

    /// The batch's counters decide what a URL's one outcome log says.
    #[test]
    fn should_name_each_candidate_outcome_by_the_counters_that_describe_it() {
        let waiting = ScrapeCandidateOutcome {
            awaited_schema_review: Some(CrawlerReviewId::new()),
            ..Default::default()
        };
        let errored = ScrapeCandidateOutcome {
            errored: true,
            failure_kind: Some("HttpError".to_owned()),
            ..Default::default()
        };

        let named = [
            (ScrapeCandidateOutcome::default(), "unchanged"),
            (unchanged_page_outcome(), "unchanged"),
            (
                skipped_outcome(SkipReason::DuplicateUrl),
                "skipped:duplicate_url",
            ),
            (errored, "failed:HttpError"),
            (errored_outcome("RemovalInput"), "failed:RemovalInput"),
            (waiting, "awaiting_schema_review"),
        ]
        .map(|(outcome, label)| (outcome.url_outcome().label(), label));

        for (actual, expected) in named {
            assert_eq!(actual, expected);
        }
        assert_eq!(
            skipped_outcome(SkipReason::DuplicateUrl)
                .url_outcome()
                .skip_label(),
            "duplicate_url"
        );
        assert_eq!(
            unchanged_page_outcome().url_outcome().skip_label(),
            "unchanged_page"
        );
    }

    #[tokio::test]
    async fn should_not_mark_missing_source_capture_as_persisted_or_failed() {
        let listing_source_id = ListingSourceId::new();
        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture.expect_capture().once().returning(|products| {
            assert_eq!(products.len(), 1);
            Box::pin(async { vec![ProductListingRawCaptureOutcome::DiscardedMissingSource] })
        });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates.expect_mark_as_scraped().never();
        scraper_candidates.expect_mark_scraper_failure().never();

        let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);
        flush_batch(
            &raw_capture,
            &scraper_candidates,
            vec![queued(
                item(listing_source_id, "deleted-source"),
                meta(
                    listing_source_id,
                    "https://deleted.example/product",
                    "deleted-source",
                ),
            )],
            0,
        )
        .await;
    }

    #[tokio::test]
    async fn should_not_move_a_redirected_url_when_raw_capture_fails() {
        let listing_source_id = ListingSourceId::new();
        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture.expect_capture().once().returning(|_| {
            Box::pin(async { vec![ProductListingRawCaptureOutcome::RetryableFailure] })
        });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates.expect_mark_as_scraped().never();
        scraper_candidates.expect_move_redirected_url().never();

        let mut redirected = meta(listing_source_id, "https://example.com/product/old", "old");
        redirected.effective_url = url::Url::parse("https://example.com/product/new").unwrap();
        let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);
        flush_batch(
            &raw_capture,
            &scraper_candidates,
            vec![queued(item(listing_source_id, "SKU-123"), redirected)],
            0,
        )
        .await;
    }

    #[tokio::test]
    async fn should_default_missing_raw_capture_results_to_failure() {
        let first_listing_source_id = ListingSourceId::new();
        let second_listing_source_id = ListingSourceId::new();
        let first_url = url::Url::parse("https://first.example/product").unwrap();
        let mut push_service = MockProductListingRawCaptureService::new();
        push_service.expect_capture().once().returning(|products| {
            assert_eq!(products.len(), 2);
            Box::pin(async { vec![ProductListingRawCaptureOutcome::Persisted] })
        });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .once()
            .withf(move |completion| {
                completion.listing_source_id == first_listing_source_id
                    && completion.url == first_url
                    && completion.hash == "first"
                    && completion.expected_last_captured_raw_input_sha256.is_none()
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let push_service: Arc<dyn ProductListingRawCaptureService> = Arc::new(push_service);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);

        flush_batch(
            &push_service,
            &scraper_candidates,
            vec![
                queued(
                    item(first_listing_source_id, "first"),
                    meta(
                        first_listing_source_id,
                        "https://first.example/product",
                        "first",
                    ),
                ),
                queued(
                    item(second_listing_source_id, "second"),
                    meta(
                        second_listing_source_id,
                        "https://second.example/product",
                        "second",
                    ),
                ),
            ],
            0,
        )
        .await;
    }

    #[tokio::test]
    async fn should_apply_backpressure_when_raw_capture_queue_is_full() {
        let (command_tx, mut command_rx) = mpsc::channel::<QueuedRawCapture>(1);
        let listing_source_id = ListingSourceId::new();

        enqueue_raw_capture(
            &command_tx,
            (
                item(listing_source_id, "first"),
                meta(
                    listing_source_id,
                    "https://example.com/product/first",
                    "first",
                ),
            ),
        )
        .await
        .expect("first enqueue must fit");

        let second_tx = command_tx.clone();
        let second = tokio::spawn(async move {
            enqueue_raw_capture(
                &second_tx,
                (
                    item(listing_source_id, "second"),
                    meta(
                        listing_source_id,
                        "https://example.com/product/second",
                        "second",
                    ),
                ),
            )
            .await
        });

        tokio::task::yield_now().await;
        assert!(
            !second.is_finished(),
            "second enqueue must wait while the bounded queue is full"
        );

        assert!(command_rx.recv().await.is_some());

        let result = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .expect("second enqueue must unblock")
            .expect("second enqueue task must join");

        assert!(result.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn should_flush_partial_batch_at_maximum_age() {
        let push_calls = Arc::new(AtomicUsize::new(0));
        let push_calls_for_mock = Arc::clone(&push_calls);

        let mut push_service = MockProductListingRawCaptureService::new();
        push_service
            .expect_capture()
            .once()
            .returning(move |products| {
                push_calls_for_mock.fetch_add(1, Ordering::SeqCst);
                let len = products.len();
                Box::pin(async move { vec![ProductListingRawCaptureOutcome::Persisted; len] })
            });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .once()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let (tx, rx) = mpsc::channel(2);
        let collector = tokio::spawn(run_raw_capture_collector(
            rx,
            Arc::new(push_service),
            Arc::new(scraper_candidates),
            10,
            Duration::from_secs(5),
        ));

        let listing_source_id = ListingSourceId::new();
        enqueue_raw_capture(
            &tx,
            (
                item(listing_source_id, "one"),
                meta(listing_source_id, "https://example.com/product/one", "one"),
            ),
        )
        .await
        .expect("enqueue must succeed");

        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::task::yield_now().await;

        assert_eq!(push_calls.load(Ordering::SeqCst), 1);

        drop(tx);
        collector.await.expect("collector task must join");
    }

    #[tokio::test]
    async fn should_flush_final_partial_batch_when_raw_capture_channel_closes() {
        let push_calls = Arc::new(AtomicUsize::new(0));
        let push_calls_for_mock = Arc::clone(&push_calls);

        let mut push_service = MockProductListingRawCaptureService::new();
        push_service
            .expect_capture()
            .once()
            .returning(move |products| {
                assert_eq!(products.len(), 2);
                push_calls_for_mock.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    vec![
                        ProductListingRawCaptureOutcome::Persisted,
                        ProductListingRawCaptureOutcome::Persisted,
                    ]
                })
            });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .times(2)
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let (tx, rx) = mpsc::channel(2);
        let collector = tokio::spawn(run_raw_capture_collector(
            rx,
            Arc::new(push_service),
            Arc::new(scraper_candidates),
            10,
            Duration::from_secs(5),
        ));

        let listing_source_id = ListingSourceId::new();
        enqueue_raw_capture(
            &tx,
            (
                item(listing_source_id, "one"),
                meta(listing_source_id, "https://example.com/product/one", "one"),
            ),
        )
        .await
        .expect("first enqueue must succeed");
        enqueue_raw_capture(
            &tx,
            (
                item(listing_source_id, "two"),
                meta(listing_source_id, "https://example.com/product/two", "two"),
            ),
        )
        .await
        .expect("second enqueue must succeed");

        drop(tx);
        collector.await.expect("collector task must join");

        assert_eq!(push_calls.load(Ordering::SeqCst), 1);
    }

    fn get_candidates_once_by_source<F>(
        build_candidates: F,
    ) -> impl Fn(i64, i64, &[ListingSourceId]) -> ScraperCandidateResultFuture + Send + Sync + 'static
    where
        F: Fn() -> Vec<ScraperCandidate> + Send + Sync + 'static,
    {
        move |_, _, excluded_sources| {
            let excluded_sources: HashSet<ListingSourceId> =
                excluded_sources.iter().copied().collect();
            let candidates = build_candidates();
            Box::pin(async move {
                Ok(candidates
                    .into_iter()
                    .filter(|candidate| !excluded_sources.contains(&candidate.listing_source_id))
                    .collect())
            })
        }
    }

    fn expect_due_url_count(scraper_candidates: &mut MockScraperCandidateService, due_urls: u64) {
        scraper_candidates
            .expect_count_due_urls()
            .returning(move || Box::pin(async move { Ok(due_urls) }));
        expect_no_declared_copies_to_rearm(scraper_candidates);
    }

    fn expect_no_declared_copies_to_rearm(scraper_candidates: &mut MockScraperCandidateService) {
        scraper_candidates
            .expect_rearm_declared_copies_of_gone_carriers()
            .returning(|| Box::pin(async { Ok(Vec::new()) }));
    }

    fn scraper_job(
        config: CrawlerCronConfig,
        mut scraper_candidates: MockScraperCandidateService,
        scraper_service: MockScraperService,
    ) -> CrawlerCronJob {
        expect_due_url_count(&mut scraper_candidates, 0);
        let (spider_candidates, spider_service) = empty_spider_dependencies();

        CrawlerCronJob::new(
            config,
            Arc::new(LocalLockManager::new()),
            Box::new(spider_candidates),
            Box::new(spider_service),
            Box::new(scraper_candidates),
            Box::new(scraper_service),
            noop_listing_source_registration(),
            no_raw_capture_service(),
        )
    }

    /// `outcome` with its new removal captured at once, as a batch whose mass-removal guard
    /// admits it does.
    async fn capture_new_removal_now(
        outcome: ScrapeCandidateOutcome,
        ctx: &ScrapeBatchContext,
    ) -> ScrapeCandidateOutcome {
        match outcome.removal {
            Some(CandidateRemoval::New(removal)) => capture_new_removal(ctx, *removal).await,
            _ => outcome,
        }
    }

    /// Scrapes `candidate` alone and captures a new removal at once.
    pub(super) async fn scrape_candidate(
        candidate: ScraperCandidate,
        ctx: &ScrapeBatchContext,
    ) -> ScrapeCandidateOutcome {
        capture_new_removal_now(
            scrape_candidate_in_batch(candidate, ctx, &BatchEvidence::default()).await,
            ctx,
        )
        .await
    }

    /// The removal of `candidate` a 404 answer showed.
    fn gone(candidate: &ScraperCandidate) -> ListingRemoval {
        ListingRemoval {
            url: candidate.url.clone(),
            details: "HTTP status 404".to_owned(),
            evidence: RemovalEvidence::gone_status(404),
            removed_by_templates: Vec::new(),
            retired_as_duplicate: None,
        }
    }

    /// A candidate service whose ListingSource stores no other URL under the scraped identity,
    /// so a scraped page is captured.
    fn scraper_candidates_without_identity_carrier() -> MockScraperCandidateService {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_identity_carrier()
            .returning(|_, _, _| Box::pin(async { Ok(None) }));
        scraper_candidates
    }

    pub(super) fn scrape_candidate_context(
        scraper_candidates: MockScraperCandidateService,
        scraper_service: MockScraperService,
    ) -> ScrapeBatchContext {
        let (command_tx, _command_rx) = tokio::sync::mpsc::channel(1);

        ScrapeBatchContext {
            scraper: Arc::new(scraper_service),
            scraper_candidates: Arc::new(scraper_candidates),
            lock_manager: Arc::new(LocalLockManager::new()),
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id: ListingSourceId::new(),
            crawl_host: "example.com".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        }
    }

    #[tokio::test]
    async fn should_defer_a_contended_scraper_batch_without_losing_candidates() {
        let mut candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/product/1").unwrap(),
        );
        candidate.is_circuit_probe = true;
        let listing_source_id = candidate.listing_source_id;
        let lock_manager = Arc::new(LocalLockManager::new());
        let held_lock =
            WorkLock::try_acquire(&lock_manager, WorkLockScope::Scraper, listing_source_id)
                .expect("test must hold the scraper ListingSource lock before scheduling");

        let (command_tx, _command_rx) = tokio::sync::mpsc::channel(1);
        let first_context = ScrapeBatchContext {
            scraper: Arc::new(MockScraperService::new()),
            scraper_candidates: Arc::new(MockScraperCandidateService::new()),
            lock_manager: Arc::clone(&lock_manager),
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id,
            crawl_host: "example.com".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        };

        let deferred = scrape_batch_candidates(vec![candidate], first_context).await;
        assert!(deferred.deferred);
        assert_eq!(deferred.deferred_urls, 1);
        assert_eq!(deferred.succeeded, 0);
        assert_eq!(deferred.failed, 0);
        assert_eq!(deferred.skipped, 0);

        drop(held_lock);

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .once()
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));
        let (command_tx, _command_rx) = tokio::sync::mpsc::channel(1);
        let retry_context = ScrapeBatchContext {
            scraper: Arc::new(scraper_service),
            scraper_candidates: Arc::new(MockScraperCandidateService::new()),
            lock_manager,
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id,
            crawl_host: "example.com".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        };

        let mut retry_candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/product/1").unwrap(),
        );
        retry_candidate.is_circuit_probe = true;
        retry_candidate.listing_source_id = listing_source_id;
        let retried = scrape_batch_candidates(vec![retry_candidate], retry_context).await;
        assert!(!retried.deferred);
        assert_eq!(retried.skipped, 1);
    }

    /// A Shopify shop limits each shop, so its scrape batch waits while its crawl has the shop's
    /// request turn instead of adding its requests to the crawl's.
    #[tokio::test]
    async fn should_defer_a_scrape_batch_while_a_crawl_has_the_shops_request_turn() {
        crate::network::politeness::observe_resolution(
            "turn-batch-shop.example",
            &[std::net::SocketAddr::from(([23, 227, 38, 65], 443))],
        );
        let candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://turn-batch-shop.example/product/1").unwrap(),
        );
        let listing_source_id = candidate.listing_source_id;
        let lock_manager = Arc::new(LocalLockManager::new());
        let _crawl_turn = ShopRequestTurn::try_acquire(
            &lock_manager,
            listing_source_id,
            "turn-batch-shop.example",
        )
        .expect("test must hold the shop's request turn before scheduling");
        let (command_tx, _command_rx) = tokio::sync::mpsc::channel(1);
        let context = ScrapeBatchContext {
            scraper: Arc::new(MockScraperService::new()),
            scraper_candidates: Arc::new(MockScraperCandidateService::new()),
            lock_manager,
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id,
            crawl_host: "turn-batch-shop.example".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        };

        let deferred = scrape_batch_candidates(vec![candidate], context).await;

        assert!(deferred.deferred);
        assert_eq!(deferred.deferred_urls, 1);
        assert_eq!(deferred.deferred_reasons.get("shop_request_turn"), Some(&1));
        assert_eq!(deferred.succeeded + deferred.failed + deferred.skipped, 0);
    }

    #[tokio::test]
    async fn should_scrape_a_source_while_the_spider_holds_its_own_source_lock() {
        let url = url::Url::parse("https://example.com/product/1").unwrap();
        let candidate = scraper_candidate("ListingSource", url.clone());
        let listing_source_id = candidate.listing_source_id;
        let lock_manager = Arc::new(LocalLockManager::new());
        let _spider_lock =
            WorkLock::try_acquire(&lock_manager, WorkLockScope::Spider, listing_source_id)
                .expect("test must hold the spider ListingSource lock before scheduling");

        let raw_input = crawler_verified_removal_input(&url)
            .unwrap_or_else(|error| panic!("test raw input: {error}"));
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .once()
            .return_once(move |_| {
                Box::pin(async move {
                    scrape_outcome(Ok(Some(ScrapedProduct {
                        page_declarations: Default::default(),
                        acquired_at: time::OffsetDateTime::now_utc(),
                        raw_input,
                        hash: "hash".to_owned(),
                        schema_fingerprint: "schema".to_owned(),
                        raw_input_sha256: vec![7; 32],
                        effective_url: url::Url::parse("https://example.com/product/1").unwrap(),
                        source_listing_id: "ListingSource".to_owned(),
                        extracted_source_listing_id: None,
                        title: Some("Chair".to_owned()),
                    })))
                })
            });
        let (command_tx, mut command_rx) = tokio::sync::mpsc::channel(1);
        let context = ScrapeBatchContext {
            scraper: Arc::new(scraper_service),
            scraper_candidates: Arc::new(scraper_candidates_without_identity_carrier()),
            lock_manager,
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id,
            crawl_host: "example.com".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        };

        let outcome = scrape_batch_candidates(vec![candidate], context).await;
        assert!(!outcome.deferred);
        assert_eq!(outcome.deferred_urls, 0);
        assert_eq!(outcome.skipped, 0);
        assert_eq!(outcome.succeeded, 1);
        let queued = command_rx
            .try_recv()
            .expect("scrape under a held spider lock must queue its raw capture");
        let RawCaptureSuccessAction::MarkScraped(meta) = queued.request.on_success else {
            panic!("scrape under a held spider lock must queue a scrape completion");
        };
        assert_eq!(meta.original_url, url);
    }

    #[tokio::test]
    async fn should_skip_scraper_candidates_when_authoritative_scope_refresh_fails() {
        let mut source = MockListingSourceRegistrationSource::new();
        source
            .expect_fetch_registered_listing_sources()
            .once()
            .returning(|| {
                Box::pin(async {
                    Err(ListingSourceSyncError::FetchError(
                        "business unavailable".to_owned(),
                    ))
                })
            });
        let registration = ListingSourceRegistrationService::new(
            Box::new(source),
            Box::new(MockListingSourceRegistrationRepository::new()),
        );
        let (spider_candidates, spider_service) = empty_spider_dependencies();

        let job = CrawlerCronJob::new(
            CrawlerCronConfig::default(),
            Arc::new(LocalLockManager::new()),
            Box::new(spider_candidates),
            Box::new(spider_service),
            Box::new(MockScraperCandidateService::new()),
            Box::new(MockScraperService::new()),
            registration,
            no_raw_capture_service(),
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_run_scraper_candidates_and_push_products() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![scraper_candidate(
                    "Test ListingSource",
                    url::Url::parse("https://example.com/product/1").unwrap(),
                )]
            }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        assert_eq!(job.scraper_perf.snapshot(), (0, 0));
    }

    /// A shared platform's batches beyond its maximum are deferred to the next pass once the
    /// pass has no other candidate, so the platform never keeps the pass open.
    #[tokio::test]
    async fn should_defer_the_batches_a_full_shared_group_holds_back_when_no_candidate_is_left() {
        let hosts = (0..5)
            .map(|index| format!("pass-shop-{index}.shopnetzwerk.com"))
            .collect();

        assert_pass_defers_shared_group_batches(CrawlerCronConfig::default(), hosts, 4).await;
    }

    #[tokio::test]
    async fn should_defer_the_shopify_batches_beyond_the_configured_maximum() {
        let hosts: Vec<String> = (0..5)
            .map(|index| format!("pass-shopify-{index}.example"))
            .collect();
        for (index, host) in hosts.iter().enumerate() {
            crate::network::politeness::observe_resolution(
                host,
                &[std::net::SocketAddr::from((
                    [23, 227, 38, 80 + index as u8],
                    443,
                ))],
            );
        }
        let config = CrawlerCronConfig {
            shopify_scraper_batches: std::num::NonZeroUsize::new(2).unwrap(),
            ..CrawlerCronConfig::default()
        };

        assert_pass_defers_shared_group_batches(config, hosts, 2).await;
    }

    /// Runs one pass over a one-URL batch per host, all of one shared group, and asserts that
    /// only `scraped` of them run and the pass defers the rest as `shared_group_full`.
    async fn assert_pass_defers_shared_group_batches(
        config: CrawlerCronConfig,
        hosts: Vec<String>,
        scraped: usize,
    ) {
        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let total = hosts.len();
        let deferred = total - scraped;
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                hosts
                    .iter()
                    .map(|host| {
                        scraper_candidate(
                            "Shared platform shop",
                            url::Url::parse(&format!("https://{host}/product/1")).unwrap(),
                        )
                    })
                    .collect()
            }));
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(scraped)
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));
        let job = scraper_job(
            CrawlerCronConfig {
                scraper_domain_delay: Duration::ZERO,
                ..config
            },
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        let passes = events.named(PASS_COMPLETED_EVENT);
        assert_eq!(passes.len(), 1);
        for (field, expected) in [
            ("total", total.to_string()),
            ("deferred_urls", deferred.to_string()),
            ("deferred_batches", deferred.to_string()),
            (
                "deferred_reasons",
                format!(r#"{{"shared_group_full":{deferred}}}"#),
            ),
        ] {
            assert_eq!(passes[0].field(field), Some(expected.as_str()), "{field}");
        }
        let batches = events.named(BATCH_FINISHED_EVENT);
        assert_eq!(
            batches.len(),
            total,
            "every batch, run or deferred, is logged"
        );
        assert_eq!(
            batches
                .iter()
                .filter(
                    |batch| batch.field("deferred_reasons") == Some(r#"{"shared_group_full":1}"#)
                )
                .count(),
            deferred
        );
        for batch in batches
            .iter()
            .filter(|batch| batch.field("deferred_urls") == Some("1"))
        {
            assert_eq!(batch.field("processed_urls"), Some("0"));
            assert_eq!(batch.field("elapsed_ms"), Some("0"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_log_what_a_batch_scraped_in_its_time_when_the_configured_budget_stops_it() {
        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let (candidates, listing_source_id) = source_batch("slow-shop.example", 3);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || candidates.clone()));
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().times(2).returning(|_| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                successful_scrape_outcome()
            })
        });
        let job = scraper_job(
            CrawlerCronConfig {
                scraper_domain_delay: Duration::ZERO,
                scraper_batch_time_budget: Duration::from_secs(3),
                ..CrawlerCronConfig::default()
            },
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        let batches = events.named(BATCH_FINISHED_EVENT);
        assert_eq!(batches.len(), 1);
        let batch = &batches[0];
        assert_eq!(batch.level, tracing::Level::INFO);
        let listing_source_id = listing_source_id.to_string();
        for (field, expected) in [
            ("listing_source_id", listing_source_id.as_str()),
            ("domain", "slow-shop.example"),
            ("processed_urls", "2"),
            ("scraped_pages", "2"),
            ("deferred_urls", "1"),
            ("deferred_reasons", r#"{"time_budget":1}"#),
        ] {
            assert_eq!(batch.field(field), Some(expected), "{field}");
        }
        let elapsed_ms: u64 = batch
            .field("elapsed_ms")
            .and_then(|elapsed| elapsed.parse().ok())
            .unwrap_or_else(|| panic!("elapsed_ms is a number: {batch:?}"));
        assert!(
            (4_000..5_000).contains(&elapsed_ms),
            "two two-second scrapes: {elapsed_ms}"
        );
    }

    #[tokio::test]
    async fn should_apply_durable_retry_cooldown_after_final_fetch_failure() {
        let before = time::OffsetDateTime::now_utc();
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![scraper_candidate(
                    "Test ListingSource",
                    url::Url::parse("https://example.com/product/1").unwrap(),
                )]
            }));
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                let expected_cooldown = durable_retry_cooldown_for(NetworkErrorKind::Timeout);
                let expected_from =
                    before + time::Duration::seconds(expected_cooldown.as_secs() as i64);
                let expected_until = time::OffsetDateTime::now_utc()
                    + time::Duration::seconds(expected_cooldown.as_secs() as i64)
                    + time::Duration::seconds(1);
                request.url_failure.status_code.is_none()
                    && request.url_failure.next_retry_at >= expected_from
                    && request.url_failure.next_retry_at <= expected_until
                    && request
                        .url_failure
                        .expected_last_captured_raw_input_sha256
                        .is_none()
                    && request.expected_scrape_health.scrape_failure_streak == 0
                    && request.scrape_error_kind
                        == crate::network::policy::DomainFailureKind::Timeout
                    && request.scrape_status_code.is_none()
                    // A single timeout is evidence, not an open circuit.
                    && request.next_scrape_at.is_none()
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: crate::network::policy::NetworkErrorKind::Timeout,
                    details: "timeout".to_string(),
                }))
            })
        });

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        assert_eq!(job.scraper_perf.snapshot(), (0, 0));
    }

    /// Slow-host failures (timeouts, connection failures, DNS timeouts) open
    /// the scrape circuit only on sustained evidence; see
    /// `docs/crawler/scheduling-and-retries.md`, scraper circuits.
    mod slow_host_circuits {
        use super::*;

        fn timeout_error(url: url::Url) -> ScraperError {
            ScraperError::HttpError {
                url,
                kind: NetworkErrorKind::Timeout,
                details: "timeout".to_owned(),
            }
        }

        /// Reports the streak the persisted write would hold, like the
        /// Postgres adapter does.
        fn applied_with_next_streak(
            request: &ScrapeCircuitOpenRequest,
        ) -> Result<ScrapeCircuitOpenOutcome, sqlx::Error> {
            Ok(ScrapeCircuitOpenOutcome {
                url_failure: CrawlerUrlWriteOutcome::Applied,
                scrape_circuit: CrawlerUrlWriteOutcome::Applied,
                persisted_failure_streak: Some(next_scrape_failure_streak(
                    &request.expected_scrape_health,
                    request.scrape_error_kind,
                )),
            })
        }

        /// A scraper that times out on every URL except those in `responsive`.
        fn scraper_timing_out_except(responsive: &[usize]) -> MockScraperService {
            let responsive = responsive.to_vec();
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(move |request| {
                let index = request
                    .url
                    .path_segments()
                    .and_then(|mut segments| segments.next_back())
                    .and_then(|segment| segment.parse::<usize>().ok())
                    .expect("test URLs end in their index");
                let url = request.url;
                let responds = responsive.contains(&index);
                Box::pin(async move {
                    if responds {
                        ScrapeOutcome {
                            result: Ok(None),
                            scrape_health: DomainFetchHealth::Responsive,
                            fetch_failure: None,
                            telemetry: Default::default(),
                        }
                    } else {
                        scrape_outcome(Err(timeout_error(url)))
                    }
                })
            });
            scraper_service
        }

        #[tokio::test]
        async fn should_continue_the_batch_after_a_single_timeout() {
            let (candidates, listing_source_id) = source_batch("slow-once.example.com", 3);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_fetch_failure_and_open_scrape_circuit()
                .once()
                .withf(|request| {
                    request.scrape_error_kind == DomainFailureKind::Timeout
                        && request.next_scrape_at.is_none()
                })
                .returning(|request| {
                    let outcome = applied_with_next_streak(&request);
                    Box::pin(async move { outcome })
                });
            scraper_candidates
                .expect_close_scrape_circuit()
                .once()
                .withf(|_, expected| {
                    expected.scrape_failure_streak == 1
                        && expected.last_scrape_error_kind.as_deref() == Some("TIMEOUT")
                        && expected.next_scrape_at.is_none()
                })
                .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

            let outcome = scrape_batch_candidates(
                candidates,
                batch_context_of(
                    scraper_candidates,
                    scraper_timing_out_except(&[2, 3]),
                    listing_source_id,
                    Duration::from_secs(60),
                ),
            )
            .await;

            assert_eq!(outcome.failed, 1);
            assert_eq!(outcome.skipped, 2, "the responsive URLs ran");
            assert_eq!(
                outcome.scraped_pages,
                ScrapedPages {
                    unchanged: 2,
                    ..ScrapedPages::default()
                },
                "the unchanged pages count as scraped, the timeout does not"
            );
        }

        #[tokio::test]
        async fn should_open_the_circuit_on_the_second_consecutive_timeout() {
            let (candidates, listing_source_id) = source_batch("slow-twice.example.com", 3);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_fetch_failure_and_open_scrape_circuit()
                .times(2)
                .withf(|request| {
                    request.scrape_error_kind == DomainFailureKind::Timeout
                        && match request.expected_scrape_health.scrape_failure_streak {
                            0 => request.next_scrape_at.is_none(),
                            1 => {
                                request
                                    .expected_scrape_health
                                    .last_scrape_error_kind
                                    .as_deref()
                                    == Some("TIMEOUT")
                                    && request.next_scrape_at.is_some()
                            }
                            _ => false,
                        }
                })
                .returning(|request| {
                    let outcome = applied_with_next_streak(&request);
                    Box::pin(async move { outcome })
                });

            let outcome = scrape_batch_candidates(
                candidates,
                batch_context_of(
                    scraper_candidates,
                    scraper_timing_out_except(&[]),
                    listing_source_id,
                    Duration::from_secs(60),
                ),
            )
            .await;

            assert_eq!(outcome.failed, 2);
            assert_eq!(outcome.skipped, 1, "the batch stops once the circuit opens");
        }

        #[tokio::test]
        async fn should_open_the_circuit_on_a_timeout_after_evidence_from_an_earlier_pass() {
            let (mut candidates, listing_source_id) = source_batch("slow-again.example.com", 2);
            for candidate in &mut candidates {
                candidate.scrape_health = ScrapeHealthSnapshot {
                    scrape_failure_streak: 1,
                    last_scrape_error_kind: Some("TIMEOUT".to_owned()),
                    next_scrape_at: None,
                };
            }
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_fetch_failure_and_open_scrape_circuit()
                .once()
                .withf(|request| {
                    request.expected_scrape_health.scrape_failure_streak == 1
                        && request.next_scrape_at.is_some()
                })
                .returning(|request| {
                    let outcome = applied_with_next_streak(&request);
                    Box::pin(async move { outcome })
                });

            let outcome = scrape_batch_candidates(
                candidates,
                batch_context_of(
                    scraper_candidates,
                    scraper_timing_out_except(&[]),
                    listing_source_id,
                    Duration::from_secs(60),
                ),
            )
            .await;

            assert_eq!(outcome.failed, 1);
            assert_eq!(outcome.skipped, 1);
        }

        #[tokio::test]
        async fn should_open_the_circuit_when_half_of_the_batch_times_out() {
            let (candidates, listing_source_id) = source_batch("slow-half.example.com", 7);
            let mut scraper_candidates = MockScraperCandidateService::new();
            // URLs 1 and 3 time out and are recorded; the responsive URLs 2 and 4
            // clear the evidence; URL 5 is the third timeout of five attempts.
            scraper_candidates
                .expect_mark_fetch_failure_and_open_scrape_circuit()
                .times(3)
                .withf(|request| {
                    request.expected_scrape_health.scrape_failure_streak == 0
                        && (request.url_failure.url.path() == "/product/5")
                            == request.next_scrape_at.is_some()
                })
                .returning(|request| {
                    let outcome = applied_with_next_streak(&request);
                    Box::pin(async move { outcome })
                });
            scraper_candidates
                .expect_close_scrape_circuit()
                .times(2)
                .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

            let outcome = scrape_batch_candidates(
                candidates,
                batch_context_of(
                    scraper_candidates,
                    scraper_timing_out_except(&[2, 4]),
                    listing_source_id,
                    Duration::from_secs(60),
                ),
            )
            .await;

            assert_eq!(outcome.failed, 3);
            assert_eq!(
                outcome.skipped,
                2 + 2,
                "two responsive URLs, two never attempted"
            );
        }
    }

    #[tokio::test]
    async fn should_mark_removed_url_active_only_after_raw_capture() {
        let url = url::Url::parse("https://example.com/product/removed").unwrap();
        let candidate = scraper_candidate("ListingSource", url.clone());
        let listing_source_id = candidate.listing_source_id;
        let mut forgetting = MockScraperCandidateService::new();
        forgetting
            .expect_forget_capture_before_removal()
            .once()
            .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let ctx = scrape_candidate_context(forgetting, MockScraperService::new());
        let outcome = capture_new_removal_now(
            handle_verified_removal(&candidate, &ctx, gone(&candidate)).await,
            &ctx,
        )
        .await;
        let request = outcome.capture.expect("removal must be queued for capture");

        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture
            .expect_capture()
            .once()
            .withf(move |observations| {
                observations.len() == 1
                    && observations[0].command.listing_source_id == listing_source_id
                    && observations[0].command.source_record_key
                        == "https://example.com/product/removed"
                    && observations[0].command.input.operation()
                        == product_listing_normalization::RawProductListingOperation::Delete
            })
            .returning(|_| Box::pin(async { vec![ProductListingRawCaptureOutcome::Persisted] }));

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_removed()
            .once()
            .withf(move |completion| {
                completion.listing_source_id == listing_source_id
                    && completion.url.as_str() == "https://example.com/product/removed"
                    && completion.raw_input_sha256.len() == 32
                    && completion.expected_last_captured_raw_input_sha256.is_none()
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);
        flush_batch(
            &raw_capture,
            &scraper_candidates,
            vec![QueuedRawCapture {
                request,
                enqueued_at: tokio::time::Instant::now(),
            }],
            0,
        )
        .await;
    }

    /// A sold page used to be captured again to enter `DORMANT_SOLD`; every capture is
    /// now recorded `ACTIVE`, so an unchanged sold observation only refreshes metadata.
    #[tokio::test]
    async fn should_record_an_unchanged_sold_observation_active_without_raw_capture() {
        let url = url::Url::parse("https://example.com/product/sold").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        candidate.last_captured_raw_input_sha256 = Some(vec![3; 32]);

        let raw_input = crawler_verified_removal_input(&url)
            .unwrap_or_else(|error| panic!("test raw input: {error}"));
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .once()
            .return_once(move |request| {
                assert_eq!(
                    request.expected_last_captured_raw_input_sha256.as_deref(),
                    Some(&[3; 32][..])
                );
                Box::pin(async move {
                    scrape_outcome(Ok(Some(ScrapedProduct {
                        page_declarations: Default::default(),
                        acquired_at: time::OffsetDateTime::now_utc(),
                        raw_input,
                        hash: "sold-hash".to_owned(),
                        schema_fingerprint: "sold-schema".to_owned(),
                        raw_input_sha256: vec![3; 32],
                        effective_url: url::Url::parse("https://example.com/product/sold").unwrap(),
                        source_listing_id: "ListingSource".to_owned(),
                        extracted_source_listing_id: None,
                        title: Some("Chair".to_owned()),
                    })))
                })
            });

        let mut scraper_candidates = scraper_candidates_without_identity_carrier();
        scraper_candidates
            .expect_mark_as_scraped()
            .once()
            .withf(|completion| {
                completion.disposition == CrawlerDisposition::Active
                    && completion
                        .expected_last_captured_raw_input_sha256
                        .as_deref()
                        == Some(&[3_u8; 32][..])
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.capture.is_none());
        assert!(!outcome.errored);
        assert_eq!(outcome.url_outcome(), UrlOutcome::Unchanged);
    }

    #[tokio::test]
    async fn should_capture_redirected_observation_on_the_original_raw_stream() {
        let acquired_at = time::OffsetDateTime::now_utc() - time::Duration::hours(1);
        let original_url = url::Url::parse("https://example.com/product/old").unwrap();
        let effective_url = url::Url::parse("https://example.com/product/new").unwrap();
        let candidate = scraper_candidate("ListingSource", original_url.clone());
        let raw_input = crawler_verified_removal_input(&effective_url)
            .unwrap_or_else(|error| panic!("test raw input: {error}"));

        let mut scraper_candidates = scraper_candidates_without_identity_carrier();
        scraper_candidates.expect_mark_as_scraped().never();
        let ctx = scrape_candidate_context(scraper_candidates, MockScraperService::new());

        let outcome = handle_successful_scrape(
            &candidate,
            &ctx,
            ScrapedProduct {
                page_declarations: Default::default(),
                acquired_at,
                raw_input,
                effective_url: effective_url.clone(),
                source_listing_id: "SKU-123".to_owned(),
                extracted_source_listing_id: None,
                title: Some("Chair".to_owned()),
                hash: "redirect-hash".to_owned(),
                schema_fingerprint: "redirect-schema".to_owned(),
                raw_input_sha256: vec![9; 32],
            },
        )
        .await;

        let request = outcome.capture.expect("redirect must queue raw capture");
        assert_eq!(Some(acquired_at), request.item.command.source_occurred_at);
        assert_eq!(
            request.item.command.source_record_key,
            original_url.as_str(),
            "the raw stream remains the pre-redirect crawler URL"
        );
        assert!(
            request
                .item
                .command
                .input
                .source_payload()
                .value()
                .to_string()
                .contains(effective_url.as_str()),
            "the captured raw input must retain the effective redirect URL"
        );
    }

    /// A scrape that ends at the redirect `error` names, as the pipeline settles it before it
    /// extracts anything.
    fn redirect_ends_scrape(error: ScraperError) -> MockScraperService {
        let error = std::sync::Mutex::new(Some(error));
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(move |_| {
            let error = error.lock().unwrap().take().expect("one scrape");
            Box::pin(async move {
                ScrapeOutcome {
                    result: Err(error),
                    scrape_health: DomainFetchHealth::Responsive,
                    fetch_failure: None,
                    telemetry: Default::default(),
                }
            })
        });
        scraper_service
    }

    /// A Shopify collection URL that redirects to its product URL, which the crawler already
    /// stores, is retired once instead of being fetched and skipped on every pass.
    #[tokio::test]
    async fn should_retire_a_url_that_redirects_to_a_known_destination_as_duplicate() {
        let original_url =
            url::Url::parse("https://example.com/collections/all/products/ladle").unwrap();
        let effective_url = url::Url::parse("https://example.com/products/ladle").unwrap();
        let mut candidate = scraper_candidate("ListingSource", original_url.clone());
        candidate.last_captured_raw_input_sha256 = Some(vec![4; 32]);

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_retire_as_duplicate()
            .once()
            .withf(move |_, url, retirement, expected| {
                *url == original_url
                    && retirement.duplicate_of.as_str() == "https://example.com/products/ladle"
                    && retirement.evidence == DuplicateEvidence::RedirectDestination
                    && expected == &Some([4_u8; 32].as_slice())
            })
            .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        scraper_candidates.expect_mark_as_scraped().never();
        scraper_candidates.expect_move_redirected_url().never();
        let ctx = scrape_candidate_context(
            scraper_candidates,
            redirect_ends_scrape(ScraperError::RedirectToKnownProduct {
                destination: effective_url,
            }),
        );

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.capture.is_none(), "a duplicate captures nothing");
        assert!(outcome.skipped);
        assert!(!outcome.errored);
    }

    /// Destination rows that do not settle the redirect, and a target no cached schema judges,
    /// neither retire nor remove the URL. The scrape is recorded without a capture, so the URL
    /// returns at its scrape interval instead of being fetched again on every pass.
    #[tokio::test]
    async fn should_record_a_scrape_without_capture_when_its_redirect_is_not_settled() {
        let before = time::OffsetDateTime::now_utc();
        let original_url =
            url::Url::parse("https://example.com/collections/all/products/ladle").unwrap();
        let effective_url = url::Url::parse("https://example.com/products/ladle").unwrap();
        for (error, expected_kind) in [
            (
                ScraperError::RedirectDestinationUnsettled {
                    destination: effective_url.clone(),
                },
                "RedirectDestinationUnsettled",
            ),
            (
                ScraperError::RedirectTargetUnverified {
                    destination: effective_url.clone(),
                },
                "RedirectTargetUnverified",
            ),
        ] {
            let mut candidate = scraper_candidate("ListingSource", original_url.clone());
            candidate.last_captured_raw_input_sha256 = Some(vec![4; 32]);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_retire_as_duplicate().never();
            scraper_candidates.expect_move_redirected_url().never();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .never();
            let (expected_url, expected_destination) =
                (original_url.clone(), effective_url.clone());
            scraper_candidates
                .expect_mark_unsettled_redirect()
                .once()
                .withf(move |request| {
                    request.url == expected_url
                        && request.outcome_kind == expected_kind
                        && request.redirect.destination == expected_destination
                        && request.redirect.streak == 1
                        && request.expected_last_captured_raw_input_sha256 == Some(vec![4_u8; 32])
                        && retry_due_after(
                            request.next_retry_at,
                            before,
                            UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY,
                        )
                })
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let ctx = scrape_candidate_context(scraper_candidates, redirect_ends_scrape(error));

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert!(outcome.capture.is_none(), "{expected_kind}");
            assert!(outcome.skipped, "{expected_kind}");
            assert!(!outcome.errored, "{expected_kind}");
        }
    }

    /// An empty document never withdraws a captured listing: the scrape is recorded without a
    /// capture, under its own kind, so the listing stays and the URL returns at its interval.
    #[tokio::test]
    async fn should_keep_a_captured_listing_whose_page_answers_an_empty_document() {
        let url = url::Url::parse("https://example.com/detail.asp?autonumber=7").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        candidate.last_captured_raw_input_sha256 = Some(vec![4; 32]);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates.expect_mark_scraper_failure().never();
        scraper_candidates.expect_set_class().never();
        let expected_url = url.clone();
        scraper_candidates
            .expect_mark_scraped_without_capture()
            .once()
            .withf(move |_, received_url, kind, _, expected| {
                *received_url == expected_url
                    && kind == "EmptyDocument"
                    && expected == &Some([4_u8; 32].as_slice())
            })
            .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let ctx = scrape_candidate_context(
            scraper_candidates,
            redirect_ends_scrape(ScraperError::EmptyDocument { url }),
        );

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.capture.is_none());
        assert!(outcome.removal.is_none());
        assert_eq!(outcome.failure_kind.as_deref(), Some("EmptyDocument"));
    }

    /// One non-HTML answer is no removal evidence: the listing stays, and the URL counts as
    /// scraped, so it returns at its interval instead of every pass.
    #[tokio::test]
    async fn should_keep_a_captured_listing_whose_url_answers_no_html_page() {
        let url = url::Url::parse("https://example.com/0023-armchairs/").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        candidate.last_captured_raw_input_sha256 = Some(vec![4; 32]);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates.expect_mark_scraper_failure().never();
        scraper_candidates.expect_set_class().never();
        let expected_url = url.clone();
        scraper_candidates
            .expect_mark_scraped_without_capture()
            .once()
            .withf(move |_, received_url, kind, _, expected| {
                *received_url == expected_url
                    && kind == "NonHtmlAnswer"
                    && expected == &Some([4_u8; 32].as_slice())
            })
            .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let ctx = scrape_candidate_context(
            scraper_candidates,
            redirect_ends_scrape(ScraperError::NonHtmlAnswer {
                url,
                details: "the URL answers image/jpeg, no HTML page".to_owned(),
            }),
        );

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.capture.is_none());
        assert!(outcome.removal.is_none());
        assert_eq!(outcome.failure_kind.as_deref(), Some("NonHtmlAnswer"));
    }

    /// Whether `next_retry_at`, written by a call that started at `before`, lies `delay` after
    /// the call, allowing for the time the call took.
    fn retry_due_after(
        next_retry_at: time::OffsetDateTime,
        before: time::OffsetDateTime,
        delay: Duration,
    ) -> bool {
        let earliest = before + time::Duration::seconds(delay.as_secs() as i64);
        next_retry_at >= earliest && next_retry_at <= earliest + time::Duration::minutes(1)
    }

    /// The streak of a URL that keeps redirecting to the same unsettled target, or that starts
    /// redirecting to another one, as the scrape records it.
    async fn recorded_unsettled_redirect(
        previous: Option<UnsettledRedirect>,
        destination: &url::Url,
    ) -> UnsettledRedirectRequest {
        let mut candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/producto.aspx?id=589").unwrap(),
        );
        candidate.unsettled_redirect = previous;
        let recorded = Arc::new(std::sync::Mutex::new(None));
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_count_urls_at_redirect_target()
            .returning(|_, _, _, _| Box::pin(async { Ok(2) }));
        let sink = Arc::clone(&recorded);
        scraper_candidates
            .expect_mark_unsettled_redirect()
            .once()
            .returning(move |request| {
                *sink.lock().unwrap() = Some(request);
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        let ctx = scrape_candidate_context(
            scraper_candidates,
            redirect_ends_scrape(ScraperError::RedirectTargetUnverified {
                destination: destination.clone(),
            }),
        );

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.skipped);
        assert!(outcome.capture.is_none());
        recorded.lock().unwrap().take().unwrap()
    }

    fn error_page() -> url::Url {
        url::Url::parse("https://example.com/error.aspx?aspxerrorpath=/producto.aspx").unwrap()
    }

    /// The outcome of a scrape whose redirect ended unsettled at the error page, for a URL whose
    /// previous scrape ended there too, while `other_urls` other product URLs stand there.
    async fn scrape_redirecting_to_the_error_page(
        error: ScraperError,
        other_urls: Result<u64, ()>,
    ) -> (ScrapeCandidateOutcome, Arc<AtomicUsize>) {
        let mut candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/producto.aspx?id=589").unwrap(),
        );
        candidate.unsettled_redirect = Some(UnsettledRedirect {
            destination: error_page(),
            streak: 1,
        });
        let mut scraper_candidates = MockScraperCandidateService::new();
        let expected_url = candidate.url.clone();
        scraper_candidates
            .expect_count_urls_at_redirect_target()
            .withf(move |_, target, excluded, limit| {
                *target == error_page() && *excluded == expected_url && *limit == 9
            })
            .returning(move |_, _, _, _| {
                Box::pin(async move { other_urls.map_err(|()| sqlx::Error::PoolTimedOut) })
            });
        scraper_candidates
            .expect_forget_capture_before_removal()
            .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let unsettled_writes = Arc::new(AtomicUsize::new(0));
        let writes = Arc::clone(&unsettled_writes);
        scraper_candidates
            .expect_mark_unsettled_redirect()
            .returning(move |_| {
                writes.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        let ctx = scrape_candidate_context(scraper_candidates, redirect_ends_scrape(error));

        (scrape_candidate(candidate, &ctx).await, unsettled_writes)
    }

    /// A shop that sends removed products to one catch-all page withdraws them once enough of its
    /// product URLs keep landing there.
    #[tokio::test]
    async fn should_remove_a_url_that_keeps_redirecting_to_a_page_many_urls_share() {
        let (outcome, unsettled_writes) = scrape_redirecting_to_the_error_page(
            ScraperError::RedirectTargetUnverified {
                destination: error_page(),
            },
            Ok(9),
        )
        .await;

        let Some(RawCaptureRequest {
            on_success:
                RawCaptureSuccessAction::MarkRemoved(RemovalCompletion {
                    removed_by_redirect_target,
                    removed_by_templates,
                    ..
                }),
            ..
        }) = &outcome.capture
        else {
            panic!("a shared redirect target is removal evidence");
        };
        assert_eq!(removed_by_redirect_target.as_ref(), Some(&error_page()));
        assert!(removed_by_templates.is_empty());
        assert_eq!(unsettled_writes.load(Ordering::SeqCst), 0);
    }

    /// Few URLs at the target, a count that fails, or rows that disagree at the target withdraw
    /// nothing: the URL is left unsettled.
    #[tokio::test]
    async fn should_leave_the_url_unsettled_when_the_shared_target_is_no_evidence() {
        for (error, other_urls) in [
            (
                ScraperError::RedirectTargetUnverified {
                    destination: error_page(),
                },
                Ok(8),
            ),
            (
                ScraperError::RedirectTargetUnverified {
                    destination: error_page(),
                },
                Err(()),
            ),
            (
                ScraperError::RedirectDestinationUnsettled {
                    destination: error_page(),
                },
                Ok(500),
            ),
        ] {
            let label = format!("{error} with {other_urls:?}");
            let (outcome, unsettled_writes) =
                scrape_redirecting_to_the_error_page(error, other_urls).await;

            assert!(outcome.removal.is_none(), "{label}");
            assert!(outcome.skipped, "{label}");
            assert_eq!(unsettled_writes.load(Ordering::SeqCst), 1, "{label}");
        }
    }

    /// A shop that sends removed products to one error page has each such URL checked ever less
    /// often instead of once a day forever.
    #[tokio::test]
    async fn should_double_the_recheck_delay_when_the_redirect_keeps_ending_at_the_same_target() {
        let error_page =
            url::Url::parse("https://example.com/error.aspx?aspxerrorpath=/producto.aspx").unwrap();
        let before = time::OffsetDateTime::now_utc();

        let request = recorded_unsettled_redirect(
            Some(UnsettledRedirect {
                destination: error_page.clone(),
                streak: 2,
            }),
            &error_page,
        )
        .await;

        assert_eq!(request.redirect.streak, 3);
        assert_eq!(request.redirect.destination, error_page);
        assert!(retry_due_after(
            request.next_retry_at,
            before,
            UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY * 4,
        ));
    }

    #[tokio::test]
    async fn should_restart_the_recheck_delay_when_the_redirect_target_changes() {
        let before = time::OffsetDateTime::now_utc();
        let sold_page = url::Url::parse("https://example.com/vendidos").unwrap();

        let request = recorded_unsettled_redirect(
            Some(UnsettledRedirect {
                destination: url::Url::parse("https://example.com/error.aspx").unwrap(),
                streak: 5,
            }),
            &sold_page,
        )
        .await;

        assert_eq!(request.redirect.streak, 1);
        assert_eq!(request.redirect.destination, sold_page);
        assert!(retry_due_after(
            request.next_retry_at,
            before,
            UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY,
        ));
    }

    #[test]
    fn should_cap_the_unsettled_redirect_recheck_delay() {
        const DAY: Duration = UNSETTLED_REDIRECT_FIRST_RECHECK_DELAY;
        assert_eq!(unsettled_redirect_recheck_delay(0), DAY);
        assert_eq!(unsettled_redirect_recheck_delay(1), DAY);
        assert_eq!(unsettled_redirect_recheck_delay(2), DAY * 2);
        assert_eq!(unsettled_redirect_recheck_delay(5), DAY * 16);
        assert_eq!(
            unsettled_redirect_recheck_delay(6),
            UNSETTLED_REDIRECT_MAX_RECHECK_DELAY
        );
        assert_eq!(
            unsettled_redirect_recheck_delay(u32::MAX),
            UNSETTLED_REDIRECT_MAX_RECHECK_DELAY
        );
    }

    #[tokio::test]
    async fn should_report_an_error_when_retiring_a_duplicate_url_fails() {
        let effective_url = url::Url::parse("https://example.com/products/ladle").unwrap();
        let candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://example.com/collections/all/products/ladle").unwrap(),
        );
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_retire_as_duplicate()
            .returning(|_, _, _, _| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
        let ctx = scrape_candidate_context(
            scraper_candidates,
            redirect_ends_scrape(ScraperError::RedirectToKnownProduct {
                destination: effective_url,
            }),
        );

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
        assert!(outcome.capture.is_none());
    }

    #[tokio::test]
    async fn should_keep_removed_url_active_when_raw_capture_fails() {
        let url = url::Url::parse("https://example.com/product/removed").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url);
        candidate.last_captured_raw_input_sha256 = Some(vec![5; 32]);
        let mut forgetting = MockScraperCandidateService::new();
        forgetting
            .expect_forget_capture_before_removal()
            .once()
            .withf(|_, _, expected| *expected == Some(&[5_u8; 32][..]))
            .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let ctx = scrape_candidate_context(forgetting, MockScraperService::new());
        let outcome = capture_new_removal_now(
            handle_verified_removal(&candidate, &ctx, gone(&candidate)).await,
            &ctx,
        )
        .await;
        let request = outcome.capture.expect("removal must be queued for capture");

        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture.expect_capture().once().returning(|_| {
            Box::pin(async { vec![ProductListingRawCaptureOutcome::RetryableFailure] })
        });

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_scraper_failure()
            .once()
            .withf(move |_, _, kind, message, received_raw_input_sha256| {
                // The fence is the forgotten capture the removal left behind.
                kind == "RawCaptureFailed"
                    && message == "verified removal raw capture did not commit"
                    && received_raw_input_sha256.is_none()
            })
            .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        scraper_candidates.expect_mark_removed().never();

        let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
        let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);
        flush_batch(
            &raw_capture,
            &scraper_candidates,
            vec![QueuedRawCapture {
                request,
                enqueued_at: tokio::time::Instant::now(),
            }],
            0,
        )
        .await;
    }

    mod repeated_removal {
        use super::*;
        use crate::scraper::css_selector::product_schema::RawExtractedProduct;
        use crate::scraper::raw_input::crawler_raw_input;
        use product_listing_normalization::RawProductListingOperation;

        const URL: &str = "https://example.com/product/removed";

        fn removal_sha256() -> Vec<u8> {
            let url = url::Url::parse(URL).unwrap();
            crawler_verified_removal_input(&url)
                .and_then(|input| input.hash())
                .map(|hash| hash.as_bytes().to_vec())
                .unwrap_or_else(|error| panic!("test removal hash: {error}"))
        }

        fn removed_scraper() -> MockScraperService {
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().once().returning(|_| {
                Box::pin(async {
                    scrape_outcome(Err(ScraperError::product_listing_removed(
                        url::Url::parse(URL).unwrap(),
                        "HTTP 404".to_owned(),
                        RemovalEvidence::gone_status(404),
                        Vec::new(),
                    )))
                })
            });
            scraper_service
        }

        /// A scraper that finds the product page back, with the raw input of the product
        /// capture before the removal.
        fn returned_product_scraper(product_sha256: Vec<u8>) -> MockScraperService {
            let url = url::Url::parse(URL).unwrap();
            let raw_input = crawler_raw_input(
                &RawExtractedProduct {
                    source_listing_id: "SKU-1".to_owned(),
                    title: Some("Chair".to_owned()),
                    description: vec!["Oak".to_owned()],
                    price: Some("100 EUR".to_owned()),
                    price_estimate_min: None,
                    price_estimate_max: None,
                    state: Some("In Stock".to_owned()),
                    images: vec!["https://example.com/chair.jpg".to_owned()],
                    raw_attributes: BTreeMap::new(),
                },
                &["https://example.com/chair.jpg".to_owned()],
                &url,
                "SKU-1",
            )
            .unwrap_or_else(|error| panic!("test product input: {error}"));
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .once()
                .return_once(move |_| {
                    Box::pin(async move {
                        scrape_outcome(Ok(Some(ScrapedProduct {
                            page_declarations: Default::default(),
                            acquired_at: time::OffsetDateTime::now_utc(),
                            raw_input,
                            hash: "product-hash".to_owned(),
                            schema_fingerprint: "product-schema".to_owned(),
                            raw_input_sha256: product_sha256,
                            effective_url: url,
                            source_listing_id: "SKU-1".to_owned(),
                            extracted_source_listing_id: None,
                            title: Some("Chair".to_owned()),
                        })))
                    })
                });
            scraper_service
        }

        fn assert_upsert_capture(outcome: ScrapeCandidateOutcome) {
            let request = outcome
                .capture
                .expect("a page that returns must be captured again");
            assert_eq!(
                request.item.command.input.operation(),
                RawProductListingOperation::Upsert
            );
            assert!(matches!(
                request.on_success,
                RawCaptureSuccessAction::MarkScraped(_)
            ));
        }

        #[tokio::test]
        async fn should_refresh_only_metadata_when_a_still_removed_page_is_rechecked() {
            let mut candidate = scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
            candidate.last_captured_raw_input_sha256 = Some(removal_sha256());
            let listing_source_id = candidate.listing_source_id;

            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mark_removed()
                .once()
                .withf(move |completion| {
                    completion.listing_source_id == listing_source_id
                        && completion.url.as_str() == URL
                        && completion.raw_input_sha256 == removal_sha256()
                        && completion.expected_last_captured_raw_input_sha256
                            == Some(removal_sha256())
                })
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let ctx = scrape_candidate_context(scraper_candidates, removed_scraper());

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert!(
                outcome.capture.is_none(),
                "the raw delete is already the URL's last capture"
            );
            assert!(!outcome.errored);
            assert_eq!(
                outcome.url_outcome(),
                UrlOutcome::Unchanged,
                "a recheck is no news: it logs at DEBUG"
            );
        }

        #[tokio::test]
        async fn should_not_capture_a_repeated_removal_when_its_metadata_refresh_fails() {
            for (write, errored, skipped) in [
                (Ok(CrawlerUrlWriteOutcome::NoopStale), false, true),
                (Err(sqlx::Error::PoolTimedOut), true, false),
            ] {
                let mut candidate =
                    scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
                candidate.last_captured_raw_input_sha256 = Some(removal_sha256());
                let mut scraper_candidates = MockScraperCandidateService::new();
                scraper_candidates
                    .expect_forget_capture_before_removal()
                    .never();
                scraper_candidates
                    .expect_mark_removed()
                    .once()
                    .return_once(move |_| Box::pin(async move { write }));
                let ctx = scrape_candidate_context(scraper_candidates, removed_scraper());

                let outcome = scrape_candidate(candidate, &ctx).await;

                assert!(outcome.capture.is_none());
                assert_eq!((outcome.errored, outcome.skipped), (errored, skipped));
            }
        }

        #[tokio::test]
        async fn should_capture_a_removal_again_after_the_page_was_captured_as_a_product() {
            let mut candidate = scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
            candidate.last_captured_raw_input_sha256 = Some(vec![3; 32]);

            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .once()
                .withf(|_, _, expected| *expected == Some(&[3_u8; 32][..]))
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates.expect_mark_removed().never();
            let ctx = scrape_candidate_context(scraper_candidates, removed_scraper());

            let outcome = scrape_candidate(candidate, &ctx).await;

            let request = outcome.capture.expect("the removal must be captured");
            assert_eq!(
                request.item.command.input.operation(),
                RawProductListingOperation::Delete
            );
            assert!(matches!(
                request.on_success,
                RawCaptureSuccessAction::MarkRemoved(RemovalCompletion {
                    expected_last_captured_raw_input_sha256: None,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn should_not_capture_a_removal_when_its_capture_cannot_be_forgotten() {
            for (write, errored, skipped) in [
                (Ok(CrawlerUrlWriteOutcome::NoopStale), false, true),
                (Err(sqlx::Error::PoolTimedOut), true, false),
            ] {
                let mut candidate =
                    scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
                candidate.last_captured_raw_input_sha256 = Some(vec![3; 32]);
                let mut scraper_candidates = MockScraperCandidateService::new();
                scraper_candidates
                    .expect_forget_capture_before_removal()
                    .once()
                    .return_once(move |_, _, _| Box::pin(async move { write }));
                let ctx = scrape_candidate_context(scraper_candidates, removed_scraper());

                let outcome = scrape_candidate(candidate, &ctx).await;

                assert!(outcome.capture.is_none());
                assert_eq!((outcome.errored, outcome.skipped), (errored, skipped));
            }
        }

        #[tokio::test]
        async fn should_capture_a_removed_page_that_returns_as_an_upsert() {
            let mut candidate = scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
            candidate.last_captured_raw_input_sha256 = Some(removal_sha256());
            let ctx = scrape_candidate_context(
                scraper_candidates_without_identity_carrier(),
                returned_product_scraper(vec![3; 32]),
            );

            assert_upsert_capture(scrape_candidate(candidate, &ctx).await);
        }

        /// The removal capture commits and its metadata write fails. The URL keeps the state the
        /// removal left before capturing, so the product page that returns unchanged does not
        /// match the product capture before the removal and is captured again.
        #[tokio::test]
        async fn should_capture_an_unchanged_returning_page_after_a_failed_removal_metadata_write()
        {
            let product_sha256 = vec![3; 32];
            let mut candidate = scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
            candidate.last_captured_raw_input_sha256 = Some(product_sha256.clone());
            candidate.last_scraped_hash = Some("product-hash".to_owned());
            candidate.last_scraped_schema_fingerprint = Some("product-schema".to_owned());

            let mut removal_candidates = scraper_candidates_without_identity_carrier();
            removal_candidates
                .expect_forget_capture_before_removal()
                .once()
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let ctx = scrape_candidate_context(removal_candidates, removed_scraper());
            let request = scrape_candidate(candidate, &ctx)
                .await
                .capture
                .expect("the removal must be captured");

            let mut raw_capture = MockProductListingRawCaptureService::new();
            raw_capture.expect_capture().once().returning(|_| {
                Box::pin(async { vec![ProductListingRawCaptureOutcome::Persisted] })
            });
            let mut failing_candidates = scraper_candidates_without_identity_carrier();
            failing_candidates
                .expect_mark_removed()
                .once()
                .returning(|_| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
            let failing_candidates: Arc<dyn ScraperCandidateService> = Arc::new(failing_candidates);
            flush_batch(
                &raw_capture,
                &failing_candidates,
                vec![QueuedRawCapture {
                    request,
                    enqueued_at: tokio::time::Instant::now(),
                }],
                0,
            )
            .await;

            // `forget_capture_before_removal` cleared these before the capture (proven against
            // PostgreSQL in `tests/candidates.rs`), and the failed write left them so.
            let mut returning = scraper_candidate("ListingSource", url::Url::parse(URL).unwrap());
            returning.last_captured_raw_input_sha256 = None;
            returning.last_scraped_hash = None;
            returning.last_scraped_schema_fingerprint = None;
            let ctx = scrape_candidate_context(
                scraper_candidates_without_identity_carrier(),
                returned_product_scraper(product_sha256),
            );

            assert_upsert_capture(scrape_candidate(returning, &ctx).await);
        }
    }

    #[tokio::test]
    async fn should_mark_same_source_500_fetch_failure() {
        let url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        let expected_last_captured_raw_input_sha256 = vec![6; 32];
        candidate.last_captured_raw_input_sha256 =
            Some(expected_last_captured_raw_input_sha256.clone());
        let listing_source_id = candidate.listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(
                move |received_listing_source_id,
                      received_url,
                      _,
                      _,
                      status_code,
                      _,
                      received_raw_input_sha256| {
                    *received_listing_source_id == listing_source_id
                        && received_url == &url
                        && *status_code == Some(500)
                        && *received_raw_input_sha256
                            == Some(expected_last_captured_raw_input_sha256.as_slice())
                },
            )
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::HttpStatus(500),
                    details: "internal server error".to_string(),
                }))
            })
        });

        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
    }

    /// A product URL the shop answers with HTTP 500 on every fetch is retried with a growing
    /// delay and then parked (#2890); a single 500 keeps the transient cooldown.
    mod page_error_runs {
        use super::*;
        use crate::network::policy::PAGE_ERROR_PARK_THRESHOLD;

        /// Scrapes `candidate` once, failing with HTTP 500, and returns the `next_retry_at` its
        /// URL failure recorded, together with the time before and after the scrape.
        async fn next_retry_after_500(
            candidate: ScraperCandidate,
        ) -> (
            time::OffsetDateTime,
            time::OffsetDateTime,
            time::OffsetDateTime,
        ) {
            let recorded = Arc::new(std::sync::Mutex::new(None));
            let mut scraper_candidates = MockScraperCandidateService::new();
            let recorded_by_mock = Arc::clone(&recorded);
            scraper_candidates
                .expect_mark_fetch_failure()
                .once()
                .withf(|_, _, error_kind, _, status_code, _, _| {
                    error_kind == "HTTP_500" && *status_code == Some(500)
                })
                .returning(move |_, _, _, _, _, next_retry_at, _| {
                    *recorded_by_mock.lock().unwrap() = Some(next_retry_at);
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().once().returning(|request| {
                let url = request.url;
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::HttpError {
                        url,
                        kind: NetworkErrorKind::HttpStatus(500),
                        details: "internal server error".to_string(),
                    }))
                })
            });
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

            let before = time::OffsetDateTime::now_utc();
            let outcome = scrape_candidate(candidate, &ctx).await;
            let after = time::OffsetDateTime::now_utc();

            assert!(outcome.errored);
            let next_retry_at = recorded.lock().unwrap().expect("URL failure recorded");
            (before, next_retry_at, after)
        }

        fn candidate_with_run(page_error_streak: u32) -> ScraperCandidate {
            let mut candidate = scraper_candidate(
                "ListingSource",
                url::Url::parse(
                    "https://www.example.com/collection//miroir-l-xiv-7005945/new-arrivals",
                )
                .unwrap(),
            );
            candidate.page_error_streak = page_error_streak;
            candidate
        }

        fn delay(seconds: u64) -> time::Duration {
            time::Duration::seconds(seconds as i64)
        }

        #[tokio::test]
        async fn should_retry_a_single_500_after_the_transient_cooldown() {
            let cooldown = durable_retry_cooldown_for(NetworkErrorKind::HttpStatus(500)).as_secs();

            let (before, next_retry_at, after) = next_retry_after_500(candidate_with_run(0)).await;

            assert!(next_retry_at >= before + delay(cooldown));
            assert!(next_retry_at <= after + delay(cooldown));
        }

        #[tokio::test]
        async fn should_grow_the_retry_delay_with_the_page_error_run() {
            let cooldown = durable_retry_cooldown_for(NetworkErrorKind::HttpStatus(500)).as_secs();

            let (before, next_retry_at, after) = next_retry_after_500(candidate_with_run(3)).await;

            assert!(next_retry_at >= before + delay(cooldown * 8));
            assert!(next_retry_at <= after + delay(cooldown * 8));
        }

        #[tokio::test]
        async fn should_park_the_url_when_the_run_reaches_the_threshold() {
            let parked = PARKED_PAGE_RETRY_DELAY.as_secs();

            let (before, next_retry_at, after) =
                next_retry_after_500(candidate_with_run(PAGE_ERROR_PARK_THRESHOLD - 1)).await;

            assert!(next_retry_at >= before + delay(parked));
            assert!(next_retry_at <= after + delay(parked));
        }
    }

    /// A stored listing whose page refused capture through the grace period is withdrawn by a
    /// removal its batch's mass-removal guard judges; a held withdrawal is recorded as held, where
    /// an operator's confirmation finds it, and keeps the run that withdrew it.
    #[tokio::test]
    async fn should_withdraw_a_stored_listing_whose_page_kept_refusing_capture() {
        let captured: Vec<u8> = vec![7; 32];
        let mut candidate = scraper_candidate(
            "ListingSource",
            url::Url::parse("https://noindex.example.com/product/1").unwrap(),
        );
        candidate.last_captured_raw_input_sha256 = Some(captured.clone());
        candidate.page_directive_refusals =
            Some(crate::scraper::candidate_service::PageDirectiveRefusalRun {
                refusals: 3,
                since: time::OffsetDateTime::now_utc() - time::Duration::hours(73),
            });
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::PageDirectiveDisallowed,
                    details: "meta robots tag forbids capture (noindex)".to_owned(),
                }))
            })
        });
        // The mock expects no write: a recorded failure would panic.
        let ctx = scrape_candidate_context(MockScraperCandidateService::new(), scraper_service);

        let outcome = scrape_candidate_in_batch(candidate, &ctx, &BatchEvidence::default()).await;

        assert!(!outcome.errored);
        let Some(CandidateRemoval::New(withdrawal)) = outcome.removal else {
            panic!("the refusal should withdraw the listing");
        };
        assert_eq!(
            withdrawal.removal.evidence.kind,
            RemovalEvidenceKind::PersistentPageDirectiveRefusal
        );

        let since = time::OffsetDateTime::now_utc() - time::Duration::hours(73);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_page_directive_withdrawal_held()
            .once()
            .withf(move |held| {
                held.outcome_kind == MASS_REMOVAL_HELD_ERROR_KIND
                    && held.refusals.refusals == 4
                    && held.refusals.since <= since + time::Duration::minutes(1)
                    && held.expected_last_captured_raw_input_sha256.as_deref()
                        == Some(captured.as_slice())
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let held_ctx = scrape_candidate_context(scraper_candidates, MockScraperService::new());

        persist_held_removal(&withdrawal, &held_ctx, "removal held").await;
    }

    #[tokio::test]
    async fn should_record_a_bot_challenge_as_its_own_fetch_failure_on_the_transient_cooldown() {
        let before = time::OffsetDateTime::now_utc();
        let url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let candidate = scraper_candidate("ListingSource", url.clone());
        let cooldown = durable_retry_cooldown_for(NetworkErrorKind::BotChallenge);
        let cooldown = time::Duration::seconds(cooldown.as_secs() as i64);

        // The mocks expect nothing else: a capture, a removal or a scraped mark would panic.
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(
                move |_, received_url, error_kind, _, status_code, next_retry_at, _| {
                    received_url == &url
                        && error_kind == "BotChallenge"
                        && *status_code == Some(202)
                        && *next_retry_at >= before + cooldown
                        && *next_retry_at <= time::OffsetDateTime::now_utc() + cooldown
                },
            )
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpErrorWithMetadata(Box::new(
                    crate::scraper::scraper_service::domain::errors::HttpErrorMetadata {
                        url,
                        kind: NetworkErrorKind::BotChallenge,
                        status_code: Some(202),
                        retry_after: None,
                        details: "bot challenge instead of the page".to_string(),
                    },
                ))))
            })
        });

        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
        assert_eq!(outcome.failure_kind.as_deref(), Some("BotChallenge"));
        assert!(!outcome.circuit_opened);
    }

    /// A shop that answers every page with a `202` interstitial refuses the crawler as a whole:
    /// three distinct challenged URLs in a row open the status burst and skip the rest of the
    /// batch, so its URLs are not refetched every transient cooldown.
    #[tokio::test]
    async fn should_open_a_status_burst_after_three_distinct_urls_answer_a_bot_challenge() {
        let urls = (1..=4)
            .map(|index| {
                url::Url::parse(&format!("https://challenges.example.com/product/{index}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(2)
            .withf(|_, _, error_kind, _, status_code, _, _| {
                error_kind == "BotChallenge" && *status_code == Some(202)
            })
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(|request| {
                request.url_failure.url.as_str().ends_with("/3")
                    && request.url_failure.error_kind == "BotChallenge"
                    && request.scrape_error_kind == DomainFailureKind::HttpStatusBurst
                    && request.scrape_status_code == Some(202)
                    && request.next_scrape_at.is_some()
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(|request| {
                let url = request.url;
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::HttpErrorWithMetadata(Box::new(
                        crate::scraper::scraper_service::domain::errors::HttpErrorMetadata {
                            url,
                            kind: NetworkErrorKind::BotChallenge,
                            status_code: Some(202),
                            retry_after: None,
                            details: "bot challenge instead of the page".to_string(),
                        },
                    ))))
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter()
                .map(|url| scraper_candidate("ListingSource", url))
                .collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "example.com".to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 3);
        assert_eq!(outcome.skipped, 1, "the URL after the burst");
    }

    #[tokio::test]
    async fn should_record_a_robots_disallowed_url_without_opening_the_scrape_circuit() {
        let before = time::OffsetDateTime::now_utc();
        let url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let candidate = scraper_candidate("ListingSource", url.clone());

        // The mock has no scrape-circuit expectation: opening one would panic.
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(
                move |_, received_url, error_kind, _, status_code, next_retry_at, _| {
                    received_url == &url
                        && error_kind == "RobotsDisallowed"
                        && status_code.is_none()
                        && *next_retry_at >= before + time::Duration::hours(24)
                },
            )
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::RobotsDisallowed,
                    details: "robots.txt disallows".to_string(),
                }))
            })
        });

        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
        // Nothing reached the shop: the refusal must neither open nor close
        // the scrape circuit.
        assert!(matches!(
            outcome.scrape_health,
            DomainFetchHealth::NotObserved
        ));
    }

    #[tokio::test]
    async fn should_mark_same_source_429_fetch_failure() {
        let url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let candidate = scraper_candidate("ListingSource", url.clone());
        let listing_source_id = candidate.listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                request.url_failure.listing_source_id == listing_source_id
                    && request.url_failure.url == url
                    && request.url_failure.error_kind == "HTTP_429"
                    && request.url_failure.status_code == Some(429)
                    && request
                        .url_failure
                        .expected_last_captured_raw_input_sha256
                        .is_none()
                    && request.expected_scrape_health.scrape_failure_streak == 0
                    && request.scrape_error_kind
                        == crate::network::policy::DomainFailureKind::Http429
                    && request.scrape_status_code == Some(429)
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::HttpStatus(429),
                    details: "too many requests".to_string(),
                }))
            })
        });

        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
    }

    #[tokio::test]
    async fn should_continue_same_source_after_500_failure() {
        let first_url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let second_url = url::Url::parse("https://same-source.com/product/2").unwrap();
        let first_candidate_url = first_url.clone();
        let second_candidate_url = second_url.clone();

        let mut scraper_candidates = scraper_candidates_without_identity_carrier();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                let first_candidate_url = first_candidate_url.clone();
                let second_candidate_url = second_candidate_url.clone();
                vec![
                    scraper_candidate("ListingSource", first_candidate_url),
                    scraper_candidate("ListingSource", second_candidate_url),
                ]
            }));
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(
                move |_, received_url, _, _, status_code, _, expected_raw_input_sha256| {
                    received_url == &first_url
                        && *status_code == Some(500)
                        && expected_raw_input_sha256.is_none()
                },
            )
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_mark_as_scraped()
            .once()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let scrape_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let scrape_count_for_mock = Arc::clone(&scrape_count);
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(2)
            .returning(move |request| {
                let url = request.url;
                let attempt = scrape_count_for_mock.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if attempt == 0 {
                        scrape_outcome(Err(ScraperError::HttpError {
                            url,
                            kind: crate::network::policy::NetworkErrorKind::HttpStatus(500),
                            details: "internal server error".to_string(),
                        }))
                    } else {
                        let raw_input = crawler_verified_removal_input(&url)
                            .unwrap_or_else(|error| panic!("test raw input: {error}"));
                        scrape_outcome(Ok(Some(ScrapedProduct {
                            page_declarations: Default::default(),
                            acquired_at: time::OffsetDateTime::now_utc(),
                            raw_input,
                            hash: "success-hash".to_owned(),
                            schema_fingerprint: "success-schema".to_owned(),
                            raw_input_sha256: vec![2; 32],
                            effective_url: url.clone(),
                            source_listing_id: "ListingSource".to_owned(),
                            extracted_source_listing_id: None,
                            title: Some("Chair".to_owned()),
                        })))
                    }
                })
            });

        let mut raw_capture = MockProductListingRawCaptureService::new();
        raw_capture
            .expect_capture()
            .once()
            .returning(|observations| {
                Box::pin(async move {
                    vec![ProductListingRawCaptureOutcome::Persisted; observations.len()]
                })
            });
        let (spider_candidates, spider_service) = empty_spider_dependencies();
        expect_due_url_count(&mut scraper_candidates, 0);
        let job = CrawlerCronJob::new(
            CrawlerCronConfig {
                scraper_domain_delay: Duration::ZERO,
                ..CrawlerCronConfig::default()
            },
            Arc::new(LocalLockManager::new()),
            Box::new(spider_candidates),
            Box::new(spider_service),
            Box::new(scraper_candidates),
            Box::new(scraper_service),
            noop_listing_source_registration(),
            Box::new(raw_capture),
        );

        job.run_scraper_once().await;

        assert_eq!(scrape_count.load(Ordering::SeqCst), 2);
        assert_eq!(job.scraper_perf.snapshot().0, 1);
    }

    #[tokio::test]
    async fn should_open_a_circuit_after_three_distinct_server_failures() {
        let urls = (1..=4)
            .map(|index| {
                url::Url::parse(&format!("https://same-source.com/product/{index}"))
                    .expect("test URL")
            })
            .collect::<Vec<_>>();
        let candidate_urls = urls.clone();

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                candidate_urls
                    .iter()
                    .cloned()
                    .map(|url| scraper_candidate("ListingSource", url))
                    .collect()
            }));
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(2)
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(|request| {
                request.url_failure.error_kind == "HTTP_500"
                    && request.url_failure.status_code == Some(500)
                    && request.scrape_error_kind
                        == crate::network::policy::DomainFailureKind::Http5xxBurst
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let scrape_count = Arc::new(AtomicUsize::new(0));
        let scrape_count_for_mock = Arc::clone(&scrape_count);
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(move |request| {
                let url = request.url;
                scrape_count_for_mock.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::HttpError {
                        url,
                        kind: NetworkErrorKind::HttpStatus(500),
                        details: "internal server error".to_owned(),
                    }))
                })
            });

        let job = scraper_job(
            CrawlerCronConfig {
                scraper_domain_delay: Duration::ZERO,
                ..CrawlerCronConfig::default()
            },
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        assert_eq!(scrape_count.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn should_count_distinct_5xx_urls_across_responsive_results() {
        let urls = (1..=4)
            .map(|index| url::Url::parse(&format!("https://burst.example.com/product/{index}")))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(2)
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(|request| {
                request.url_failure.url.as_str().ends_with("/4")
                    && request.url_failure.error_kind == "HTTP_500"
                    && request.url_failure.status_code == Some(500)
                    && request.scrape_error_kind
                        == crate::network::policy::DomainFailureKind::Http5xxBurst
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(4)
            .returning(move |request| {
                let url = request.url;
                let status = url
                    .path_segments()
                    .and_then(|mut segments| segments.next_back())
                    .unwrap()
                    .parse::<u16>()
                    .unwrap();
                Box::pin(async move {
                    match status {
                        2 => scrape_outcome(Ok(None)),
                        3 => scrape_outcome(Err(ScraperError::HttpError {
                            url,
                            kind: NetworkErrorKind::HttpStatus(502),
                            details: "bad gateway".to_owned(),
                        })),
                        _ => scrape_outcome(Err(ScraperError::HttpError {
                            url,
                            kind: NetworkErrorKind::HttpStatus(500),
                            details: "internal server error".to_owned(),
                        })),
                    }
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter()
                .map(|url| scraper_candidate("ListingSource", url))
                .collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "example.com".to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 3);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.skipped, 1);
        assert_eq!(4, outcome.succeeded + outcome.failed + outcome.skipped);
    }

    #[tokio::test]
    async fn should_not_count_repeated_5xx_failures_for_the_same_url_twice() {
        let repeated_url =
            url::Url::parse("https://burst-duplicates.example.com/product/1").unwrap();
        let other_url = url::Url::parse("https://burst-duplicates.example.com/product/2").unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", repeated_url.clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(3)
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        let other_url_for_mock = other_url.clone();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(move |request| {
                let status = if request.url == other_url_for_mock {
                    502
                } else {
                    500
                };
                let url = request.url;
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::HttpError {
                        url,
                        kind: NetworkErrorKind::HttpStatus(status),
                        details: "server error".to_owned(),
                    }))
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            vec![
                scraper_candidate("ListingSource", repeated_url.clone()),
                scraper_candidate("ListingSource", repeated_url),
                scraper_candidate("ListingSource", other_url),
            ],
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "example.com".to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 3);
        assert_eq!(outcome.skipped, 0);
    }

    /// Distinct URLs answering the same crawler-rejection status in a row
    /// open the scrape circuit and skip the rest of the batch; a responsive
    /// outcome between two such answers starts the count again.
    #[tokio::test]
    async fn should_open_a_status_burst_after_three_distinct_urls_answer_405_in_a_row() {
        let urls = (1..=6)
            .map(|index| url::Url::parse(&format!("https://rejects.example.com/product/{index}")))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(3)
            .withf(|_, _, error_kind, _, status_code, _, _| {
                error_kind == "HTTP_405" && *status_code == Some(405)
            })
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(|request| {
                request.url_failure.url.as_str().ends_with("/5")
                    && request.url_failure.status_code == Some(405)
                    && request.scrape_error_kind == DomainFailureKind::HttpStatusBurst
                    && request.scrape_status_code == Some(405)
                    && request.next_scrape_at.is_some()
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(5)
            .returning(move |request| {
                let url = request.url;
                let responsive = url.path().ends_with("/2");
                Box::pin(async move {
                    if responsive {
                        scrape_outcome(Ok(None))
                    } else {
                        scrape_outcome(Err(ScraperError::HttpError {
                            url,
                            kind: NetworkErrorKind::HttpStatus(405),
                            details: "method not allowed".to_owned(),
                        }))
                    }
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter()
                .map(|url| scraper_candidate("ListingSource", url))
                .collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "example.com".to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 4);
        assert_eq!(
            outcome.skipped, 2,
            "the responsive URL and the one after the burst"
        );
        assert_eq!(outcome.deferred_urls, 0);
    }

    /// Only a URL on the ListingSource's crawl host that redirects to another host shows the scrape
    /// circuit a move away from it. A URL left on a former host leads either to the shop's own
    /// pages, when its redirect onto the crawl host settled no move, or shows what became of the
    /// former host, so it shows none.
    #[test]
    fn should_give_the_scrape_circuit_an_off_host_target_only_for_a_url_on_the_crawl_host() {
        let candidate = ScraperCandidate {
            crawl_host: "new-home.example".to_owned(),
            ..scraper_candidate(
                "ListingSource",
                url::Url::parse("https://old-home.example/products/1").unwrap(),
            )
        };
        let failure_to = |url: &str, target: &str| {
            http_failure(
                &candidate,
                &ScraperError::RedirectOffHost {
                    url: url::Url::parse(url).unwrap(),
                    target: Box::new(url::Url::parse(target).unwrap()),
                    details: "redirect".to_owned(),
                },
                None,
            )
            .expect("an off-host redirect is an HTTP failure")
        };
        let former = "https://old-home.example/products/1";

        let onto_crawl_host = failure_to(former, "https://www.new-home.example/products/1");
        let former_elsewhere = failure_to(former, "https://marketplace.example/products/1");
        let crawl_host_elsewhere = failure_to(
            "https://new-home.example/products/1",
            "https://marketplace.example/products/1",
        );

        assert_eq!(onto_crawl_host.kind, NetworkErrorKind::UnsafeTarget);
        assert_eq!(onto_crawl_host.redirect_off_host, None);
        assert!(onto_crawl_host.answer(None).is_none());
        assert_eq!(former_elsewhere.redirect_off_host, None);
        assert!(former_elsewhere.answer(None).is_none());
        assert!(crawl_host_elsewhere.answer(None).is_some());
    }

    /// A shop that moved to another domain redirects every page there: distinct URLs
    /// redirecting to the same other host in a row open the scrape circuit and skip the rest of
    /// the batch, instead of each URL failing on its own.
    #[tokio::test]
    async fn should_open_a_redirect_off_host_burst_after_three_distinct_urls_redirect_to_one_host()
    {
        let urls = (1..=4)
            .map(|index| url::Url::parse(&format!("https://moved.example.com/product/{index}")))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(2)
            .withf(|_, _, error_kind, _, status_code, _, _| {
                error_kind == "UnsafeTarget" && status_code.is_none()
            })
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        let moved_to_new_home = DetectedDomainMove::of_redirect(
            "moved.example.com",
            &url::Url::parse("https://www.new-home.example/").unwrap(),
        );
        let evidence_move = moved_to_new_home.clone();
        scraper_candidates
            .expect_record_domain_move_evidence()
            .times(2)
            .withf(move |_, detected, url| {
                Some(detected) == evidence_move.as_ref() && !url.as_str().ends_with("/3")
            })
            .returning(|_, _, _| Box::pin(async { Ok(false) }));
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                request.url_failure.url.as_str().ends_with("/3")
                    && request.scrape_error_kind == DomainFailureKind::RedirectOffHostBurst
                    && request.scrape_status_code.is_none()
                    && request.next_scrape_at.is_some()
                    && request.detected_domain_move == moved_to_new_home
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(move |request| {
                let url = request.url;
                let target =
                    url::Url::parse(&format!("https://www.new-home.example{}", url.path()))
                        .unwrap();
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::RedirectOffHost {
                        url,
                        target: Box::new(target),
                        details: "redirect target host does not match configured host".to_owned(),
                    }))
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter()
                .map(|url| scraper_candidate("ListingSource", url))
                .collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "moved.example.com".to_owned(),
                listing_source_name: "Moved Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 3);
        assert_eq!(outcome.skipped, 1, "the URL after the burst");
    }

    /// URLs left on a host the ListingSource moved away from, whose redirects keep the page but
    /// lead to a third host, as a lapsed former domain parked elsewhere does, show nothing about
    /// the crawl host: they neither trip the circuit nor count as a domain move.
    #[tokio::test]
    async fn should_not_count_redirects_of_urls_left_on_a_former_host() {
        let urls = (1..=4)
            .map(|index| url::Url::parse(&format!("https://old-root.example/product/{index}")))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let candidate = |url: url::Url| ScraperCandidate {
            crawl_host: "new-root.example".to_owned(),
            ..scraper_candidate("ListingSource", url)
        };
        let listing_source_id = candidate(urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .times(4)
            .withf(|_, _, error_kind, _, _, _, _| error_kind == "UnsafeTarget")
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(4)
            .returning(move |request| {
                let url = request.url;
                let target =
                    url::Url::parse(&format!("https://parking.example{}", url.path())).unwrap();
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::RedirectOffHost {
                        url,
                        target: Box::new(target),
                        details: "redirect target host does not match configured host".to_owned(),
                    }))
                })
            });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter().map(candidate).collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "new-root.example".to_owned(),
                listing_source_name: "Moved Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 4);
        assert_eq!(outcome.skipped, 0, "no circuit stopped the batch");
    }

    /// A batch of two pages of a ListingSource with an undecided domain move: the crawl host
    /// serves the first, and the second too unless it redirects to the same page on another host.
    async fn batch_of_a_source_with_an_undecided_move(
        scraper_candidates: MockScraperCandidateService,
        redirect_second_page: bool,
    ) -> ScrapeBatchOutcome {
        let (candidates, listing_source_id) = source_batch("example.com", 2);
        let candidates = candidates
            .into_iter()
            .map(|candidate| ScraperCandidate {
                domain_move_undecided: true,
                ..candidate
            })
            .collect();
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(2)
            .returning(move |request| {
                let url = request.url;
                let redirects = redirect_second_page && url.path().ends_with("/2");
                let target =
                    url::Url::parse(&format!("https://new-home.example{}", url.path())).unwrap();
                Box::pin(async move {
                    if redirects {
                        scrape_outcome(Err(ScraperError::RedirectOffHost {
                            url,
                            target: Box::new(target),
                            details: "redirect target host does not match configured host"
                                .to_owned(),
                        }))
                    } else {
                        scrape_outcome(Ok(None))
                    }
                })
            });
        scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await
    }

    /// A shop whose crawl host serves its pages again did not move: the batch clears the move the
    /// console offers.
    #[tokio::test]
    async fn should_clear_an_undecided_domain_move_when_the_crawl_host_serves_pages() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_clear_undecided_domain_move()
            .once()
            .withf(|_, crawl_host| crawl_host == "example.com")
            .returning(|_, _| Box::pin(async { Ok(true) }));

        let outcome = batch_of_a_source_with_an_undecided_move(scraper_candidates, false).await;

        assert_eq!(outcome.scraped_pages.served(), 2);
    }

    /// A page that still redirects to another host keeps the move undecided, however many pages
    /// the crawl host served in the same batch.
    #[tokio::test]
    async fn should_keep_an_undecided_domain_move_while_a_page_redirects_off_host() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_record_domain_move_evidence()
            .once()
            .returning(|_, _, _| Box::pin(async { Ok(false) }));
        scraper_candidates
            .expect_clear_undecided_domain_move()
            .never();

        let outcome = batch_of_a_source_with_an_undecided_move(scraper_candidates, true).await;

        assert_eq!((outcome.scraped_pages.served(), outcome.failed), (1, 1));
    }

    #[tokio::test]
    async fn should_count_remaining_candidates_as_skipped_after_scrape_circuit_stop() {
        let urls = (1..=3)
            .map(|index| url::Url::parse(&format!("https://stop.example.com/product/{index}")))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let listing_source_id =
            scraper_candidate("ListingSource", urls[0].clone()).listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::HttpStatus(429),
                    details: "too many requests".to_owned(),
                }))
            })
        });

        let (command_tx, _command_rx) = mpsc::channel(1);
        let outcome = scrape_batch_candidates(
            urls.into_iter()
                .map(|url| scraper_candidate("ListingSource", url))
                .collect(),
            ScrapeBatchContext {
                scraper: Arc::new(scraper_service),
                scraper_candidates: Arc::new(scraper_candidates),
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id,
                crawl_host: "example.com".to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            },
        )
        .await;

        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.succeeded, 0);
        assert_eq!(outcome.skipped, 2);
        assert_eq!(3, outcome.succeeded + outcome.failed + outcome.skipped);
    }

    fn source_batch(host: &str, count: usize) -> (Vec<ScraperCandidate>, ListingSourceId) {
        let candidates: Vec<ScraperCandidate> = (1..=count)
            .map(|index| {
                let url = url::Url::parse(&format!("https://{host}/product/{index}")).unwrap();
                scraper_candidate("ListingSource", url)
            })
            .collect();
        let listing_source_id = candidates[0].listing_source_id;
        (candidates, listing_source_id)
    }

    fn batch_context_of(
        scraper_candidates: MockScraperCandidateService,
        scraper_service: MockScraperService,
        listing_source_id: ListingSourceId,
        batch_time_budget: Duration,
    ) -> ScrapeBatchContext {
        let (command_tx, _command_rx) = mpsc::channel(1);
        ScrapeBatchContext {
            scraper: Arc::new(scraper_service),
            scraper_candidates: Arc::new(scraper_candidates),
            lock_manager: Arc::new(LocalLockManager::new()),
            command_tx,
            budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
            listing_source_id,
            crawl_host: "example.com".to_owned(),
            listing_source_name: "Example Shop".to_owned(),
            batch_time_budget,
            stop: CronStop::default(),
            claimed_identities: Arc::default(),
        }
    }

    #[tokio::test]
    async fn should_defer_the_rest_of_the_batch_after_robots_txt_is_unreachable() {
        let (candidates, listing_source_id) = source_batch("unreachable.example.com", 3);
        // One failure row for the refused URL, none for the deferred rest.
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(|_, _, error_kind, _, _, _, _| error_kind == "RobotsUnreachable")
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::RobotsUnreachable,
                    details: "robots.txt is unreachable".to_owned(),
                }))
            })
        });

        let outcome = scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await;

        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.deferred_urls, 2);
    }

    /// A `Crawl-delay` the crawler does not honour refuses every URL of the origin: one URL
    /// records the refusal and its 24 h cooldown, the rest of the batch waits for a later pass.
    #[tokio::test]
    async fn should_defer_the_rest_of_the_batch_after_robots_txt_asks_for_too_long_a_crawl_delay() {
        let (candidates, listing_source_id) = source_batch("slow.example.com", 3);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(|_, _, error_kind, _, _, _, _| error_kind == "RobotsCrawlDelayTooLong")
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::HttpError {
                    url,
                    kind: NetworkErrorKind::RobotsCrawlDelayTooLong,
                    details: "robots.txt asks for a longer delay than the crawler honours"
                        .to_owned(),
                }))
            })
        });

        let outcome = scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await;

        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.deferred_urls, 2);
        assert_eq!(
            outcome.deferred_reasons.get("robots_crawl_delay_too_long"),
            Some(&2)
        );
    }

    fn dropped_connection_outcome(url: url::Url, kind: NetworkErrorKind) -> ScrapeOutcome {
        scrape_outcome(Err(ScraperError::HttpError {
            url,
            kind,
            details: "connection closed before message completed".to_owned(),
        }))
    }

    /// A shop that drops the connection of its robots.txt refuses the crawler before any page:
    /// the failure is recorded as circuit evidence and the rest of the batch waits for a later
    /// pass instead of asking robots.txt again for every URL.
    #[tokio::test]
    async fn should_defer_the_rest_of_the_batch_after_the_shop_drops_robots_txt() {
        let (candidates, listing_source_id) = source_batch("dropping.example.com", 3);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(|request| {
                request.url_failure.error_kind == "RobotsConnectionDropped"
                    && request.scrape_error_kind == DomainFailureKind::ConnectionDropped
                    && request.next_scrape_at.is_none()
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                dropped_connection_outcome(url, NetworkErrorKind::RobotsConnectionDropped)
            })
        });

        let outcome = scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await;

        assert_eq!(outcome.failed, 1);
        assert_eq!(
            outcome.deferred_reasons.get("robots_connection_dropped"),
            Some(&2)
        );
    }

    /// A dropped page connection leaves the batch running, and the next dropped connection of
    /// the batch opens the circuit, which skips the rest.
    #[tokio::test]
    async fn should_open_the_circuit_on_the_second_dropped_page_connection_of_a_batch() {
        let (candidates, listing_source_id) = source_batch("dropping.example.com", 3);
        let mut scraper_candidates = MockScraperCandidateService::new();
        let mut writes = mockall::Sequence::new();
        for opens in [false, true] {
            scraper_candidates
                .expect_mark_fetch_failure_and_open_scrape_circuit()
                .once()
                .in_sequence(&mut writes)
                .withf(move |request| {
                    request.url_failure.error_kind == "ConnectionDropped"
                        && request.scrape_error_kind == DomainFailureKind::ConnectionDropped
                        && request.next_scrape_at.is_some() == opens
                })
                .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));
        }
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(2)
            .returning(|request| {
                let url = request.url;
                Box::pin(async move {
                    dropped_connection_outcome(url, NetworkErrorKind::ConnectionDropped)
                })
            });

        let outcome = scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await;

        assert_eq!(outcome.failed, 2);
        assert_eq!(outcome.skip_reasons.get("scrape_circuit_open"), Some(&1));
        assert_eq!(outcome.deferred_urls, 0);
    }

    /// Regression check for a host that drops every connection, robots.txt included, as the
    /// shops of #2955 do for the crawler's user agent: the first pass records one failure and
    /// defers the rest without a fetch, the next pass opens the circuit on its first URL with the
    /// grown cooldown and skips the rest, so no pass asks robots.txt once per candidate URL.
    #[tokio::test]
    async fn should_open_the_circuit_on_the_next_pass_when_a_host_drops_every_connection() {
        let first_pass = robots_dropping_pass(ScrapeHealthSnapshot::default(), |request| {
            request.next_scrape_at.is_none()
        })
        .await;
        let after_first_pass = ScrapeHealthSnapshot {
            scrape_failure_streak: 1,
            last_scrape_error_kind: Some(DomainFailureKind::ConnectionDropped.as_str().to_owned()),
            next_scrape_at: None,
        };
        let second_pass = robots_dropping_pass(after_first_pass, |request| {
            let cooldown = request
                .next_scrape_at
                .map(|at| at - time::OffsetDateTime::now_utc());
            cooldown.is_some_and(|cooldown| {
                (time::Duration::minutes(59)..=time::Duration::minutes(60)).contains(&cooldown)
            })
        })
        .await;

        assert_eq!(first_pass.failed, 1);
        assert_eq!(
            first_pass.deferred_reasons.get("robots_connection_dropped"),
            Some(&99)
        );
        assert_eq!(second_pass.failed, 1);
        assert_eq!(
            second_pass.skip_reasons.get("scrape_circuit_open"),
            Some(&99)
        );
        assert_eq!(second_pass.deferred_urls, 0);
    }

    /// One scraper pass of a 100-URL batch against a host whose robots.txt connection is always
    /// dropped, selected with `scrape_health`; `expected_write` judges the one circuit write.
    async fn robots_dropping_pass(
        scrape_health: ScrapeHealthSnapshot,
        expected_write: fn(&ScrapeCircuitOpenRequest) -> bool,
    ) -> ScrapeBatchOutcome {
        let (mut candidates, listing_source_id) = source_batch("dropping.example.com", 100);
        for candidate in &mut candidates {
            candidate.scrape_health = scrape_health.clone();
        }
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                request.scrape_error_kind == DomainFailureKind::ConnectionDropped
                    && expected_write(request)
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                dropped_connection_outcome(url, NetworkErrorKind::RobotsConnectionDropped)
            })
        });

        scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                CrawlerCronConfig::default().scraper_batch_time_budget,
            ),
        )
        .await
    }

    #[tokio::test]
    async fn should_defer_urls_left_when_the_scraper_batch_time_budget_runs_out() {
        let (candidates, listing_source_id) = source_batch("slow.example.com", 3);
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .once()
            .returning(|_| Box::pin(async { scrape_outcome(Ok(None)) }));

        let outcome = scrape_batch_candidates(
            candidates,
            batch_context_of(
                scraper_candidates,
                scraper_service,
                listing_source_id,
                Duration::ZERO,
            ),
        )
        .await;

        assert_eq!(outcome.skipped, 1);
        assert_eq!(outcome.deferred_urls, 2);
    }

    #[tokio::test]
    async fn should_defer_urls_left_in_the_scraper_batch_once_stopped() {
        let (candidates, listing_source_id) = source_batch("stopping.example.com", 3);
        let stop = CronStop::default();
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_as_scraped()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let mut scraper_service = MockScraperService::new();
        let stop_during_scrape = stop.clone();
        scraper_service.expect_scrape().once().returning(move |_| {
            stop_during_scrape.request();
            Box::pin(async { scrape_outcome(Ok(None)) })
        });
        let mut context = batch_context_of(
            scraper_candidates,
            scraper_service,
            listing_source_id,
            CrawlerCronConfig::default().scraper_batch_time_budget,
        );
        context.stop = stop;

        let outcome = scrape_batch_candidates(candidates, context).await;

        assert_eq!(outcome.skipped, 1);
        assert_eq!(outcome.deferred_urls, 2);
    }

    #[tokio::test]
    async fn should_continue_same_source_after_retryable_network_failure() {
        let first_url = url::Url::parse("https://same-source.com/product/1").unwrap();
        let second_url = url::Url::parse("https://same-source.com/product/2").unwrap();
        let first_candidate_url = first_url.clone();
        let second_candidate_url = second_url.clone();

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                let first_candidate_url = first_candidate_url.clone();
                let second_candidate_url = second_candidate_url.clone();
                vec![
                    scraper_candidate("ListingSource", first_candidate_url),
                    scraper_candidate("ListingSource", second_candidate_url),
                ]
            }));
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                request.url_failure.url == first_url
                    && request.url_failure.error_kind == "HTTP_429"
                    && request.url_failure.status_code == Some(429)
                    && request
                        .url_failure
                        .expected_last_captured_raw_input_sha256
                        .is_none()
                    && request.scrape_error_kind
                        == crate::network::policy::DomainFailureKind::Http429
                    && request.scrape_status_code == Some(429)
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let scrape_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let scrape_count_for_mock = Arc::clone(&scrape_count);
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(1)
            .returning(move |request| {
                let url = request.url;
                let attempt = scrape_count_for_mock.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if attempt == 0 {
                        scrape_outcome(Err(ScraperError::HttpError {
                            url,
                            kind: crate::network::policy::NetworkErrorKind::HttpStatus(429),
                            details: "too many requests".to_string(),
                        }))
                    } else {
                        scrape_outcome(Ok(None))
                    }
                })
            });

        let job = scraper_job(
            CrawlerCronConfig {
                scraper_domain_delay: Duration::from_millis(1),
                ..CrawlerCronConfig::default()
            },
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
        assert_eq!(scrape_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn should_mark_fetch_failure_for_llm_budget_exceeded_error() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![scraper_candidate(
                    "Test ListingSource",
                    url::Url::parse("https://example.com/product/1").unwrap(),
                )]
            }));
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().returning(|request| {
            let url = request.url;
            let listing_source_id = request.listing_source_id;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::LlmBudgetExceeded {
                    listing_source_id,
                    url,
                    max_calls: 5,
                }))
            })
        });

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_defer_remaining_listing_source_candidates_when_schema_review_is_pending() {
        let listing_source_id = ListingSourceId::new();
        let first_url = url::Url::parse("https://example.com/product/1").unwrap();
        let second_url = url::Url::parse("https://example.com/product/2").unwrap();

        let first_url_for_candidates = first_url.clone();
        let second_url_for_candidates = second_url.clone();
        let waiting_url = first_url.clone();

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                let mut first =
                    scraper_candidate("Test ListingSource", first_url_for_candidates.clone());
                first.listing_source_id = listing_source_id;
                let mut second =
                    scraper_candidate("Test ListingSource", second_url_for_candidates.clone());
                second.listing_source_id = listing_source_id;
                vec![first, second]
            }));
        scraper_candidates
            .expect_mark_waiting_on_schema_review()
            .once()
            .withf(move |request| {
                request.url_failure.listing_source_id == listing_source_id
                    && request.url_failure.url == first_url
                    && request.url_failure.error_kind == "PendingSchemaReview"
                    && request
                        .url_failure
                        .expected_last_captured_raw_input_sha256
                        .is_none()
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        scraper_candidates.expect_mark_fetch_failure().never();

        // The first page waits on the pending review, so the second is never fetched.
        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .once()
            .returning(move |request| {
                let url = request.url;
                let waits = url == waiting_url;
                Box::pin(async move {
                    if waits {
                        scrape_outcome(Err(ScraperError::PendingSchemaReview {
                            url,
                            review_id: crate::CrawlerReviewId::new(),
                        }))
                    } else {
                        scrape_outcome(Ok(None))
                    }
                })
            });

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    mod mass_removal_guard {
        use super::*;
        use crate::scraper::removal_guard::MassRemovalEpisode;

        const HOST: &str = "removals.example";

        /// `count` product URLs of one ListingSource, each with a captured listing, which a
        /// removal withdraws.
        fn captured_batch(count: usize) -> (Vec<ScraperCandidate>, ListingSourceId) {
            let (mut candidates, listing_source_id) = source_batch(HOST, count);
            for (index, candidate) in candidates.iter_mut().enumerate() {
                candidate.last_source_listing_id = Some(format!("listing-{index}"));
            }
            (candidates, listing_source_id)
        }

        fn removal_sha256(url: &url::Url) -> Vec<u8> {
            crawler_verified_removal_input(url)
                .and_then(|input| input.hash())
                .map(|hash| hash.as_bytes().to_vec())
                .unwrap_or_else(|error| panic!("test removal hash: {error}"))
        }

        /// A shop that answers the first `removed` product URLs of the batch with 404 and serves
        /// the rest unchanged.
        fn shop_removing_the_first(removed: usize) -> MockScraperService {
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(move |request| {
                let index: usize = request
                    .url
                    .path()
                    .rsplit('/')
                    .next()
                    .and_then(|index| index.parse().ok())
                    .unwrap_or_else(|| panic!("test URL {}", request.url));
                let result = if index <= removed {
                    Err(ScraperError::product_listing_removed(
                        request.url,
                        "HTTP status 404",
                        RemovalEvidence::gone_status(404),
                        Vec::new(),
                    ))
                } else {
                    Ok(None)
                };
                Box::pin(async move { scrape_outcome(result) })
            });
            scraper_service
        }

        fn batch_context(
            scraper_candidates: MockScraperCandidateService,
            scraper_service: MockScraperService,
            listing_source_id: ListingSourceId,
        ) -> (ScrapeBatchContext, mpsc::Receiver<QueuedRawCapture>) {
            let (command_tx, command_rx) = mpsc::channel(64);
            let ctx = ScrapeBatchContext {
                command_tx,
                crawl_host: HOST.to_owned(),
                listing_source_name: "Example Shop".to_owned(),
                ..batch_context_of(
                    scraper_candidates,
                    scraper_service,
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                )
            };
            (ctx, command_rx)
        }

        /// A candidate service whose ListingSource carries the given confirmation end and,
        /// without one, a mass removal that its batches began to hold just now.
        fn confirmed_until(
            scraper_candidates: MockScraperCandidateService,
            confirmed_until: Option<time::OffsetDateTime>,
        ) -> MockScraperCandidateService {
            let now = time::OffsetDateTime::now_utc();
            holding(
                scraper_candidates,
                confirmed_until,
                MassRemovalHold::Held(Some(MassRemovalEpisode {
                    held_since: now,
                    last_held: now,
                    live_pages: 0,
                })),
            )
        }

        /// A candidate service whose ListingSource carries the given confirmation end and,
        /// without one, records the batch's held mass removal as `hold`.
        fn holding(
            mut scraper_candidates: MockScraperCandidateService,
            confirmed_until: Option<time::OffsetDateTime>,
            hold: MassRemovalHold,
        ) -> MockScraperCandidateService {
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(move |_, _| Box::pin(async move { Ok(confirmed_until) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .times(usize::from(confirmed_until.is_none()))
                .returning(move |_, _| Box::pin(async move { Ok(hold) }));
            scraper_candidates
        }

        fn forgetting(times: usize) -> MockScraperCandidateService {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .times(times)
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .never();
            scraper_candidates
        }

        fn queued_removals(command_rx: &mut mpsc::Receiver<QueuedRawCapture>) -> usize {
            std::iter::from_fn(|| command_rx.try_recv().ok())
                .filter(|queued| {
                    matches!(
                        queued.request.on_success,
                        RawCaptureSuccessAction::MarkRemoved(_)
                    )
                })
                .count()
        }

        fn new_removal(candidate: &ScraperCandidate, removal: ListingRemoval) -> NewRemoval {
            NewRemoval {
                candidate: candidate.clone(),
                input: crawler_verified_removal_input(&candidate.url)
                    .unwrap_or_else(|error| panic!("test removal input: {error}")),
                raw_input_sha256: removal_sha256(&candidate.url),
                removal,
                telemetry: ScrapeTelemetry::default(),
            }
        }

        fn gone(candidate: &ScraperCandidate) -> ListingRemoval {
            ListingRemoval {
                url: candidate.url.clone(),
                details: "HTTP status 404".to_owned(),
                evidence: RemovalEvidence::gone_status(404),
                removed_by_templates: Vec::new(),
                retired_as_duplicate: None,
            }
        }

        /// A batch must not withdraw a declared copy whose carrier stopped carrying: one whose
        /// own removal it found, or one it retired since; the copy still shows the product, so it
        /// waits for the next pass, which captures it once the carrier is gone (#3261).
        #[tokio::test]
        async fn should_set_aside_a_declared_copy_whose_carrier_stopped_carrying() {
            let (candidates, listing_source_id) = captured_batch(5);
            let [carrier, copy, removed, copy_of_live, copy_of_retired] = &candidates[..] else {
                panic!("five candidates");
            };
            let at =
                |path: &str| url::Url::parse(&format!("https://{HOST}/product/{path}")).unwrap();
            let (live, retired) = (at("live"), at("retired"));
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_declared_carrier()
                .times(2)
                .returning(move |_, _, declared| {
                    let carrier = declared[0].clone();
                    Box::pin(async move {
                        Ok((carrier.path() == "/product/live").then(|| {
                            crate::scraper::candidate_service::DeclaredCarrier {
                                url: carrier,
                                source_listing_id: "7".to_owned(),
                                declared_copies: 0,
                            }
                        }))
                    })
                });
            let (ctx, _command_rx) = batch_context(
                scraper_candidates,
                MockScraperService::new(),
                listing_source_id,
            );
            let carrier_of = |copy: &ScraperCandidate, carrier: &url::Url| {
                ListingRemoval::declared_copy(
                    copy.url.clone(),
                    carrier.clone(),
                    crate::scraper::same_product::PageDeclaration::LanguageAlternate,
                )
            };

            let (kept, set_aside) = set_aside_copies_of_gone_carriers(
                vec![
                    new_removal(carrier, gone(carrier)),
                    new_removal(copy, carrier_of(copy, &carrier.url)),
                    new_removal(removed, gone(removed)),
                    new_removal(copy_of_live, carrier_of(copy_of_live, &live)),
                    new_removal(copy_of_retired, carrier_of(copy_of_retired, &retired)),
                ],
                &ctx,
            )
            .await;

            let urls = |removals: &[NewRemoval]| {
                removals
                    .iter()
                    .map(|removal| removal.candidate.url.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                urls(&kept),
                [
                    carrier.url.clone(),
                    removed.url.clone(),
                    copy_of_live.url.clone()
                ],
                "the copy of a carrier that still carries is withdrawn"
            );
            assert_eq!(
                urls(&set_aside),
                [copy.url.clone(), copy_of_retired.url.clone()]
            );
        }

        /// A URL that never captured a listing withdraws none, such as the declared copies of a
        /// product the shop deleted in every language, put back once their carrier went: the
        /// guard neither counts nor holds their removals.
        #[tokio::test]
        async fn should_capture_the_removals_of_urls_that_never_captured_a_listing() {
            let (candidates, listing_source_id) = source_batch(HOST, 12);
            let mut scraper_candidates = forgetting(12);
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .never();
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 12);
            assert_eq!(outcome.skip_reasons.get("mass_removal_held"), None);
        }

        /// The removals of URLs that never captured a listing leave the scraped URLs as well as
        /// the removals, so a fault that makes every page look removed is held for the captured
        /// listings however many never-captured URLs it finds removed beside them.
        #[tokio::test]
        async fn should_hold_the_captured_listings_of_a_mass_removal_beside_never_captured_urls() {
            let (mut candidates, listing_source_id) = source_batch(HOST, 24);
            for (index, candidate) in candidates.iter_mut().enumerate().skip(12) {
                candidate.last_source_listing_id = Some(format!("listing-{index}"));
            }
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .times(12)
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .withf(|_, _, kind, message, _| {
                    kind == MASS_REMOVAL_HELD_ERROR_KIND && message.contains("12 of the 12")
                })
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                confirmed_until(scraper_candidates, None),
                shop_removing_the_first(24),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                queued_removals(&mut command_rx),
                12,
                "only the never-captured URLs' removals"
            );
            assert_eq!(outcome.skip_reasons.get("mass_removal_held"), Some(&12));
        }

        /// Each held URL records its own evidence first, then the batch's share, then the
        /// removal's details, so the 200 characters the console shows name why each listing
        /// would be withdrawn, and where a redirect led, before an operator confirms.
        #[tokio::test]
        async fn should_record_each_held_removal_with_its_own_evidence() {
            let (candidates, listing_source_id) = captured_batch(12);
            let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut scraper_candidates = MockScraperCandidateService::new();
            let recorded = held.clone();
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(11)
                .returning(move |_, url, _, message, _| {
                    recorded
                        .lock()
                        .unwrap_or_else(|error| panic!("held messages: {error}"))
                        .push((url.path().to_owned(), message.to_owned()));
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let recorded = held.clone();
            scraper_candidates
                .expect_mark_unsettled_redirect()
                .times(1)
                .returning(move |request| {
                    recorded
                        .lock()
                        .unwrap_or_else(|error| panic!("held messages: {error}"))
                        .push((
                            request.url.path().to_owned(),
                            request.outcome_message.clone(),
                        ));
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(|request| {
                let path = request.url.path().to_owned();
                let result = Err(if path.ends_with("/12") {
                    ScraperError::product_listing_removed(
                        request.url.clone(),
                        format!(
                            "the page became a placeholder of the product template: the title the cached schemas read is empty and no price, availability or product markup shows: original={}",
                            request.url
                        ),
                        RemovalEvidence::page(
                            RemovalEvidenceKind::PlaceholderPage,
                            request.url,
                            Some(200),
                        ),
                        Vec::new(),
                    )
                } else if path.ends_with("/11") {
                    let target = url::Url::parse("https://example.com/sold-items-of-the-shop")
                        .unwrap_or_else(|error| panic!("test target: {error}"));
                    ScraperError::product_listing_removed(
                        request.url.clone(),
                        format!(
                            "product URL keeps redirecting outside its product URL pattern to a page many other product URLs of its ListingSource redirect to: original={}, final={target}",
                            request.url
                        ),
                        RemovalEvidence::page(
                            RemovalEvidenceKind::RedirectToSharedPage,
                            target,
                            Some(200),
                        ),
                        Vec::new(),
                    )
                } else {
                    ScraperError::product_listing_removed(
                        request.url,
                        "HTTP status 404",
                        RemovalEvidence::gone_status(404),
                        Vec::new(),
                    )
                });
                Box::pin(async move { scrape_outcome(result) })
            });
            let (ctx, _command_rx) = batch_context(
                confirmed_until(scraper_candidates, None),
                scraper_service,
                listing_source_id,
            );

            scrape_batch_candidates(candidates, ctx).await;

            let held = held
                .lock()
                .unwrap_or_else(|error| panic!("held messages: {error}"))
                .clone();
            let shown_of = |suffix: &str| {
                held.iter()
                    .find(|(path, _)| path.ends_with(suffix))
                    .map(|(_, message)| message.chars().take(200).collect::<String>())
                    .unwrap_or_else(|| panic!("no held URL ending in {suffix}: {held:?}"))
            };
            let share = "; held as 12 of the 12 URLs the batch scraped; ";
            assert_eq!(
                shown_of("/1"),
                format!("the shop answered that the page is gone{share}HTTP status 404")
            );
            assert!(
                shown_of("/11").starts_with(&format!(
                    "the product URL redirected to a page many product URLs redirect to \
                     (https://example.com/sold-items-of-the-shop){share}product URL keeps"
                )),
                "{}",
                shown_of("/11")
            );
            assert!(
                shown_of("/12").starts_with(&format!(
                    "the page became a placeholder of the product template{share}the page became"
                )),
                "{}",
                shown_of("/12")
            );
        }

        /// A fault that makes every page of a shop look removed must not withdraw its catalogue:
        /// the batch keeps every listing and records each URL as scraped without a capture.
        #[tokio::test]
        async fn should_hold_every_new_removal_when_a_batch_would_remove_most_of_its_urls() {
            let (candidates, listing_source_id) = captured_batch(12);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .withf(|_, _, kind, message, _| {
                    kind == MASS_REMOVAL_HELD_ERROR_KIND && message.contains("12 of the 12")
                })
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                confirmed_until(scraper_candidates, None),
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!((outcome.succeeded, outcome.skipped), (0, 12));
            assert_eq!(outcome.failed, 0);
            assert_eq!(
                outcome.scraped_pages,
                ScrapedPages {
                    skipped: 12,
                    ..ScrapedPages::default()
                },
                "a held removal is no removal"
            );
        }

        #[tokio::test]
        async fn should_capture_the_removals_of_a_batch_that_keeps_half_of_its_urls() {
            let (candidates, listing_source_id) = captured_batch(20);
            let mut scraper_candidates = forgetting(10);
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .never();
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(10),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 10);
            assert_eq!((outcome.succeeded, outcome.skipped), (10, 10));
            assert_eq!(
                outcome.scraped_pages,
                ScrapedPages {
                    removed: 10,
                    unchanged: 10,
                    ..ScrapedPages::default()
                }
            );
        }

        #[tokio::test]
        async fn should_capture_a_mass_removal_an_operator_confirmed_for_the_listing_source() {
            let (candidates, listing_source_id) = captured_batch(12);
            let confirmation_end = time::OffsetDateTime::now_utc() + time::Duration::hours(1);
            let (ctx, mut command_rx) = batch_context(
                confirmed_until(forgetting(12), Some(confirmation_end)),
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 12);
            assert_eq!(outcome.succeeded, 12);
        }

        /// The scraper confirms a mass removal its batches held for days itself.
        #[tokio::test]
        async fn should_capture_a_mass_removal_its_batches_held_for_days() {
            let (candidates, listing_source_id) = captured_batch(12);
            let now = time::OffsetDateTime::now_utc();
            let (ctx, mut command_rx) = batch_context(
                holding(
                    forgetting(12),
                    None,
                    MassRemovalHold::SelfConfirmed {
                        episode: MassRemovalEpisode {
                            held_since: now - time::Duration::days(3),
                            last_held: now,
                            live_pages: 30,
                        },
                        confirmed_until: now + time::Duration::hours(24),
                        rearmed_held_urls: 40,
                    },
                ),
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 12);
            assert_eq!(outcome.succeeded, 12);
        }

        /// The batch reads the confirmation that admits it and records its hold with what the
        /// shop answered: 12 gone statuses among 16 scraped URLs leave 4 pages offered.
        #[tokio::test]
        async fn should_record_the_held_batch_with_the_shops_answers_and_its_offered_pages() {
            let (candidates, listing_source_id) = captured_batch(16);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .withf(|_, batch| {
                    *batch
                        == HeldBatch {
                            live_pages: 4,
                            shop_answered: true,
                        }
                })
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .withf(|_, batch| {
                    *batch
                        == HeldBatch {
                            live_pages: 4,
                            shop_answered: true,
                        }
                })
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(MassRemovalHold::Vetoed) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_as_scraped()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(12),
                listing_source_id,
            );

            scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
        }

        /// One removal the crawler judged by its own rules among the shop's gone statuses makes
        /// the batch no shop's answer: the confirmation it reads and the hold it records both
        /// see that, so the scraper's own confirmation admits none of its removals.
        #[tokio::test]
        async fn should_show_a_removal_the_crawler_judged_to_the_confirmation_and_the_hold() {
            let (candidates, listing_source_id) = captured_batch(16);
            let crawler_judged = HeldBatch {
                live_pages: 4,
                shop_answered: false,
            };
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .withf(move |_, batch| *batch == crawler_judged)
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .withf(move |_, batch| *batch == crawler_judged)
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(MassRemovalHold::Held(None)) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_as_scraped()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(|request| {
                let index: usize = request
                    .url
                    .path()
                    .rsplit('/')
                    .next()
                    .and_then(|index| index.parse().ok())
                    .unwrap_or_else(|| panic!("test URL {}", request.url));
                let result = match index {
                    1..=11 => Err(ScraperError::product_listing_removed(
                        request.url,
                        "HTTP status 404",
                        RemovalEvidence::gone_status(404),
                        Vec::new(),
                    )),
                    12 => Err(ScraperError::product_listing_removed(
                        request.url.clone(),
                        "the page became a placeholder",
                        RemovalEvidence::page(
                            RemovalEvidenceKind::PlaceholderPage,
                            request.url,
                            Some(200),
                        ),
                        Vec::new(),
                    )),
                    _ => Ok(None),
                };
                Box::pin(async move { scrape_outcome(result) })
            });
            let (ctx, mut command_rx) =
                batch_context(scraper_candidates, scraper_service, listing_source_id);

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!(outcome.skip_reasons.get("mass_removal_held"), Some(&12));
        }

        /// A page that failed to load shows no product the shop still offers: a block that
        /// answers some URLs 404 and the rest 500 must never count toward self-confirmation. Nor
        /// does a listing page under a listing-row rule, whose scrape reads rows, not a product.
        #[tokio::test]
        async fn should_count_only_the_pages_the_batch_found_offered_in_its_held_batch() {
            let (mut candidates, listing_source_id) = captured_batch(18);
            let under_rows =
                crate::spider::classification::product_url_pattern::ProductUrlPattern::parse(
                    "/product/",
                )
                .and_then(|pattern| {
                    pattern.with_listing_rows(Some(
                        crate::spider::classification::listing_rows::ListingRows {
                            row: "div.item".to_owned(),
                            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                                name: "id".to_owned(),
                            },
                        },
                    ))
                })
                .unwrap_or_else(|error| panic!("test pattern: {error}"));
            for candidate in &mut candidates[14..17] {
                candidate.url_pattern = Some(under_rows.clone());
            }
            // An item URL under the rule names a row the shop still shows: it counts.
            candidates[16].url.set_query(Some("aura-row=item-17"));
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .withf(|_, batch| {
                    *batch
                        == HeldBatch {
                            live_pages: 2,
                            shop_answered: true,
                        }
                })
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(MassRemovalHold::Vetoed) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_fetch_failure()
                .times(2)
                .returning(|_, _, _, _, _, _, _| {
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            scraper_candidates
                .expect_mark_as_scraped()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(move |request| {
                let index: usize = request
                    .url
                    .path()
                    .rsplit('/')
                    .next()
                    .and_then(|index| index.parse().ok())
                    .unwrap_or_else(|| panic!("test URL {}", request.url));
                let url = request.url;
                let result = match index {
                    ..=12 => Err(ScraperError::product_listing_removed(
                        url,
                        "HTTP status 404",
                        RemovalEvidence::gone_status(404),
                        Vec::new(),
                    )),
                    13 | 14 => Err(ScraperError::HttpError {
                        url,
                        kind: NetworkErrorKind::HttpStatus(500),
                        details: "internal server error".to_string(),
                    }),
                    _ => Ok(None),
                };
                Box::pin(async move { scrape_outcome(result) })
            });
            let (ctx, mut command_rx) =
                batch_context(scraper_candidates, scraper_service, listing_source_id);

            scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
        }

        /// A listing page under a listing-row rule is no product page: it dilutes no mass removal
        /// of the items its rows named, such as after the shop changed its keys.
        #[tokio::test]
        async fn should_not_count_listing_pages_among_the_urls_a_batch_scraped() {
            let (mut candidates, listing_source_id) = captured_batch(20);
            let under_rows =
                crate::spider::classification::product_url_pattern::ProductUrlPattern::parse(
                    "/product/",
                )
                .and_then(|pattern| {
                    pattern.with_listing_rows(Some(
                        crate::spider::classification::listing_rows::ListingRows {
                            row: "div.item".to_owned(),
                            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                                name: "id".to_owned(),
                            },
                        },
                    ))
                })
                .unwrap_or_else(|error| panic!("test pattern: {error}"));
            for candidate in &mut candidates[10..] {
                candidate.url_pattern = Some(under_rows.clone());
            }
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(MassRemovalHold::Vetoed) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(10)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_as_scraped()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(10),
                listing_source_id,
            );

            scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0, "the removals are held");
        }

        /// A listing page found removed, one with a listing of its own captured before its rule,
        /// is a removal like any other, and stays among the URLs the batch scraped.
        #[tokio::test]
        async fn should_count_a_removed_listing_page_among_the_urls_a_batch_scraped() {
            let (mut candidates, listing_source_id) = captured_batch(20);
            let under_rows =
                crate::spider::classification::product_url_pattern::ProductUrlPattern::parse(
                    "/product/",
                )
                .and_then(|pattern| {
                    pattern.with_listing_rows(Some(
                        crate::spider::classification::listing_rows::ListingRows {
                            row: "div.item".to_owned(),
                            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                                name: "id".to_owned(),
                            },
                        },
                    ))
                })
                .unwrap_or_else(|error| panic!("test pattern: {error}"));
            for candidate in &mut candidates[..10] {
                candidate.url_pattern = Some(under_rows.clone());
            }
            let mut scraper_candidates = forgetting(10);
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .never();
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(10),
                listing_source_id,
            );

            scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                queued_removals(&mut command_rx),
                10,
                "half the batch is no mass removal"
            );
        }

        /// The guard fails closed: a hold it cannot record confirms nothing.
        #[tokio::test]
        async fn should_hold_a_mass_removal_whose_hold_cannot_be_recorded() {
            let (candidates, listing_source_id) = captured_batch(12);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .times(1)
                .returning(|_, _| Box::pin(async { Err(sqlx::Error::PoolClosed) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!(outcome.succeeded, 0);
        }

        /// The guard fails closed: a confirmation it cannot read is no confirmation.
        #[tokio::test]
        async fn should_hold_a_mass_removal_when_the_confirmation_cannot_be_read() {
            let (candidates, listing_source_id) = captured_batch(12);
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(|_, _| Box::pin(async { Err(sqlx::Error::PoolClosed) }));
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(12)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(12),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!((outcome.succeeded, outcome.skipped), (0, 12));
        }

        /// A held shared-redirect removal keeps the URL's streak at its target, so the scrape an
        /// operator's confirmation makes due captures the removal instead of starting over.
        #[tokio::test]
        async fn should_keep_the_redirect_streak_of_a_held_shared_redirect_removal() {
            let error_page = url::Url::parse(&format!("https://{HOST}/error.aspx")).unwrap();
            let (mut candidates, listing_source_id) = captured_batch(12);
            for candidate in &mut candidates {
                candidate.unsettled_redirect = Some(UnsettledRedirect {
                    destination: error_page.clone(),
                    streak: 1,
                });
            }
            let mut scraper_service = MockScraperService::new();
            let destination = error_page.clone();
            scraper_service.expect_scrape().returning(move |_| {
                let destination = destination.clone();
                Box::pin(async move {
                    scrape_outcome(Err(ScraperError::RedirectTargetUnverified { destination }))
                })
            });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_count_urls_at_redirect_target()
                .returning(|_, _, _, _| Box::pin(async { Ok(9) }));
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .never();
            let before = time::OffsetDateTime::now_utc();
            let expected_destination = error_page.clone();
            scraper_candidates
                .expect_mark_unsettled_redirect()
                .times(12)
                .withf(move |request| {
                    request.outcome_kind == MASS_REMOVAL_HELD_ERROR_KIND
                        && request.redirect.destination == expected_destination
                        && request.redirect.streak == 2
                        && retry_due_after(request.next_retry_at, before, Duration::ZERO)
                })
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, mut command_rx) = batch_context(
                confirmed_until(scraper_candidates, None),
                scraper_service,
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!((outcome.succeeded, outcome.skipped), (0, 12));
        }

        fn outcome_labels(
            events: &crate::test_support::logged_events::LoggedEvents,
        ) -> Vec<String> {
            events
                .named(URL_OUTCOME_EVENT_NAME)
                .iter()
                .filter_map(|logged| logged.field("outcome").map(str::to_owned))
                .collect()
        }

        const URL_OUTCOME_EVENT_NAME: &str = "crawler.scraper.url_outcome";

        #[tokio::test]
        async fn should_log_one_url_outcome_per_removal_whether_it_was_held_or_captured() {
            let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
            let (candidates, listing_source_id) = captured_batch(20);
            let (ctx, _command_rx) = batch_context(
                forgetting(10),
                shop_removing_the_first(10),
                listing_source_id,
            );
            scrape_batch_candidates(candidates, ctx).await;
            let captured = outcome_labels(&events);
            assert_eq!(
                captured.iter().filter(|label| *label == "removed").count(),
                10
            );
            assert_eq!(captured.len(), 20, "{captured:?}");
            events.take();

            let (candidates, listing_source_id) = captured_batch(12);
            let mut held = MockScraperCandidateService::new();
            held.expect_mark_scraped_without_capture()
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let (ctx, _command_rx) = batch_context(
                confirmed_until(held, None),
                shop_removing_the_first(12),
                listing_source_id,
            );
            scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                outcome_labels(&events),
                vec!["skipped:mass_removal_held"; 12]
            );
        }

        #[tokio::test]
        async fn should_log_one_outcome_when_a_removal_cannot_be_prepared_for_capture() {
            let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
            let (candidates, listing_source_id) = captured_batch(20);
            let mut failing = MockScraperCandidateService::new();
            failing
                .expect_forget_capture_before_removal()
                .times(5)
                .returning(|_, _, _| Box::pin(async { Err(sqlx::Error::PoolClosed) }));
            let (ctx, _command_rx) =
                batch_context(failing, shop_removing_the_first(5), listing_source_id);

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                (outcome.failed, outcome.scraped_pages.total()),
                (5, 15),
                "a removal that cannot be captured counts as failed only"
            );
            let labels = outcome_labels(&events);
            assert_eq!(
                labels
                    .iter()
                    .filter(|label| *label == "failed:RemovalCapturePreparation")
                    .count(),
                5,
                "{labels:?}"
            );
        }

        #[tokio::test]
        async fn should_log_one_outcome_when_another_writer_changed_a_removed_url() {
            let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
            let (candidates, listing_source_id) = captured_batch(20);
            let mut stale = MockScraperCandidateService::new();
            stale
                .expect_forget_capture_before_removal()
                .times(5)
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::NoopStale) }));
            let (ctx, _command_rx) =
                batch_context(stale, shop_removing_the_first(5), listing_source_id);

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                outcome.scraped_pages,
                ScrapedPages {
                    skipped: 5,
                    unchanged: 15,
                    ..ScrapedPages::default()
                }
            );
            let labels = outcome_labels(&events);
            assert_eq!(
                labels
                    .iter()
                    .filter(|label| *label == "skipped:stale_write")
                    .count(),
                5,
                "{labels:?}"
            );
            assert_eq!(labels.len(), 20);
        }

        /// A shop accumulates pages whose removal is already captured; their rechecks are no live
        /// pages, so they neither dilute a batch whose remaining pages would all be removed nor
        /// count as pages still offered towards the scraper's own confirmation.
        #[tokio::test]
        async fn should_not_count_rechecked_removals_among_the_urls_a_batch_scraped() {
            let (mut candidates, listing_source_id) = captured_batch(30);
            for candidate in candidates.iter_mut().skip(10) {
                candidate.last_captured_raw_input_sha256 = Some(removal_sha256(&candidate.url));
            }
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_removed()
                .times(20)
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            scraper_candidates
                .expect_mark_scraped_without_capture()
                .times(10)
                .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mass_removal_confirmed_until()
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
                .expect_record_mass_removal_hold()
                .withf(|_, batch| batch.live_pages == 0)
                .times(1)
                .returning(|_, _| Box::pin(async { Ok(MassRemovalHold::Held(None)) }));
            let (ctx, mut command_rx) = batch_context(
                scraper_candidates,
                shop_removing_the_first(30),
                listing_source_id,
            );

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(queued_removals(&mut command_rx), 0);
            assert_eq!(
                (
                    outcome.succeeded,
                    outcome.skipped,
                    outcome.scraped_pages.unchanged
                ),
                (0, 30, 20),
                "the rechecked removals are unchanged pages"
            );
        }
    }

    mod schema_review_wait_backoff {
        use super::*;

        const BASE: Duration = SCHEMA_ERROR_RETRY_COOLDOWN;

        #[test]
        fn should_double_the_retry_delay_for_each_consecutive_wait() {
            assert_eq!(schema_review_wait_retry_delay(1), BASE);
            assert_eq!(schema_review_wait_retry_delay(2), BASE * 2);
            assert_eq!(schema_review_wait_retry_delay(3), BASE * 4);
        }

        #[test]
        fn should_cap_the_retry_delay_however_long_the_review_stays_pending() {
            assert_eq!(
                schema_review_wait_retry_delay(4),
                SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY
            );
            assert_eq!(
                schema_review_wait_retry_delay(40),
                SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY
            );
            assert_eq!(
                schema_review_wait_retry_delay(u32::MAX),
                SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY
            );
        }

        #[test]
        fn should_continue_the_streak_only_on_the_same_review() {
            let review_id = CrawlerReviewId::new();
            let first = SchemaReviewWait::after(None, review_id);
            let second = SchemaReviewWait::after(Some(first), review_id);
            let other_review = SchemaReviewWait::after(Some(second), CrawlerReviewId::new());

            assert_eq!(first.streak, 1);
            assert_eq!(second.streak, 2);
            assert_eq!(other_review.streak, 1);
        }

        /// Scrapes one candidate that waits on `review_id` and returns the persisted wait
        /// request.
        async fn persisted_wait(
            previous: Option<SchemaReviewWait>,
            review_id: CrawlerReviewId,
        ) -> SchemaReviewWaitRequest {
            let url = url::Url::parse("https://example.com/product/waiting").unwrap();
            let mut candidate = scraper_candidate("Test ListingSource", url);
            candidate.schema_review_wait = previous;
            let recorded = Arc::new(std::sync::Mutex::new(None));

            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_waiting_on_schema_review()
                .once()
                .returning({
                    let recorded = recorded.clone();
                    move |request| {
                        *recorded.lock().unwrap() = Some(request);
                        Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                    }
                });
            scraper_candidates.expect_mark_fetch_failure().never();
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .once()
                .returning(move |request| {
                    let url = request.url;
                    Box::pin(async move {
                        scrape_outcome(Err(ScraperError::PendingSchemaReview { url, review_id }))
                    })
                });

            let mut ctx = scrape_candidate_context(scraper_candidates, scraper_service);
            ctx.listing_source_id = candidate.listing_source_id;
            scrape_batch_candidates(vec![candidate], ctx).await;

            recorded.lock().unwrap().take().expect("wait was persisted")
        }

        fn assert_retry_after(
            request: &SchemaReviewWaitRequest,
            before: time::OffsetDateTime,
            delay: Duration,
        ) {
            let delay = time::Duration::seconds(delay.as_secs() as i64);
            let next_retry_at = request.url_failure.next_retry_at;
            assert!(
                next_retry_at >= before + delay,
                "{next_retry_at} is earlier than {delay}"
            );
            assert!(next_retry_at <= time::OffsetDateTime::now_utc() + delay);
        }

        #[tokio::test]
        async fn should_grow_the_retry_delay_when_the_page_waits_on_the_same_review_again() {
            let review_id = CrawlerReviewId::new();
            let before = time::OffsetDateTime::now_utc();

            let request = persisted_wait(
                Some(SchemaReviewWait {
                    review_id,
                    streak: 2,
                }),
                review_id,
            )
            .await;

            assert_eq!(
                request.wait,
                SchemaReviewWait {
                    review_id,
                    streak: 3
                }
            );
            assert_eq!(request.url_failure.error_kind, "PendingSchemaReview");
            assert_retry_after(&request, before, BASE * 4);
        }

        #[tokio::test]
        async fn should_restart_at_the_schema_cooldown_when_the_page_waits_on_a_new_review() {
            let review_id = CrawlerReviewId::new();
            let before = time::OffsetDateTime::now_utc();

            let request = persisted_wait(
                Some(SchemaReviewWait {
                    review_id: CrawlerReviewId::new(),
                    streak: 5,
                }),
                review_id,
            )
            .await;

            assert_eq!(
                request.wait,
                SchemaReviewWait {
                    review_id,
                    streak: 1
                }
            );
            assert_retry_after(&request, before, BASE);
        }

        #[tokio::test]
        async fn should_cap_the_retry_delay_when_the_review_stays_pending() {
            let review_id = CrawlerReviewId::new();
            let before = time::OffsetDateTime::now_utc();

            let request = persisted_wait(
                Some(SchemaReviewWait {
                    review_id,
                    streak: 12,
                }),
                review_id,
            )
            .await;

            assert_eq!(request.wait.streak, 13);
            assert_retry_after(&request, before, SCHEMA_REVIEW_WAIT_MAX_RETRY_DELAY);
        }
    }

    /// `FreshSchemaImplausible` must be handled identically to
    /// `SchemaRegenerationExhausted`: write a cooldown via `mark_fetch_failure`
    /// so the URL is held back until the backoff window expires.
    #[tokio::test]
    async fn should_mark_fetch_failure_for_implausible_fresh_schema_extraction() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![scraper_candidate(
                    "Test ListingSource",
                    url::Url::parse("https://example.com/product/1").unwrap(),
                )]
            }));
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::FreshSchemaImplausible {
                    url,
                    findings: Default::default(),
                }))
            })
        });

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_mark_fetch_failure_for_schema_classification_rejection() {
        let before = time::OffsetDateTime::now_utc();
        let url = url::Url::parse("https://example.com/product/1").unwrap();
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source({
                let url = url.clone();
                move || vec![scraper_candidate("Test ListingSource", url.clone())]
            }));
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(
                move |_,
                      received_url,
                      kind,
                      _,
                      status_code,
                      next_retry_at,
                      expected_raw_input_sha256| {
                    let cooldown =
                        time::Duration::seconds(SCHEMA_ERROR_RETRY_COOLDOWN.as_secs() as i64);
                    *received_url == url
                        && kind == "SchemaClassificationRejected"
                        && status_code.is_none()
                        && *next_retry_at >= before + cooldown
                        && *next_retry_at <= time::OffsetDateTime::now_utc() + cooldown
                        && expected_raw_input_sha256.is_none()
                },
            )
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates.expect_mark_scraper_failure().never();

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                scrape_outcome(Err(ScraperError::SchemaClassificationRejected {
                    url,
                    details: "removed classification requires HIGH confidence".to_string(),
                }))
            })
        });

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_scrape_candidates_from_multiple_sources() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![
                    scraper_candidate(
                        "ListingSource A",
                        url::Url::parse("https://source-a.com/product/1").unwrap(),
                    ),
                    scraper_candidate(
                        "ListingSource B",
                        url::Url::parse("https://source-b.com/product/2").unwrap(),
                    ),
                ]
            }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(2)
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_refill_scraper_source_slot_while_slow_source_is_running() {
        let slow_url = url::Url::parse("https://source-a.com/product/1").unwrap();
        let fast_url = url::Url::parse("https://source-b.com/product/1").unwrap();
        let refill_url = url::Url::parse("https://source-c.com/product/1").unwrap();

        let slow_url_for_candidates = slow_url.clone();
        let fast_url_for_candidates = fast_url.clone();
        let refill_url_for_candidates = refill_url.clone();
        let slow_listing_source_id = scraper_candidate("Slow", slow_url.clone()).listing_source_id;
        let fast_listing_source_id = scraper_candidate("Fast", fast_url.clone()).listing_source_id;
        let refill_listing_source_id =
            scraper_candidate("Refill", refill_url.clone()).listing_source_id;
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(move |_, _, excluded_sources| {
                let excluded_sources = excluded_sources.to_vec();
                let slow_url = slow_url_for_candidates.clone();
                let fast_url = fast_url_for_candidates.clone();
                let refill_url = refill_url_for_candidates.clone();
                let slow_listing_source_id = slow_listing_source_id;
                let fast_listing_source_id = fast_listing_source_id;
                let refill_listing_source_id = refill_listing_source_id;
                Box::pin(async move {
                    if excluded_sources.is_empty() {
                        Ok(vec![
                            scraper_candidate("Slow", slow_url),
                            scraper_candidate("Fast", fast_url),
                        ])
                    } else if excluded_sources.contains(&slow_listing_source_id)
                        && excluded_sources.contains(&fast_listing_source_id)
                        && !excluded_sources.contains(&refill_listing_source_id)
                    {
                        Ok(vec![scraper_candidate("Refill", refill_url)])
                    } else {
                        Ok(vec![])
                    }
                })
            });

        let slow_running = Arc::new(AtomicBool::new(false));
        let refill_started_while_slow_running = Arc::new(AtomicBool::new(false));
        let release_slow = Arc::new(tokio::sync::Notify::new());
        let release_slow_for_mock = Arc::clone(&release_slow);
        let slow_running_for_mock = Arc::clone(&slow_running);
        let refill_started_for_mock = Arc::clone(&refill_started_while_slow_running);

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(move |request| {
                let url = request.url;
                let release_slow = Arc::clone(&release_slow_for_mock);
                let slow_running = Arc::clone(&slow_running_for_mock);
                let refill_started = Arc::clone(&refill_started_for_mock);
                let slow_url = slow_url.clone();
                let fast_url = fast_url.clone();
                let refill_url = refill_url.clone();
                Box::pin(async move {
                    if url == slow_url {
                        slow_running.store(true, Ordering::SeqCst);
                        release_slow.notified().await;
                        slow_running.store(false, Ordering::SeqCst);
                    } else if url == fast_url {
                        while !slow_running.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                    } else if url == refill_url {
                        if slow_running.load(Ordering::SeqCst) {
                            refill_started.store(true, Ordering::SeqCst);
                        }
                        release_slow.notify_one();
                    }
                    scrape_outcome(Ok(None))
                })
            });

        let job = scraper_job(
            CrawlerCronConfig {
                scraper_concurrency: 2,
                scraper_urls_per_source: 100,
                scraper_domain_delay: Duration::ZERO,
                ..CrawlerCronConfig::default()
            },
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;

        assert!(refill_started_while_slow_running.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn should_skip_scraper_candidate_when_url_lock_is_already_held() {
        let locked_url = url::Url::parse("https://source-a.com/product/1").unwrap();
        let open_url = url::Url::parse("https://source-a.com/product/2").unwrap();

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(move || {
                let locked_url = locked_url.clone();
                let open_url = open_url.clone();
                vec![
                    scraper_candidate("ListingSource A", locked_url),
                    scraper_candidate("ListingSource A", open_url),
                ]
            }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(1)
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));

        let lock_manager = Arc::new(LocalLockManager::new());
        let prelocked = url::Url::parse("https://source-a.com/product/1").unwrap();
        let _prelock = UrlLock::try_acquire(&lock_manager, &prelocked).unwrap();
        let (spider_candidates, spider_service) = empty_spider_dependencies();

        expect_due_url_count(&mut scraper_candidates, 0);
        let job = CrawlerCronJob::new(
            CrawlerCronConfig::default(),
            Arc::clone(&lock_manager),
            Box::new(spider_candidates),
            Box::new(spider_service),
            Box::new(scraper_candidates),
            Box::new(scraper_service),
            noop_listing_source_registration(),
            no_raw_capture_service(),
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_scrape_all_urls_from_same_source() {
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_get_candidates()
            .returning(get_candidates_once_by_source(|| {
                vec![
                    scraper_candidate(
                        "ListingSource",
                        url::Url::parse("https://same-source.com/product/1").unwrap(),
                    ),
                    scraper_candidate(
                        "ListingSource",
                        url::Url::parse("https://same-source.com/product/2").unwrap(),
                    ),
                    scraper_candidate(
                        "ListingSource",
                        url::Url::parse("https://same-source.com/product/3").unwrap(),
                    ),
                ]
            }));

        let mut scraper_service = MockScraperService::new();
        scraper_service
            .expect_scrape()
            .times(3)
            .returning(|_| Box::pin(async { successful_scrape_outcome() }));

        let job = scraper_job(
            CrawlerCronConfig::default(),
            scraper_candidates,
            scraper_service,
        );

        job.run_scraper_once().await;
    }

    #[tokio::test]
    async fn should_not_close_probe_circuit_when_schema_error_precedes_primary_fetch() {
        let url = url::Url::parse("https://probe-local-error.example.com/product/1").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        candidate.is_circuit_probe = true;
        candidate.scrape_health = ScrapeHealthSnapshot {
            scrape_failure_streak: 1,
            last_scrape_error_kind: Some("HTTP_429".to_owned()),
            next_scrape_at: Some(time::OffsetDateTime::now_utc() - time::Duration::minutes(1)),
        };

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_scraper_failure()
            .once()
            .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|_| {
            Box::pin(async move {
                ScrapeOutcome {
                    result: Err(ScraperError::SchemaServiceError(
                        ProductListingSchemaServiceError::DatabaseError(sqlx::Error::RowNotFound),
                    )),
                    scrape_health: DomainFetchHealth::NotObserved,
                    fetch_failure: None,
                    telemetry: Default::default(),
                }
            })
        });

        let mut ctx = scrape_candidate_context(scraper_candidates, scraper_service);
        ctx.listing_source_id = candidate.listing_source_id;
        let outcome = scrape_batch_candidates(vec![candidate], ctx).await;

        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.skipped, 0);
    }

    #[tokio::test]
    async fn should_close_probe_circuit_after_responsive_fetch_and_later_pending_review() {
        let url = url::Url::parse("https://probe-responsive.example.com/product/1").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url.clone());
        candidate.is_circuit_probe = true;
        candidate.scrape_health = ScrapeHealthSnapshot {
            scrape_failure_streak: 1,
            last_scrape_error_kind: Some("HTTP_429".to_owned()),
            next_scrape_at: Some(time::OffsetDateTime::now_utc() - time::Duration::minutes(1)),
        };
        let expected_listing_source_id = candidate.listing_source_id;

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_waiting_on_schema_review()
            .once()
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        scraper_candidates
            .expect_close_scrape_circuit()
            .once()
            .withf(move |listing_source_id, snapshot| {
                *listing_source_id == expected_listing_source_id
                    && snapshot.scrape_failure_streak == 1
            })
            .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url.clone();
            Box::pin(async move {
                ScrapeOutcome {
                    result: Err(ScraperError::PendingSchemaReview {
                        url,
                        review_id: crate::CrawlerReviewId::new(),
                    }),
                    scrape_health: DomainFetchHealth::Responsive,
                    fetch_failure: None,
                    telemetry: Default::default(),
                }
            })
        });

        let mut ctx = scrape_candidate_context(scraper_candidates, scraper_service);
        ctx.listing_source_id = candidate.listing_source_id;
        let outcome = scrape_batch_candidates(vec![candidate], ctx).await;

        assert_eq!(outcome.awaiting_schema_review, 1);
        assert_eq!(outcome.failed, 0);
        assert_eq!(outcome.skipped, 0);
    }

    /// The probe after a `CONNECTION_DROPPED` cooldown is refused by a robots.txt the shop's host
    /// answered with a 502: the shop no longer drops connections, so the circuit closes and the
    /// refusal stays with its URL instead of the expired circuit being probed every pass.
    #[tokio::test]
    async fn should_close_the_probe_circuit_when_robots_txt_answered_the_refusal() {
        let url = url::Url::parse("https://probe-robots.example.com/product/1").unwrap();
        let mut candidate = scraper_candidate("ListingSource", url);
        candidate.is_circuit_probe = true;
        candidate.scrape_health = ScrapeHealthSnapshot {
            scrape_failure_streak: 2,
            last_scrape_error_kind: Some(DomainFailureKind::ConnectionDropped.as_str().to_owned()),
            next_scrape_at: Some(time::OffsetDateTime::now_utc() - time::Duration::minutes(1)),
        };
        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure()
            .once()
            .withf(|_, _, error_kind, _, status_code, _, _| {
                error_kind == "RobotsUnreachable" && status_code.is_none()
            })
            .returning(|_, _, _, _, _, _, _| {
                Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
            });
        scraper_candidates
            .expect_close_scrape_circuit()
            .once()
            .withf(|_, snapshot| snapshot.scrape_failure_streak == 2)
            .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(|request| {
            let url = request.url;
            Box::pin(async move {
                ScrapeOutcome {
                    result: Err(ScraperError::HttpError {
                        url,
                        kind: NetworkErrorKind::RobotsUnreachable,
                        details: "robots.txt is unreachable".to_owned(),
                    }),
                    scrape_health: DomainFetchHealth::Responsive,
                    fetch_failure: None,
                    telemetry: Default::default(),
                }
            })
        });

        let mut ctx = scrape_candidate_context(scraper_candidates, scraper_service);
        ctx.listing_source_id = candidate.listing_source_id;
        let outcome = scrape_batch_candidates(vec![candidate], ctx).await;

        assert_eq!(outcome.failed, 1);
    }

    #[tokio::test]
    async fn should_persist_schema_seed_failure_against_seed_url_and_fence() {
        let primary_url =
            url::Url::parse("https://seed-provenance.example.com/product/primary").unwrap();
        let seed_url = url::Url::parse("https://seed-provenance.example.com/product/seed").unwrap();
        let primary_fence = vec![1; 32];
        let seed_fence = vec![2; 32];
        let mut candidate = scraper_candidate("ListingSource", primary_url);
        candidate.last_captured_raw_input_sha256 = Some(primary_fence);
        let expected_listing_source_id = candidate.listing_source_id;
        let expected_seed_url = seed_url.clone();
        let expected_seed_fence = seed_fence.clone();

        let mut scraper_candidates = MockScraperCandidateService::new();
        scraper_candidates
            .expect_mark_fetch_failure_and_open_scrape_circuit()
            .once()
            .withf(move |request| {
                request.url_failure.listing_source_id == expected_listing_source_id
                    && request.url_failure.url == expected_seed_url
                    && request.url_failure.error_kind == "HTTP_429"
                    && request.url_failure.status_code == Some(429)
                    && request.url_failure.expected_last_captured_raw_input_sha256
                        == Some(expected_seed_fence.clone())
            })
            .returning(|_| Box::pin(async { Ok(applied_scrape_circuit_open_outcome()) }));

        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().once().returning(move |_| {
            let seed_url = seed_url.clone();
            let seed_fence = seed_fence.clone();
            Box::pin(async move {
                record_transport_failure(
                    &seed_url,
                    FetchFailureSource::SchemaSeed,
                    Some(seed_fence.as_slice()),
                    NetworkErrorKind::HttpStatus(429),
                    Some(429),
                    None,
                    None,
                );
                let mut outcome = scrape_outcome(Err(ScraperError::HttpError {
                    url: seed_url,
                    kind: NetworkErrorKind::HttpStatus(429),
                    details: "seed rate limited".to_owned(),
                }));
                outcome.fetch_failure = current_fetch_failure();
                outcome
            })
        });

        let ctx = scrape_candidate_context(scraper_candidates, scraper_service);
        let outcome = scrape_candidate(candidate, &ctx).await;

        assert!(outcome.errored);
        assert!(matches!(
            outcome.scrape_health,
            DomainFetchHealth::CircuitFailure {
                kind: crate::network::policy::DomainFailureKind::Http429,
                ..
            }
        ));
    }

    /// A sold page that the active-template schemas no longer extract, as on Hingstons
    /// Antiques, where the add-to-cart button that carried the identity disappears.
    mod sold_page_identity {
        use super::*;
        use crate::scraper::css_selector::product_schema::{
            ListingSourceProductSchema, ProductCssSelectorSchema,
        };
        use crate::scraper::css_selector::product_schema_service::MockProductListingSchemaService;
        use crate::scraper::css_selector::rule::{
            CssSelector, ExtractionCardinality, ExtractionKind, ExtractionRule,
        };
        use crate::scraper::scraper_service::html_fetcher::{FetchedHtml, MockHtmlFetcher};
        use crate::scraper::scraper_service::service::ScraperServiceImpl;
        use product_listing_core::listing_availability::ListingAvailability;
        use product_listing_normalization::{
            ListingAvailabilityQuickCheck, ProductListingRawValuesNormalizationOutcome,
            ProductListingRawValuesNormalizer, ProductListingRawValuesPatch,
        };

        const CAPTURED_IDENTITY: &str = "53036";

        fn rule(selector: &str, extract: ExtractionKind) -> ExtractionRule {
            ExtractionRule {
                selector: CssSelector::from(selector),
                additional_selectors: vec![],
                extract,
                cardinality: ExtractionCardinality::First,
            }
        }

        fn attribute(selector: &str, name: &str) -> ExtractionRule {
            rule(selector, ExtractionKind::Attribute { name: name.into() })
        }

        fn schema(identity: ExtractionRule, state_selector: &str) -> ProductCssSelectorSchema {
            ProductCssSelectorSchema {
                source_listing_id: Some(identity),
                title: Some(rule("h1", ExtractionKind::Text)),
                description: None,
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: Some(rule(state_selector, ExtractionKind::Text)),
                images: Some(ExtractionRule {
                    cardinality: ExtractionCardinality::All,
                    ..attribute("div.product img", "src")
                }),
                raw_attributes: Default::default(),
                sanitize: Default::default(),
            }
        }

        /// The schema the listing was captured with: its identity and its state are the
        /// add-to-cart button, which a sold page no longer renders.
        fn active_template_schema() -> ProductCssSelectorSchema {
            schema(
                attribute("button.single_add_to_cart_button", "value"),
                "button.single_add_to_cart_button",
            )
        }

        fn sold_page() -> String {
            r#"<!DOCTYPE html>
            <html><body>
              <div class="product" id="product-53036" data-product_id="53036">
                <h1>Georgian Mahogany Chair</h1>
                <p class="stock out-of-stock">Sold</p>
                <img src="/images/chair-640x640.jpg">
              </div>
            </body></html>"#
                .to_owned()
        }

        fn sold_candidate() -> ScraperCandidate {
            let mut candidate = scraper_candidate(
                "Hingstons",
                url::Url::parse("https://example.com/product/georgian-chair").unwrap(),
            );
            candidate.last_source_listing_id = Some(CAPTURED_IDENTITY.to_owned());
            candidate
        }

        /// The ListingSource's cached schemas are the active-template schema and
        /// `sold_template`, and every fetch returns the sold page.
        fn context(
            candidate: &ScraperCandidate,
            sold_template: ProductCssSelectorSchema,
            scraper_candidates: MockScraperCandidateService,
        ) -> ScrapeBatchContext {
            let url = candidate.url.clone();
            let mut fetcher = MockHtmlFetcher::new();
            fetcher.expect_fetch().returning(move |_| {
                let url = url.clone();
                Box::pin(
                    async move { Ok(FetchedHtml::new(sold_page(), url, reqwest::StatusCode::OK)) },
                )
            });
            let cached = ListingSourceProductSchema {
                listing_source_id: candidate.listing_source_id,
                product_schemas: vec![active_template_schema(), sold_template],
                created: time::OffsetDateTime::now_utc(),
                updated: time::OffsetDateTime::now_utc(),
            };
            let mut schema_service = MockProductListingSchemaService::new();
            schema_service
                .expect_find_product_schema()
                .returning(move |_| {
                    let cached = cached.clone();
                    Box::pin(async move { Ok(Some(cached)) })
                });
            let scraper_candidates = Arc::new(scraper_candidates);
            let scraper = ScraperServiceImpl::new(
                Box::new(fetcher),
                Box::new(schema_service),
                scraper_candidates.clone(),
            );
            let (command_tx, _command_rx) = tokio::sync::mpsc::channel(1);
            ScrapeBatchContext {
                scraper: Arc::new(scraper),
                scraper_candidates,
                lock_manager: Arc::new(LocalLockManager::new()),
                command_tx,
                budget_exhausted_listing_sources: Arc::new(Mutex::new(HashSet::new())),
                listing_source_id: candidate.listing_source_id,
                crawl_host: candidate.crawl_host.clone(),
                listing_source_name: candidate.listing_source_name.clone(),
                batch_time_budget: CrawlerCronConfig::default().scraper_batch_time_budget,
                stop: CronStop::default(),
                claimed_identities: Arc::default(),
            }
        }

        #[tokio::test]
        async fn should_capture_the_listing_as_sold_when_the_sold_template_derives_the_same_identity()
         {
            let candidate = sold_candidate();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_mark_fetch_failure().never();
            let ctx = context(
                &candidate,
                schema(attribute("div.product", "data-product_id"), "p.stock"),
                scraper_candidates,
            );

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert!(!outcome.errored && !outcome.skipped);
            let capture = outcome
                .capture
                .expect("the sold page must be captured under the listing's identity");
            match &capture.on_success {
                RawCaptureSuccessAction::MarkScraped(meta) => {
                    assert_eq!(meta.source_listing_id, CAPTURED_IDENTITY);
                }
                _ => panic!("a sold product page must be marked scraped after capture"),
            }
            let resolved = match ProductListingRawValuesNormalizer::new()
                .normalize(&capture.item.command.input)
            {
                ProductListingRawValuesNormalizationOutcome::Resolved(resolved) => resolved,
                other => panic!("the sold capture must normalize: {other:?}"),
            };
            assert_eq!(resolved.source_listing_id.as_ref(), CAPTURED_IDENTITY);
            assert_eq!(
                resolved.availability,
                ProductListingRawValuesPatch::Set(ListingAvailabilityQuickCheck::Resolved(
                    ListingAvailability::SoldOut
                ))
            );
        }

        /// The sold template derives another identity than the one the listing was captured under
        /// (`product-53036` instead of `53036`): the listing keeps updating under its captured
        /// identity, and the capture records what the template derived.
        #[tokio::test]
        async fn should_capture_the_sold_page_under_the_captured_identity_when_the_sold_template_derives_another()
         {
            let candidate = sold_candidate();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_mark_fetch_failure().never();
            scraper_candidates
                .expect_identity_carrier()
                .once()
                .withf(|_, identity, _| identity == "product-53036")
                .returning(|_, _, _| Box::pin(async { Ok(None) }));
            let ctx = context(
                &candidate,
                schema(attribute("div.product", "id"), "p.stock"),
                scraper_candidates,
            );

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert!(!outcome.errored && !outcome.skipped);
            let capture = outcome
                .capture
                .expect("the sold page must be captured under the listing's identity");
            match &capture.on_success {
                RawCaptureSuccessAction::MarkScraped(meta) => {
                    assert_eq!(meta.source_listing_id, CAPTURED_IDENTITY);
                    assert_eq!(
                        meta.extracted_source_listing_id.as_deref(),
                        Some("product-53036")
                    );
                }
                _ => panic!("a sold product page must be marked scraped after capture"),
            }
        }

        /// A redirect can lead to another product, so a redirected page that derives another
        /// identity stays an identity conflict, and each conflict in a row doubles the delay.
        #[tokio::test]
        async fn should_double_the_retry_delay_of_an_identity_conflict_after_a_redirect_that_repeats()
         {
            let before = time::OffsetDateTime::now_utc();
            let mut candidate = sold_candidate();
            candidate.identity_conflict_streak = 2;
            let destination =
                url::Url::parse("https://example.com/product/georgian-chair-2").unwrap();
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().once().returning(move |_| {
                let scraped = ScrapedProduct {
                    page_declarations: Default::default(),
                    acquired_at: time::OffsetDateTime::now_utc(),
                    raw_input: crawler_verified_removal_input(&destination)
                        .unwrap_or_else(|error| panic!("test raw input: {error}")),
                    hash: "hash".to_owned(),
                    schema_fingerprint: "schema".to_owned(),
                    raw_input_sha256: vec![7; 32],
                    effective_url: destination.clone(),
                    source_listing_id: "product-53037".to_owned(),
                    extracted_source_listing_id: Some("product-53037".to_owned()),
                    title: Some("Georgian Chair".to_owned()),
                };
                Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
            });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_identity_conflict()
                .once()
                .withf(move |request| {
                    let third_conflict = time::Duration::hours(2);
                    let failure = &request.url_failure;
                    failure.error_kind == SOURCE_LISTING_ID_CONFLICT_ERROR_KIND
                        && failure.next_retry_at >= before + third_conflict
                        && failure.next_retry_at <= time::OffsetDateTime::now_utc() + third_conflict
                        && request.carried_identity.is_none()
                })
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert_eq!(
                outcome.failure_kind.as_deref(),
                Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND)
            );
            assert!(outcome.capture.is_none());
        }

        /// The delay of the conflict a URL records after `earlier` conflicts in a row, captured
        /// under `captured` or never captured.
        fn conflict_delay(captured: Option<&str>, earlier: u32) -> Duration {
            let mut candidate = crate::service::cron::test_support::scraper_candidate(
                "ListingSource",
                url::Url::parse("https://example.com/product/1").unwrap(),
            );
            candidate.last_source_listing_id = captured.map(str::to_owned);
            candidate.identity_conflict_streak = earlier;
            identity_conflict_retry_delay(&candidate)
        }

        #[test]
        fn should_back_off_a_lasting_conflict_of_a_never_captured_url_to_a_month() {
            const HOUR: Duration = Duration::from_secs(60 * 60);

            assert_eq!(conflict_delay(None, 0), SCHEMA_ERROR_RETRY_COOLDOWN);
            assert_eq!(conflict_delay(None, 1), HOUR);
            assert_eq!(conflict_delay(None, 6), 32 * HOUR);
            assert_eq!(conflict_delay(None, 10), 512 * HOUR);
            assert_eq!(UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY, 30 * 24 * HOUR);
            assert_eq!(
                conflict_delay(None, 11),
                UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
            );
            assert_eq!(
                conflict_delay(None, 135),
                UNCAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
            );
        }

        /// A captured URL's listing is live: its conflict is checked again at least daily.
        #[test]
        fn should_back_off_a_lasting_conflict_of_a_captured_url_to_the_scrape_interval() {
            const HOUR: Duration = Duration::from_secs(60 * 60);

            assert_eq!(conflict_delay(Some("SKU-1"), 5), 16 * HOUR);
            assert_eq!(
                conflict_delay(Some("SKU-1"), 6),
                CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
            );
            assert_eq!(CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY, 24 * HOUR);
            assert_eq!(
                conflict_delay(Some("SKU-1"), 135),
                CAPTURED_IDENTITY_CONFLICT_MAX_RETRY_DELAY
            );
        }
    }

    mod schema_review_batch_stop {
        use super::*;

        #[tokio::test]
        async fn should_defer_the_rest_of_the_batch_without_fetching_after_a_schema_review_wait() {
            let (candidates, listing_source_id) = source_batch("review-stop.example.com", 5);
            let waiting_url = candidates[2].url.clone();
            let fetched = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_waiting_on_schema_review()
                .once()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning({
                let fetched = fetched.clone();
                move |request| {
                    let url = request.url;
                    fetched.lock().unwrap().push(url.clone());
                    let result = if url == waiting_url {
                        Err(ScraperError::PendingSchemaReview {
                            url,
                            review_id: CrawlerReviewId::new(),
                        })
                    } else {
                        Ok(None)
                    };
                    Box::pin(async move { scrape_outcome(result) })
                }
            });

            let outcome = scrape_batch_candidates(
                candidates.clone(),
                batch_context_of(
                    scraper_candidates,
                    scraper_service,
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                ),
            )
            .await;

            let expected: Vec<_> = candidates[..3].iter().map(|c| c.url.clone()).collect();
            assert_eq!(*fetched.lock().unwrap(), expected);
            assert_eq!(outcome.awaiting_schema_review, 1);
            assert_eq!(outcome.deferred_urls, 2);
            assert_eq!((outcome.failed, outcome.skipped), (0, 2));
        }
    }

    mod scraper_metrics {
        use super::*;
        use crate::metrics::test_support::capture_metrics;
        use serde_json::json;

        fn scraped_product(url: url::Url) -> ScrapedProduct {
            ScrapedProduct {
                page_declarations: Default::default(),
                acquired_at: time::OffsetDateTime::now_utc(),
                raw_input: crawler_verified_removal_input(&url)
                    .unwrap_or_else(|error| panic!("test raw input: {error}")),
                hash: "hash".to_owned(),
                schema_fingerprint: "schema".to_owned(),
                raw_input_sha256: vec![7; 32],
                effective_url: url,
                source_listing_id: "source-listing".to_owned(),
                extracted_source_listing_id: None,
                title: Some("Chair".to_owned()),
            }
        }

        fn http_500(url: url::Url) -> ScraperError {
            ScraperError::HttpError {
                url,
                kind: NetworkErrorKind::HttpStatus(500),
                details: "internal server error".to_owned(),
            }
        }

        /// A page captured from a URL that holds no capture is a new listing; one captured again
        /// with another raw input is a changed one, and a failed page is neither.
        #[tokio::test]
        async fn should_count_first_captures_as_new_and_later_captures_as_changed() {
            let (mut candidates, listing_source_id) = source_batch("outcomes.example.com", 3);
            candidates[1].last_captured_raw_input_sha256 = Some(vec![1; 32]);
            let failing_url = candidates[2].url.clone();
            let mut scraper_candidates = scraper_candidates_without_identity_carrier();
            scraper_candidates
                .expect_mark_fetch_failure()
                .returning(|_, _, _, _, _, _, _| {
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(move |request| {
                let url = request.url;
                let result = if url == failing_url {
                    Err(http_500(url))
                } else {
                    Ok(Some(ScrapedProduct {
                        page_declarations: Default::default(),
                        source_listing_id: url.path().to_owned(),
                        title: Some(url.path().to_owned()),
                        ..scraped_product(url)
                    }))
                };
                Box::pin(async move { scrape_outcome(result) })
            });
            let (command_tx, _command_rx) = mpsc::channel(3);
            let ctx = ScrapeBatchContext {
                command_tx,
                ..batch_context_of(
                    scraper_candidates,
                    scraper_service,
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                )
            };

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!(
                (outcome.scraped_pages, outcome.failed),
                (
                    ScrapedPages {
                        new: 1,
                        changed: 1,
                        ..ScrapedPages::default()
                    },
                    1
                )
            );
        }

        /// A batch only counts; it is the pass that publishes, once, so no per-source record
        /// can leave a batch.
        #[tokio::test]
        async fn should_count_failures_with_a_kind_and_publish_nothing_when_a_scraper_batch_finishes()
         {
            let (metrics, _guard) = capture_metrics();
            let (candidates, listing_source_id) = source_batch("metrics.example.com", 2);
            let failing_url = candidates[0].url.clone();
            let mut scraper_candidates = scraper_candidates_without_identity_carrier();
            scraper_candidates
                .expect_mark_fetch_failure()
                .returning(|_, _, _, _, _, _, _| {
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().returning(move |request| {
                let url = request.url;
                let result = if url == failing_url {
                    Err(http_500(url))
                } else {
                    Ok(Some(scraped_product(url)))
                };
                Box::pin(async move { scrape_outcome(result) })
            });
            let (command_tx, _command_rx) = mpsc::channel(2);
            let ctx = ScrapeBatchContext {
                command_tx,
                ..batch_context_of(
                    scraper_candidates,
                    scraper_service,
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                )
            };

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert_eq!((outcome.succeeded, outcome.failed), (1, 1));
            assert_eq!(
                outcome.failure_kinds,
                BTreeMap::from([("HTTP_500".to_owned(), 1)])
            );
            assert_eq!(outcome.url_failures(), 1);
            assert!(metrics.records().is_empty());
        }

        /// A page that waits on a pending product-schema review is no failed scrape: the batch
        /// counts it apart from the page whose fetch failed.
        #[tokio::test]
        async fn should_count_a_page_waiting_on_a_schema_review_apart_from_failed_pages() {
            let (candidates, listing_source_id) = source_batch("waiting.example.com", 2);
            // The review wait ends the batch, so the failing page comes first.
            let waiting_url = candidates[1].url.clone();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_waiting_on_schema_review()
                .once()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_mark_fetch_failure()
                .once()
                .returning(|_, _, _, _, _, _, _| {
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .times(2)
                .returning(move |request| {
                    let url = request.url;
                    let result = if url == waiting_url {
                        Err(ScraperError::PendingSchemaReview {
                            url,
                            review_id: CrawlerReviewId::new(),
                        })
                    } else {
                        Err(http_500(url))
                    };
                    Box::pin(async move { scrape_outcome(result) })
                });

            let outcome = scrape_batch_candidates(
                candidates,
                batch_context_of(
                    scraper_candidates,
                    scraper_service,
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                ),
            )
            .await;

            assert_eq!(
                (
                    outcome.failed,
                    outcome.awaiting_schema_review,
                    outcome.url_failures()
                ),
                (1, 1, 1)
            );
        }

        #[tokio::test]
        async fn should_count_no_failure_when_the_scraper_batch_is_deferred() {
            let (candidates, listing_source_id) = source_batch("deferred.example.com", 1);
            let lock_manager = Arc::new(LocalLockManager::new());
            let _held =
                WorkLock::try_acquire(&lock_manager, WorkLockScope::Scraper, listing_source_id)
                    .expect("test must hold the scraper ListingSource lock");
            let ctx = ScrapeBatchContext {
                lock_manager,
                ..batch_context_of(
                    MockScraperCandidateService::new(),
                    MockScraperService::new(),
                    listing_source_id,
                    CrawlerCronConfig::default().scraper_batch_time_budget,
                )
            };

            let outcome = scrape_batch_candidates(candidates, ctx).await;

            assert!(outcome.deferred);
            assert_eq!(outcome.url_failures(), 0);
        }

        #[tokio::test]
        async fn should_report_the_observations_the_ingestion_queue_accepted_when_a_capture_batch_flushes()
         {
            let source = ListingSourceId::new();
            let mut raw_capture = MockProductListingRawCaptureService::new();
            raw_capture.expect_capture().once().returning(|_| {
                Box::pin(async {
                    vec![
                        ProductListingRawCaptureOutcome::Persisted,
                        ProductListingRawCaptureOutcome::RetryableFailure,
                        ProductListingRawCaptureOutcome::DiscardedUnsendable,
                    ]
                })
            });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_as_scraped()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
            let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);

            let captured = flush_batch(
                &raw_capture,
                &scraper_candidates,
                vec![
                    queued(
                        item(source, "persisted"),
                        meta(source, "https://example.test/p/1", "one"),
                    ),
                    queued(
                        item(source, "failed"),
                        meta(source, "https://example.test/p/2", "two"),
                    ),
                    queued(
                        item(source, "huge"),
                        meta(source, "https://example.test/p/3", "three"),
                    ),
                ],
                0,
            )
            .await;

            assert_eq!(captured, 1);
        }

        #[tokio::test]
        async fn should_complete_the_scrape_of_an_unsendable_observation_without_counting_it_captured()
         {
            let source = ListingSourceId::new();
            let mut raw_capture = MockProductListingRawCaptureService::new();
            raw_capture.expect_capture().once().returning(|_| {
                Box::pin(async { vec![ProductListingRawCaptureOutcome::DiscardedUnsendable] })
            });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_mark_as_scraped()
                .once()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let raw_capture: Arc<dyn ProductListingRawCaptureService> = Arc::new(raw_capture);
            let scraper_candidates: Arc<dyn ScraperCandidateService> = Arc::new(scraper_candidates);

            let captured = flush_batch(
                &raw_capture,
                &scraper_candidates,
                vec![queued(
                    item(source, "huge"),
                    meta(source, "https://example.test/p/huge", "huge"),
                )],
                0,
            )
            .await;

            assert_eq!(captured, 0);
        }

        /// One record per pass, under the empty dimension set, holding the totals of every
        /// source the pass scraped: nothing in it names a source, a domain or a URL.
        #[tokio::test]
        async fn should_publish_one_dimensionless_record_with_the_totals_when_a_scraper_pass_ends()
        {
            let (metrics, _guard) = capture_metrics();
            let first_url = url::Url::parse("https://same-source.com/product/1").unwrap();
            let second_url = url::Url::parse("https://same-source.com/product/2").unwrap();
            let candidate_urls = [first_url.clone(), second_url];
            let mut scraper_candidates = scraper_candidates_without_identity_carrier();
            scraper_candidates
                .expect_get_candidates()
                .returning(get_candidates_once_by_source(move || {
                    candidate_urls
                        .iter()
                        .cloned()
                        .map(|url| scraper_candidate("ListingSource", url))
                        .collect()
                }));
            scraper_candidates
                .expect_mark_fetch_failure()
                .once()
                .returning(|_, _, _, _, _, _, _| {
                    Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) })
                });
            scraper_candidates
                .expect_mark_as_scraped()
                .once()
                .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            expect_due_url_count(&mut scraper_candidates, 7);
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .times(2)
                .returning(move |request| {
                    let url = request.url;
                    let result = if url == first_url {
                        Err(http_500(url))
                    } else {
                        Ok(Some(scraped_product(url)))
                    };
                    Box::pin(async move { scrape_outcome(result) })
                });
            let mut raw_capture = MockProductListingRawCaptureService::new();
            raw_capture
                .expect_capture()
                .once()
                .returning(|observations| {
                    Box::pin(async move {
                        vec![ProductListingRawCaptureOutcome::Persisted; observations.len()]
                    })
                });
            let (spider_candidates, spider_service) = empty_spider_dependencies();
            let job = CrawlerCronJob::new(
                CrawlerCronConfig {
                    scraper_domain_delay: Duration::ZERO,
                    ..CrawlerCronConfig::default()
                },
                Arc::new(LocalLockManager::new()),
                Box::new(spider_candidates),
                Box::new(spider_service),
                Box::new(scraper_candidates),
                Box::new(scraper_service),
                noop_listing_source_registration(),
                Box::new(raw_capture),
            );

            job.run_scraper_once().await;

            let records = metrics.records();
            assert_eq!(records.len(), 1, "one record per pass");
            let record = &records[0];
            assert_eq!(
                record["_aws"]["CloudWatchMetrics"][0]["Dimensions"],
                json!([[]])
            );
            for (metric, expected) in [
                (CrawlerMetric::ScrapesSucceeded, 1),
                (CrawlerMetric::ScrapesFailed, 1),
                (CrawlerMetric::UrlFailures, 1),
                (CrawlerMetric::ProductsCaptured, 1),
                (CrawlerMetric::ScraperDueUrls, 7),
            ] {
                assert_eq!(record[metric.name()], expected, "{}", metric.name());
            }
            assert!(record[CrawlerMetric::ScraperPassDuration.name()].is_u64());
            assert!(record.get("listing_source_id").is_none());
        }

        #[tokio::test]
        async fn should_publish_the_due_urls_and_duration_when_a_pass_finds_no_candidates() {
            let (metrics, _guard) = capture_metrics();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_get_candidates()
                .returning(|_, _, _| Box::pin(async { Ok(vec![]) }));
            expect_due_url_count(&mut scraper_candidates, 7);
            let (spider_candidates, spider_service) = empty_spider_dependencies();
            let job = CrawlerCronJob::new(
                CrawlerCronConfig::default(),
                Arc::new(LocalLockManager::new()),
                Box::new(spider_candidates),
                Box::new(spider_service),
                Box::new(scraper_candidates),
                Box::new(MockScraperService::new()),
                noop_listing_source_registration(),
                no_raw_capture_service(),
            );

            job.run_scraper_once().await;

            let records = metrics.records();
            assert_eq!(records.len(), 1, "an idle pass publishes one record too");
            assert_eq!(records[0][CrawlerMetric::ScraperDueUrls.name()], 7);
            assert_eq!(records[0][CrawlerMetric::ScrapesSucceeded.name()], 0);
            assert!(records[0][CrawlerMetric::ScraperPassDuration.name()].is_u64());
        }

        #[tokio::test]
        async fn should_leave_the_due_urls_out_when_counting_them_fails() {
            let (metrics, _guard) = capture_metrics();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_get_candidates()
                .returning(|_, _, _| Box::pin(async { Ok(vec![]) }));
            scraper_candidates
                .expect_count_due_urls()
                .returning(|| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            expect_no_declared_copies_to_rearm(&mut scraper_candidates);
            let (spider_candidates, spider_service) = empty_spider_dependencies();
            let job = CrawlerCronJob::new(
                CrawlerCronConfig::default(),
                Arc::new(LocalLockManager::new()),
                Box::new(spider_candidates),
                Box::new(spider_service),
                Box::new(scraper_candidates),
                Box::new(MockScraperService::new()),
                noop_listing_source_registration(),
                no_raw_capture_service(),
            );

            job.run_scraper_once().await;

            let records = metrics.records();
            assert_eq!(records.len(), 1);
            assert!(
                records[0]
                    .get(CrawlerMetric::ScraperDueUrls.name())
                    .is_none()
            );
        }

        /// Each pass first puts back the declared copies whose carrier stopped carrying, so it
        /// judges them; a failure to do so leaves them for a later pass and stops nothing.
        #[tokio::test]
        async fn should_put_back_declared_copies_before_selecting_a_pass_and_go_on_when_it_fails() {
            let mut sequence = mockall::Sequence::new();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_rearm_declared_copies_of_gone_carriers()
                .once()
                .in_sequence(&mut sequence)
                .returning(|| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            scraper_candidates
                .expect_count_due_urls()
                .once()
                .in_sequence(&mut sequence)
                .returning(|| Box::pin(async { Ok(0) }));
            scraper_candidates
                .expect_get_candidates()
                .once()
                .in_sequence(&mut sequence)
                .returning(|_, _, _| Box::pin(async { Ok(vec![]) }));
            let (spider_candidates, spider_service) = empty_spider_dependencies();
            let job = CrawlerCronJob::new(
                CrawlerCronConfig::default(),
                Arc::new(LocalLockManager::new()),
                Box::new(spider_candidates),
                Box::new(spider_service),
                Box::new(scraper_candidates),
                Box::new(MockScraperService::new()),
                noop_listing_source_registration(),
                no_raw_capture_service(),
            );

            job.run_scraper_once().await;
        }
    }
}
