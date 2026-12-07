//! The arbitration of a final round that ended in a tie: a final-round reviewer that still asks
//! for a repair of a candidate the approval guard passes. A fresh reviewer on the final round's
//! model, the arbiter, judges the candidate once more; its approval or rejection decides the
//! review, and anything else leaves it to a human (`docs/crawler/operations.md`, review agent
//! runner).

use super::{LeftForHumanCause, decided_outcome, guard_passes};
use crate::review::model::FinalRoundStatus;
use crate::review_agent_runner::decision_cap::report_shows_decision_cap;
use crate::review_agent_runner::parking::FinalRoundOutcome;
use crate::review_agent_runner::pass::{AgentProcess, Pass, Step};
use crate::review_agent_runner::queue::{QueuedReview, approval_failures, waits_for_human};
use crate::review_agent_runner::reports::{AgentReport, TrailVerdict};
use crate::review_mcp::ConsoleError;
use time::OffsetDateTime;
use tracing::{info, warn};

/// What the console answered the start of an arbitration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArbitrationStart {
    Started,
    /// The agents' hourly decision cap, a console the runner cannot ask or one that fails: the
    /// review cools down and the next run tries again.
    Later,
    /// A refusal of the request itself, such as after an earlier arbitration: the review is left
    /// to a human.
    Refused,
}

impl Pass<'_> {
    /// Whether the final round on `review` ended in a tie: a review that waits for a human after
    /// the final-round reviewer's needs-repair verdict while the approval guard [passes its
    /// candidate](guard_passes). The guard shows the candidate is a usable URL pattern or schema;
    /// what the reviewer still asks for is a judgement the guard cannot make, or a fix the guard
    /// would refuse, which no further repair settles, so parking the source would only switch off
    /// its crawl, and with it the captures its live schemas still make: an
    /// [arbiter](Self::arbitrate) judges it instead. A review or a guard the runner cannot read
    /// counts as no tie, and the source is parked as before.
    pub(super) async fn ends_in_a_tie(&self, review: &QueuedReview) -> bool {
        matches!(
            waits_for_human(self.console, review.review_id).await,
            Ok(true)
        ) && matches!(
            approval_failures(self.console, review.review_id).await,
            Ok(Some(failed)) if guard_passes(&failed)
        )
    }

    /// Settles `review`, whose final round ended in a [tie](Self::ends_in_a_tie): the arbiter
    /// judges it once the console starts its arbitration, and a human when it does not.
    pub(super) async fn settle_tie(&self, review: QueuedReview) {
        match self.start_arbitration(&review).await {
            ArbitrationStart::Started => {
                self.arbitrate(&QueuedReview {
                    final_round: FinalRoundStatus::Arbitration,
                    ..review
                })
                .await;
            }
            ArbitrationStart::Later => {
                self.finish_final_round(&review, FinalRoundOutcome::NotParked, None);
                self.cool_down(&review);
            }
            ArbitrationStart::Refused => {
                self.leave_for_human(&review, LeftForHumanCause::Tie).await;
            }
        }
    }

    /// Starts the arbitration of `review`'s final round, which ended in a
    /// [tie](Self::ends_in_a_tie),
    /// on the console: it waits for [later](ArbitrationStart::Later) at the agents' hourly decision
    /// cap or when the console cannot be asked, and is [refused](ArbitrationStart::Refused) when
    /// the console does not take it otherwise, such as after an earlier arbitration.
    async fn start_arbitration(&self, review: &QueuedReview) -> ArbitrationStart {
        match self
            .console
            .post(
                &format!("/api/reviews/{}/arbitration", review.review_id),
                &serde_json::json!({}),
            )
            .await
        {
            Ok(_) => {
                info!(
                    event = "crawler.review_agent.arbitration_started",
                    review_id = %review.review_id,
                    listing_source_id = %review.listing_source_id,
                    listing_source_name = review.listing_source_name.as_deref(),
                    artifact_type = %review.artifact_type,
                    "The final round ended in a tie; an arbiter judges the candidate"
                );
                ArbitrationStart::Started
            }
            Err(error) => {
                let start = match &error {
                    ConsoleError::Refused(refusal)
                        if refusal.status != 429 && refusal.status < 500 =>
                    {
                        ArbitrationStart::Refused
                    }
                    _ => ArbitrationStart::Later,
                };
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    cause = ?std::error::Error::source(&error),
                    start = ?start,
                    "The console did not start the arbitration of the review's final round"
                );
                start
            }
        }
    }

    /// Runs the arbiter on `review`, whose arbitration started: a fresh reviewer on the final
    /// round's model with the review's trail, whose approval or rejection decides the review. Any
    /// other verdict leaves it to a human; a usage limit, a pause, the runner's stop or a verdict
    /// the agents' decision cap refused leaves the arbitration open for a later run.
    pub(super) async fn arbitrate(&self, review: &QueuedReview) {
        if let Some(until) = self.reviewer_pause_until(OffsetDateTime::now_utc()) {
            self.hold_back_reviewer(review, until);
            self.finish_final_round(review, FinalRoundOutcome::Open, None);
            return;
        }
        self.with(|shared| shared.summary.arbitrations += 1);
        let processed = self
            .run_process(AgentProcess::Reviewer { author: None }, review)
            .await;
        let capped = match processed.step {
            Step::NotStarted | Step::UsageLimit | Step::RunnerStop => {
                self.finish_final_round(review, FinalRoundOutcome::Open, None);
                return;
            }
            Step::Reported(report) => {
                self.pause_reviewers_at_decision_cap(&report).await;
                matches!(&report, AgentReport::Reviewer(report) if report_shows_decision_cap(report))
            }
            Step::NoDecision => false,
        };
        match processed.trail_verdict.and_then(decided_outcome) {
            Some(outcome) => {
                self.with(|shared| {
                    shared.summary.decided += 1;
                    shared.summary.arbitrations_approved +=
                        usize::from(outcome == FinalRoundOutcome::Approved);
                });
                info!(
                    event = "crawler.review_agent.arbitration_decided",
                    review_id = %review.review_id,
                    listing_source_id = %review.listing_source_id,
                    outcome = ?outcome,
                    "The arbiter decided the review"
                );
                self.finish_final_round(review, outcome, None);
            }
            None if processed.trail_verdict == Some(TrailVerdict::RepairRequested) => {
                self.leave_for_human(review, LeftForHumanCause::Tie).await;
            }
            // The cap refused the arbiter's verdict only for now: the arbitration stays open.
            None if capped => {
                self.finish_final_round(review, FinalRoundOutcome::Open, None);
                self.cool_down(review);
            }
            None => self.end_arbitration_without_a_verdict(review).await,
        }
    }

    /// Ends the arbitration of `review`, whose arbiter gave no verdict, with a hand-over of the
    /// author agent, so the review waits for a human in the console's queue instead of in an
    /// arbitration no agent finishes, and leaves it to a human. A hand-over the console does not
    /// take lets the review cool down, and the arbiter judges it again after.
    async fn end_arbitration_without_a_verdict(&self, review: &QueuedReview) {
        let note = "The final round ended in a tie: the final-round reviewer still asked for a repair of a candidate the approval guard passes, and the arbiter gave no verdict on it.";
        if self.handed_to_human(review, note).await {
            self.leave_for_human(review, LeftForHumanCause::NoArbiterVerdict)
                .await;
        } else {
            self.finish_final_round(review, FinalRoundOutcome::Open, None);
            self.cool_down(review);
        }
    }
}
