//! Admitting a ListingSource again in its pass's tail
//! (`docs/crawler/scheduling-and-retries.md#scraper-pass-tail`).
//!
//! A pass selects each ListingSource once and then waits for its slowest batch. A shop with more
//! due URLs than one batch takes would leave its slot idle until then; instead the pass admits it
//! again with its next due URLs, bounded by the time the pass waits anyway.

use super::ScheduledScrapeBatchOutcome;
use super::url_outcome::SkipReason;
use crate::scraper::candidate_service::ScraperCandidate;
use listing_source_core::ListingSourceId;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

/// The least time left before the pass's tail ends for which a batch starts in the tail. A minute
/// is about 40 URLs of a shop paced a second apart, so a batch admitted again still holds enough
/// URLs for the mass-removal guard to judge.
pub(super) const MIN_TAIL_BATCH_BUDGET: Duration = Duration::from_secs(60);

/// The ListingSources a pass may admit again and the time its tail ends.
pub(super) struct TailRefill {
    urls_per_source: usize,
    /// When the slowest batch admitted before the tail must end.
    tail_deadline: Instant,
    /// Whether the pass admitted a ListingSource again: from then on every batch ends with the
    /// tail, so no batch moves the tail's end.
    tail_started: bool,
    /// ListingSources whose last batch scraped a full batch's every URL, so more are likely due,
    /// unless it held back removals or ran out of LLM budget, which another batch would repeat.
    ready: Vec<ListingSourceId>,
    /// Every URL a batch of the pass received, so a ListingSource admitted again never gets a URL
    /// the pass already handed out, such as one a batch skipped and left due.
    handed_out: HashSet<(ListingSourceId, String)>,
}

impl TailRefill {
    pub(super) fn new(pass_start: Instant, urls_per_source: i64) -> Self {
        Self {
            urls_per_source: usize::try_from(urls_per_source.max(1)).unwrap_or(usize::MAX),
            tail_deadline: pass_start,
            tail_started: false,
            ready: Vec::new(),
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

    /// The time budget of a batch of `candidates` starting `now`: the full `batch_time_budget`
    /// before the tail, which the tail then waits for, and the time left of the tail once it has
    /// started. `None` when less than [`MIN_TAIL_BATCH_BUDGET`] of the tail is left: the batch is
    /// deferred to the next pass.
    pub(super) fn start_batch(
        &mut self,
        candidates: &[ScraperCandidate],
        batch_time_budget: Duration,
        now: Instant,
    ) -> Option<Duration> {
        let budget = if self.tail_started {
            let left = self.tail_deadline.saturating_duration_since(now);
            if left < MIN_TAIL_BATCH_BUDGET {
                return None;
            }
            left
        } else {
            self.tail_deadline = self.tail_deadline.max(now + batch_time_budget);
            batch_time_budget
        };
        self.handed_out.extend(
            candidates
                .iter()
                .map(|candidate| (candidate.listing_source_id, candidate.url.to_string())),
        );
        Some(budget)
    }

    /// Notes a batch that ended: a ListingSource whose batch received a full batch of URLs and
    /// scraped every one of them is ready to be admitted again, unless the batch spent the
    /// source's LLM budget or the mass-removal guard held its removals back, which a further
    /// batch would only repeat.
    pub(super) fn batch_ended(&mut self, batch: &ScheduledScrapeBatchOutcome, batch_urls: usize) {
        let outcome = &batch.outcome;
        let repeats_a_stop = [SkipReason::LlmBudgetExhausted, SkipReason::MassRemovalHeld]
            .iter()
            .any(|reason| outcome.skip_reasons.contains_key(reason.as_str()));
        if batch_urls >= self.urls_per_source
            && !outcome.deferred
            && outcome.deferred_urls == 0
            && outcome.processed_urls() > 0
            && !repeats_a_stop
        {
            self.ready.push(batch.listing_source_id);
        }
    }

    /// At most `free_slots` of the ListingSources to admit again `now`, in the order their
    /// batches ended, if any is ready and at least [`MIN_TAIL_BATCH_BUDGET`] of the tail is left.
    /// The others stay ready for a slot that frees up later, instead of waiting for one with
    /// their candidates and being deferred once too little of the tail is left.
    pub(super) fn take_ready(
        &mut self,
        now: Instant,
        free_slots: usize,
    ) -> Option<Vec<ListingSourceId>> {
        if self.ready.is_empty()
            || free_slots == 0
            || now + MIN_TAIL_BATCH_BUDGET > self.tail_deadline
        {
            return None;
        }
        self.tail_started = true;
        let taken = free_slots.min(self.ready.len());
        Some(self.ready.drain(..taken).collect())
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
        assert_eq!(refill.start_batch(&first, BUDGET, pass_start), Some(BUDGET));
        refill.batch_ended(&ended(shop, scraped(3)), first.len());

        let later = pass_start + Duration::from_secs(100);
        assert_eq!(refill.take_ready(later, 1), Some(vec![source(shop)]));
        assert_eq!(refill.take_ready(later, 1), None, "taken once");

        let next = refill.new_candidates(candidates(shop, 1..5));
        assert_eq!(
            next.len(),
            2,
            "URLs the pass already handed out are dropped"
        );
        assert_eq!(
            refill.start_batch(&next, BUDGET, later),
            Some(Duration::from_secs(200)),
            "a batch admitted again ends with the tail"
        );
    }

    /// A ListingSource that becomes due during the tail, such as one whose circuit cooldown ends,
    /// must not extend the pass and so let the tail admit sources again for ever.
    #[test]
    fn should_end_every_batch_started_in_the_tail_with_the_tail() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 1);
        let shop = "shop.example";
        refill.start_batch(&candidates(shop, 0..1), BUDGET, pass_start);
        refill.batch_ended(&ended(shop, scraped(1)), 1);
        let tail = pass_start + Duration::from_secs(100);
        refill.take_ready(tail, 1).unwrap();

        let newly_due = candidates("newly-due.example", 0..1);
        assert_eq!(
            refill.start_batch(&newly_due, BUDGET, tail),
            Some(Duration::from_secs(200))
        );
        assert_eq!(
            refill.start_batch(
                &newly_due,
                BUDGET,
                pass_start + BUDGET - MIN_TAIL_BATCH_BUDGET + Duration::from_secs(1)
            ),
            None,
            "too little of the tail is left to start a batch"
        );
    }

    #[test]
    fn should_not_admit_a_source_again_whose_batch_left_urls_or_was_not_full() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 3);
        let (small, stopped, deferred) = ("small.example", "stopped.example", "deferred.example");
        for shop in [small, stopped, deferred] {
            refill.start_batch(&candidates(shop, 0..3), BUDGET, pass_start);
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

        assert_eq!(refill.take_ready(pass_start, 1), None);
    }

    #[test]
    fn should_not_admit_a_source_again_whose_removals_were_held_or_llm_budget_ran_out() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 3);
        for (shop, reason) in [
            ("held.example", SkipReason::MassRemovalHeld),
            ("budget.example", SkipReason::LlmBudgetExhausted),
        ] {
            refill.start_batch(&candidates(shop, 0..3), BUDGET, pass_start);
            let mut outcome = scraped(1);
            outcome.record_skipped(reason.as_str(), 2);
            refill.batch_ended(&ended(shop, outcome), 3);
        }

        assert_eq!(refill.take_ready(pass_start, 1), None);
    }

    #[test]
    fn should_not_admit_a_source_again_when_too_little_of_the_tail_is_left() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 1);
        let shop = "shop.example";
        refill.start_batch(&candidates(shop, 0..1), BUDGET, pass_start);
        refill.batch_ended(&ended(shop, scraped(1)), 1);

        assert_eq!(
            refill.take_ready(
                pass_start + BUDGET - MIN_TAIL_BATCH_BUDGET + Duration::from_secs(1),
                1
            ),
            None
        );
    }

    #[test]
    fn should_admit_only_as_many_sources_again_as_slots_are_free_and_keep_the_others_ready() {
        let pass_start = Instant::now();
        let mut refill = TailRefill::new(pass_start, 1);
        let shops = ["first.example", "second.example", "third.example"];
        for shop in shops {
            refill.start_batch(&candidates(shop, 0..1), BUDGET, pass_start);
            refill.batch_ended(&ended(shop, scraped(1)), 1);
        }
        let tail = pass_start + Duration::from_secs(100);

        assert_eq!(
            refill.take_ready(tail, 2),
            Some(vec![source(shops[0]), source(shops[1])])
        );
        assert_eq!(refill.take_ready(tail, 0), None, "no slot is free");
        assert_eq!(refill.take_ready(tail, 2), Some(vec![source(shops[2])]));
    }
}
