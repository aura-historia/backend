//! What one scraper scheduler pass did: its totals and the per-domain breakdown, logged on
//! `crawler.scraper.pass_completed` so a pass that scraped nothing for a shop says why, and each
//! batch on `crawler.scraper.batch_finished`, so every ListingSource's throughput can be read
//! even when the pass's breakdown leaves it out.

use super::{DeferralReason, ScheduledScrapeBatchOutcome, ScrapeBatchOutcome};
use crate::scraper::candidate_service::ScraperCandidate;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

pub(crate) const PASS_COMPLETED_EVENT: &str = "crawler.scraper.pass_completed";
pub(crate) const BATCH_FINISHED_EVENT: &str = "crawler.scraper.batch_finished";

/// What one ListingSource's scraper batch of the pass did, by candidate URL.
#[derive(Debug, Serialize, PartialEq, Eq)]
struct DomainSummary {
    domain: String,
    listing_source_name: String,
    succeeded: usize,
    failed: usize,
    awaiting_schema_review: usize,
    skipped: usize,
    unchanged: usize,
    deferred: usize,
    /// Skipped URLs by reason; empty when nothing was skipped.
    skip_reasons: BTreeMap<&'static str, usize>,
    /// Deferred URLs by reason; empty when nothing was deferred.
    deferred_reasons: BTreeMap<&'static str, usize>,
    /// Failed URLs by failure kind; summed into the pass's `failure_kinds` and not listed per
    /// domain, which the per-URL outcome events cover.
    #[serde(skip)]
    failure_kinds: BTreeMap<String, usize>,
}

/// The most domains one pass summary lists, so a pass over every ListingSource stays one record
/// of bounded size.
const MAX_LOGGED_DOMAINS: usize = 50;

impl DomainSummary {
    fn total(&self) -> usize {
        self.succeeded + self.failed + self.awaiting_schema_review + self.skipped + self.deferred
    }
}

/// The counts of one scraper pass, summed over the batches it observed. Every count but
/// `deferred_batches` is in candidate URLs.
#[derive(Debug, Default)]
pub(super) struct PassTotals {
    pub(super) total: usize,
    pub(super) succeeded: usize,
    pub(super) failed: usize,
    pub(super) awaiting_schema_review: usize,
    pub(super) skipped: usize,
    pub(super) unchanged: usize,
    pub(super) url_failures: u64,
    pub(super) deferred_urls: usize,
    pub(super) deferred_batches: usize,
    pub(super) summary: PassSummary,
}

impl PassTotals {
    /// Counts the batch of `candidates`, one ListingSource's, as selected and deferred as a whole
    /// for `reason` without running.
    pub(super) fn defer_batch(&mut self, candidates: &[ScraperCandidate], reason: DeferralReason) {
        let Some(first) = candidates.first() else {
            return;
        };
        self.total += candidates.len();
        self.observe_batch(&ScheduledScrapeBatchOutcome {
            listing_source_id: first.listing_source_id,
            listing_source_name: first.listing_source_name.clone(),
            domain: first.crawl_host.clone(),
            outcome: ScrapeBatchOutcome::deferred_batch(reason, candidates.len()),
            elapsed: Duration::ZERO,
        });
    }

    /// Logs a ListingSource's batch and adds its outcome to the totals and the per-domain
    /// breakdown.
    pub(super) fn observe_batch(&mut self, batch: &ScheduledScrapeBatchOutcome) {
        log_batch_finished(batch);
        let outcome = &batch.outcome;
        self.summary
            .observe_batch(&batch.domain, &batch.listing_source_name, outcome);
        self.succeeded += outcome.succeeded;
        self.failed += outcome.failed;
        self.awaiting_schema_review += outcome.awaiting_schema_review;
        self.skipped += outcome.skipped;
        self.unchanged += outcome.scraped_pages.unchanged;
        self.url_failures += outcome.url_failures();
        self.deferred_urls += outcome.deferred_urls;
        if outcome.deferred {
            self.deferred_batches += 1;
        }
    }
}

/// Logs one ListingSource's batch with what it did and how long it ran, one record per batch, so
/// the pages each source scraped and the URLs it deferred can be summed over passes
/// (`docs/crawler/operations.md#outcome-events`).
fn log_batch_finished(batch: &ScheduledScrapeBatchOutcome) {
    let outcome = &batch.outcome;
    tracing::info!(
        event = BATCH_FINISHED_EVENT,
        listing_source_id = %batch.listing_source_id,
        listing_source_name = %batch.listing_source_name,
        domain = %batch.domain,
        processed_urls = outcome.processed_urls(),
        scraped_pages = outcome.scraped_pages.total(),
        succeeded = outcome.succeeded,
        failed = outcome.failed,
        awaiting_schema_review = outcome.awaiting_schema_review,
        skipped = outcome.skipped,
        unchanged = outcome.scraped_pages.unchanged,
        deferred_urls = outcome.deferred_urls,
        deferred_reasons = %PassSummary::reasons_json(&outcome.deferred_reasons),
        elapsed_ms = u64::try_from(batch.elapsed.as_millis()).unwrap_or(u64::MAX),
        "Scraper batch finished"
    );
}

#[derive(Debug, Default)]
pub(super) struct PassSummary {
    domains: Vec<DomainSummary>,
}

impl PassSummary {
    /// Adds a ListingSource's batch, which its worker finished or the pass deferred.
    pub(super) fn observe_batch(
        &mut self,
        domain: &str,
        listing_source_name: &str,
        outcome: &ScrapeBatchOutcome,
    ) {
        self.domains.push(DomainSummary {
            domain: domain.to_owned(),
            listing_source_name: listing_source_name.to_owned(),
            succeeded: outcome.succeeded,
            failed: outcome.failed,
            awaiting_schema_review: outcome.awaiting_schema_review,
            skipped: outcome.skipped,
            unchanged: outcome.scraped_pages.unchanged,
            deferred: outcome.deferred_urls,
            skip_reasons: outcome.skip_reasons.clone(),
            deferred_reasons: outcome.deferred_reasons.clone(),
            failure_kinds: outcome.failure_kinds.clone(),
        });
    }

    /// The failed URLs of every domain, by failure kind.
    pub(super) fn failure_kinds(&self) -> BTreeMap<String, usize> {
        Self::sum_by_reason(self.domains.iter().map(|domain| &domain.failure_kinds))
    }

    /// The skipped URLs of every domain, by reason.
    pub(super) fn skip_reasons(&self) -> BTreeMap<&'static str, usize> {
        Self::sum_by_reason(self.domains.iter().map(|domain| &domain.skip_reasons))
    }

    /// The deferred URLs of every domain, by reason.
    pub(super) fn deferred_reasons(&self) -> BTreeMap<&'static str, usize> {
        Self::sum_by_reason(self.domains.iter().map(|domain| &domain.deferred_reasons))
    }

    fn sum_by_reason<'a, K: Ord + Clone + 'a>(
        per_domain: impl Iterator<Item = &'a BTreeMap<K, usize>>,
    ) -> BTreeMap<K, usize> {
        let mut total = BTreeMap::new();
        for reasons in per_domain {
            for (reason, count) in reasons {
                *total.entry(reason.clone()).or_default() += count;
            }
        }
        total
    }

    /// The domains the pass handled, as the JSON array the event carries them in: a log field cannot
    /// nest, and the domains differ in number from pass to pass. A pass over many ListingSources
    /// lists the [`MAX_LOGGED_DOMAINS`] with the most URLs, and
    /// [`PassSummary::domains_left_out`] counts the rest.
    pub(super) fn by_domain_json(&self) -> String {
        let mut busiest: Vec<&DomainSummary> = self.domains.iter().collect();
        busiest.sort_by(|a, b| {
            b.total()
                .cmp(&a.total())
                .then_with(|| a.domain.cmp(&b.domain))
        });
        busiest.truncate(MAX_LOGGED_DOMAINS);
        serde_json::to_string(&busiest).unwrap_or_else(|_| "[]".to_owned())
    }

    pub(super) fn domains_left_out(&self) -> usize {
        self.domains.len().saturating_sub(MAX_LOGGED_DOMAINS)
    }

    /// `reasons` as the JSON object the event carries it in.
    pub(super) fn reasons_json<K: Serialize>(reasons: &BTreeMap<K, usize>) -> String {
        serde_json::to_string(reasons).unwrap_or_else(|_| "{}".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(skip_reasons: &[(&'static str, usize)]) -> ScrapeBatchOutcome {
        let mut outcome = ScrapeBatchOutcome::default();
        for (reason, count) in skip_reasons {
            outcome.record_skipped(reason, *count);
        }
        outcome
    }

    #[test]
    fn should_sum_the_skip_reasons_of_every_domain_when_the_pass_ends() {
        let mut summary = PassSummary::default();
        summary.observe_batch("a.example", "A", &batch(&[("stale_write", 1)]));
        summary.observe_batch(
            "b.example",
            "B",
            &batch(&[("stale_write", 2), ("scrape_circuit_open", 4)]),
        );

        let reasons = summary.skip_reasons();

        assert_eq!(reasons.get("stale_write"), Some(&3));
        assert_eq!(reasons.get("scrape_circuit_open"), Some(&4));
    }

    #[test]
    fn should_sum_the_failure_kinds_of_every_domain_without_listing_them_per_domain() {
        let failing = |kinds: &[(&str, usize)]| {
            let mut outcome = ScrapeBatchOutcome::default();
            for (kind, count) in kinds {
                outcome.failure_kinds.insert((*kind).to_owned(), *count);
            }
            outcome
        };
        let mut summary = PassSummary::default();
        summary.observe_batch("a.example", "A", &failing(&[("HTTP_503", 1)]));
        summary.observe_batch(
            "b.example",
            "B",
            &failing(&[("HTTP_503", 2), ("Timeout", 4)]),
        );

        assert_eq!(
            PassSummary::reasons_json(&summary.failure_kinds()),
            r#"{"HTTP_503":3,"Timeout":4}"#
        );
        assert!(!summary.by_domain_json().contains("HTTP_503"));
    }

    #[test]
    fn should_sum_the_deferral_reasons_and_count_unchanged_urls_when_the_pass_ends() {
        let mut first = ScrapeBatchOutcome::default();
        first.record_deferred(DeferralReason::TimeBudget, 5);
        first.scraped_pages.unchanged = 2;
        let mut second = ScrapeBatchOutcome::default();
        second.record_deferred(DeferralReason::TimeBudget, 1);
        second.record_deferred(DeferralReason::UrlLock, 1);
        let mut summary = PassSummary::default();
        summary.observe_batch("a.example", "A", &first);
        summary.observe_batch("b.example", "B", &second);

        let reasons = summary.deferred_reasons();

        assert_eq!(reasons.get("time_budget"), Some(&6));
        assert_eq!(reasons.get("url_lock"), Some(&1));
        let json: serde_json::Value = serde_json::from_str(&summary.by_domain_json())
            .unwrap_or_else(|error| panic!("the breakdown is JSON: {error}"));
        assert_eq!(json[0]["unchanged"], 2);
        assert_eq!(json[0]["deferred"], 5);
    }

    #[test]
    fn should_count_every_candidate_of_a_batch_deferred_as_a_whole_when_the_pass_defers_it() {
        let candidates: Vec<_> = (1..=3)
            .map(|index| {
                crate::service::cron::test_support::scraper_candidate(
                    "Shop",
                    url::Url::parse(&format!("https://shop.example/p/{index}")).unwrap(),
                )
            })
            .collect();
        let mut totals = PassTotals::default();

        totals.defer_batch(&candidates, DeferralReason::SharedGroupFull);

        assert_eq!(
            (totals.total, totals.deferred_urls, totals.deferred_batches),
            (3, 3, 1)
        );
        assert_eq!(
            totals.summary.deferred_reasons().get("shared_group_full"),
            Some(&3)
        );
        let json: serde_json::Value = serde_json::from_str(&totals.summary.by_domain_json())
            .unwrap_or_else(|error| panic!("the breakdown is JSON: {error}"));
        assert_eq!(json[0]["domain"], "shop.example");
        assert_eq!(json[0]["deferred"], 3);
    }

    #[test]
    fn should_list_the_busiest_domains_only_when_a_pass_ran_over_many() {
        let mut summary = PassSummary::default();
        for index in 0..60 {
            let outcome = ScrapeBatchOutcome {
                succeeded: index,
                ..Default::default()
            };
            summary.observe_batch(&format!("shop-{index:02}.example"), "Shop", &outcome);
        }

        let json: Vec<serde_json::Value> = serde_json::from_str(&summary.by_domain_json())
            .unwrap_or_else(|error| panic!("the breakdown is JSON: {error}"));

        assert_eq!(json.len(), MAX_LOGGED_DOMAINS);
        assert_eq!(json[0]["domain"], "shop-59.example");
        assert_eq!(summary.domains_left_out(), 10);
    }

    #[test]
    fn should_list_every_domain_with_its_counts_when_the_pass_ends() {
        let mut summary = PassSummary::default();
        summary.observe_batch("a.example", "A", &batch(&[("stale_write", 1)]));

        let json: serde_json::Value = serde_json::from_str(&summary.by_domain_json())
            .unwrap_or_else(|error| panic!("the breakdown is JSON: {error}"));

        assert_eq!(json[0]["domain"], "a.example");
        assert_eq!(json[0]["skipped"], 1);
        assert_eq!(json[0]["skip_reasons"]["stale_write"], 1);
    }
}
