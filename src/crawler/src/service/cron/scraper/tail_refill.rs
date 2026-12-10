//! Admitting a ListingSource again in its pass's tail
//! (`docs/crawler/scheduling-and-retries.md#scraper-pass`).
//!
//! A pass selects each ListingSource once and then waits for its slowest batch. A shop with more
//! due URLs than one batch takes would leave its slot idle until then; instead the pass admits it
//! again with its next due URLs, bounded by the time the pass waits anyway.

use super::ScheduledScrapeBatchOutcome;
use crate::scraper::candidate_service::ScraperCandidate;
use listing_source_core::ListingSourceId;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

/// The least time left before the pass's tail ends for which a ListingSource is admitted again.
pub(super) const MIN_REFILL_BUDGET: Duration = Duration::from_secs(30);

/// The ListingSources a pass may admit again and the time its tail ends.
pub(super) struct TailRefill {
    urls_per_source: usize,
    /// When the slowest batch admitted with a full time budget must end.
    tail_deadline: Instant,
    /// ListingSources whose last batch scraped a full batch's every URL, so more are likely due.
    ready: Vec<ListingSourceId>,
    /// ListingSources admitted again, whose batches end at the tail's end.
    refilled: HashSet<ListingSourceId>,
    /// Every URL a batch of the pass received, so a ListingSource admitted again never gets a URL
    /// the pass already handed out, such as one a batch skipped and left due.
    handed_out: HashSet<(ListingSourceId, String)>,
}

impl TailRefill {
    pub(super) fn new(pass_start: Instant, urls_per_source: i64) -> Self {
        Self {
            urls_per_source: usize::try_from(urls_per_source.max(1)).unwrap_or(usize::MAX),
            tail_deadline: pass_start,
            ready: Vec::new(),
            refilled: HashSet::new(),
            handed_out: HashSet::new(),
        }
    }

    /// Drops the candidates the pass already handed out, so each admission brings new URLs.
    pub(super) fn new_candidates(
        &self,
        candidates: Vec<ScraperCandidate>,
    ) -> Vec<ScraperCandidate> {
        candidates
            .into_iter()
            .filter(|candidate| {
                !self
                    .handed_out
                    .contains(&(candidate.listing_source_id, candidate.url.to_string()))
            })
            .collect()
    }

    /// The time budget of a batch of `listing_source_id` starting `now` with `candidates`: the
    /// full `batch_time_budget` at the ListingSource's first admission, which the tail then
    /// waits for, and the time left of the tail when it is admitted again.
    pub(super) fn start_batch(
        &mut self,
        listing_source_id: ListingSourceId,
        candidates: &[ScraperCandidate],
        batch_time_budget: Duration,
        now: Instant,
    ) -> Duration {
        self.handed_out.extend(
            candidates
                .iter()
                .map(|candidate| (candidate.listing_source_id, candidate.url.to_string())),
        );
        if self.refilled.contains(&listing_source_id) {
            return self.tail_deadline.saturating_duration_since(now);
        }
        self.tail_deadline = self.tail_deadline.max(now + batch_time_budget);
        batch_time_budget
    }

    /// Notes a batch that ended: a ListingSource whose batch received a full batch of URLs and
    /// scraped every one of them is ready to be admitted again.
    pub(super) fn batch_ended(&mut self, batch: &ScheduledScrapeBatchOutcome, batch_urls: usize) {
        let outcome = &batch.outcome;
        if batch_urls >= self.urls_per_source
            && !outcome.deferred
            && outcome.deferred_urls == 0
            && outcome.processed_urls() > 0
        {
            self.ready.push(batch.listing_source_id);
        }
    }

    /// The ListingSources to admit again `now`, if any is ready and at least
    /// [`MIN_REFILL_BUDGET`] of the tail is left.
    pub(super) fn take_ready(&mut self, now: Instant) -> Option<Vec<ListingSourceId>> {
        if self.ready.is_empty() || now + MIN_REFILL_BUDGET > self.tail_deadline {
            return None;
        }
        let ready = std::mem::take(&mut self.ready);
        self.refilled.extend(ready.iter().copied());
        Some(ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::cron::scraper::{DeferralReason, ScrapeBatchOutcome};
    use crate::service::cron::test_support::scraper_candidate;

    const BUDGET: Duration = Duration::from_secs(300);

    /// Candidates `urls` of the ListingSource crawled on `host`.
    fn candidates(host: &str, urls: std::ops::Range<usize>) -> Vec<ScraperCandidate> {
        urls.map(|n| {
            scraper_candidate(
                "Shop",
                url::Url::parse(&format!("https://{host}/p/{n}")).unwrap(),
            )
        })
        .collect()
    }

    fn source(host: &str) -> ListingSourceId {
        candidates(host, 0..1)[0].listing_source_id
    }

    fn ended(host: &str, outcome: ScrapeBatchOutcome) -> ScheduledScrapeBatchOutcome {
        ScheduledScrapeBatchOutcome {
            listing_source_id: source(host),
            listing_source_name: "Shop".to_owned(),
            domain: host.to_owned(),
            outcome,
            elapsed: Duration::ZERO,
        }
    }

    fn scraped(urls: usize) -> ScrapeBatchOutcome {
        ScrapeBatchOutcome {
            succeeded: urls,
            ..ScrapeBatchOutcome::default()
        }
    }

    #[test]
    fn should_admit_a_full_batchs_source_again_for_the_rest_of_the_tail() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 3);
        let shop = "shop.example";

        let first = candidates(shop, 0..3);
        assert_eq!(
            refill.start_batch(source(shop), &first, BUDGET, pass_start),
            BUDGET
        );
        refill.batch_ended(&ended(shop, scraped(3)), first.len());

        let later = pass_start + Duration::from_secs(100);
        assert_eq!(refill.take_ready(later), Some(vec![source(shop)]));
        assert_eq!(refill.take_ready(later), None, "taken once");

        let next = refill.new_candidates(candidates(shop, 1..5));
        assert_eq!(
            next.len(),
            2,
            "URLs the pass already handed out are dropped"
        );
        assert_eq!(
            refill.start_batch(source(shop), &next, BUDGET, later),
            Duration::from_secs(200),
            "a batch admitted again ends with the tail"
        );
    }

    #[test]
    fn should_not_admit_a_source_again_whose_batch_left_urls_or_was_not_full() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 3);
        let (small, stopped, deferred) = ("small.example", "stopped.example", "deferred.example");
        for shop in [small, stopped, deferred] {
            refill.start_batch(source(shop), &candidates(shop, 0..3), BUDGET, pass_start);
        }

        refill.batch_ended(&ended(small, scraped(2)), 2);
        let mut out_of_time = scraped(1);
        out_of_time.record_deferred(DeferralReason::TimeBudget, 2);
        refill.batch_ended(&ended(stopped, out_of_time), 3);
        refill.batch_ended(
            &ended(
                deferred,
                ScrapeBatchOutcome::deferred_batch(DeferralReason::ShopRequestTurn, 3),
            ),
            3,
        );

        assert_eq!(refill.take_ready(pass_start), None);
    }

    #[test]
    fn should_not_admit_a_source_again_when_too_little_of_the_tail_is_left() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 1);
        let shop = "shop.example";
        refill.start_batch(source(shop), &candidates(shop, 0..1), BUDGET, pass_start);
        refill.batch_ended(&ended(shop, scraped(1)), 1);

        assert_eq!(
            refill.take_ready(pass_start + BUDGET - MIN_REFILL_BUDGET + Duration::from_secs(1)),
            None
        );
    }
}
