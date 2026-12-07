//! The agents' final round on a review they stopped on: the runner starts it on the console, runs
//! a fresh author and a fresh reviewer on the final round's model with the review's event trail,
//! and when the round does not approve or reject the review, parks its ListingSource with the label
//! the obstacle calls for and a note naming both sides' last positions. The approval guard and the
//! four-eyes rule decide every approval as before, and a parked source is retried once its label
//! expires. One disagreement is arbitrated instead: a reviewer that still asks for a repair of a
//! candidate the guard passes. A fresh reviewer on the final round's model, the arbiter, judges the
//! candidate once more with both positions; when it approves, the approval passes the guard and the
//! four-eyes rule as any other, and when it upholds the repair request, the review is left to a
//! human: the source keeps being crawled, and scraped under its live schemas, and the agents leave
//! the review alone for as long as a park would hold (`docs/crawler/operations.md`, review agents
//! and review agent runner).

mod notes;

use super::{AgentProcess, Pass, Step};
use crate::review::agent_decisions::FINAL_ROUND_REPAIR_PASSES;
use crate::review::model::{
    FinalRoundStatus, HandoverCategory, HandoverCause, HandoverReason, SourceLabel,
};
use crate::review_agent_runner::decision_cap::report_shows_decision_cap;
use crate::review_agent_runner::parking::{self, FinalRoundOutcome, ParkingEvent, ParkingRecord};
use crate::review_agent_runner::queue::{
    QueuedReview, ReviewArtifact, ShopAnswer, TrailEvent, approval_failures, hand_to_human,
    review_trail, shop_answer, waits_for_human,
};
use crate::review_agent_runner::reports::{
    AgentReport, AuthorAction, AuthorReport, ReviewerReport, TrailVerdict,
};
use crate::review_agent_runner::state::{LeftForHuman, QualificationFailures};
use crate::review_mcp::ConsoleError;
pub(super) use notes::shortened;
use notes::{final_round_positions, note_with_sides, park_note, trail_text};
use serde::Deserialize;
use time::OffsetDateTime;
use tracing::{info, warn};

/// The guard's refusal of an agent's `NO_PATTERN`, which only a label resolves.
const NO_PATTERN_NEEDS_HUMAN: &str = "NO_PATTERN_NEEDS_HUMAN";
/// The most runs in a row a final round waits for a shop that does not answer before it parks the
/// source as any other round that ends undecided.
const MAX_UNREACHABLE_SHOP_WAITS: u32 = 3;
/// The console's refusal of an agent verdict that would only close one more round of the
/// crawler's non-product page loop, which only a narrowing of the URL pattern or a label ends.
const NON_PRODUCT_LOOP_UNRESOLVED: &str = "NON_PRODUCT_LOOP_UNRESOLVED";
/// The guard's refusal of a product-schema candidate whose live matrix is older than an agent
/// approval admits; the matrix still evaluated the candidate, so it says nothing against it.
const LIVE_MATRIX_EXPIRED: &str = "LIVE_MATRIX_EXPIRED";
/// The guard's refusal of a candidate that changes or drops the ListingSource's live listing-row
/// rule, which only a human changes.
const LISTING_ROWS_NEED_HUMAN: &str = "LISTING_ROWS_NEED_HUMAN";

/// Why a final round is [left to a human](Pass::leave_for_human).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeftForHumanCause {
    /// The arbiter upheld the final-round reviewer's repair request on a candidate the guard
    /// passes, or the console took no arbitration of the tie.
    Tie,
    /// The arbiter gave no verdict on the tie.
    NoArbiterVerdict,
    /// The candidate changes or drops the ListingSource's live listing-row rule.
    RuleChange,
}

impl LeftForHumanCause {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tie => "TIE",
            Self::NoArbiterVerdict => "NO_ARBITER_VERDICT",
            Self::RuleChange => "RULE_CHANGE",
        }
    }
}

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

/// What the review's trail says before the runner parks its source.
enum TrailCheck {
    /// The final round still runs; the trail, oldest first.
    Runs(Vec<TrailEvent>),
    /// A human changed or judged the review after its final round started.
    HumanTookOver,
    /// The trail cannot be read.
    Unknown,
}

/// How one exchange of a final round, its author and then its reviewer, ended.
enum Exchange {
    /// A usage limit, a pause or the runner's stop interrupted it; the round stays open.
    Interrupted,
    /// The final-round author labelled the source itself.
    AuthorParked,
    /// What the author left calls for this park before any reviewer runs.
    Park(Park),
    /// The final-round reviewer approved or rejected the review.
    Decided(FinalRoundOutcome),
    /// The final-round reviewer ran and decided nothing, with both sides' last reports and
    /// whether its trail verdict was a needs-repair verdict.
    Undecided {
        author: Option<Box<AuthorReport>>,
        reviewer: Option<Box<ReviewerReport>>,
        repair_requested: bool,
    },
}

/// Why the runner parks a source after a final round.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Park {
    label: SourceLabel,
    note: String,
}

impl Pass<'_> {
    /// Takes, of the reviews that wait for a human and `need` their final round, as many as
    /// `free` slots admit: every review whose round ended, which only needs its park and starts no
    /// process, then the reviews due for a final round as far as the day's cap admits, counting the
    /// others as held back by it.
    pub(super) fn take_final_rounds(
        &self,
        need: Vec<QueuedReview>,
        free: usize,
    ) -> Vec<QueuedReview> {
        let mut sources = std::collections::BTreeSet::new();
        let (ended, due): (Vec<_>, Vec<_>) = need
            .into_iter()
            // One review per ListingSource: a park takes the source's other reviews with it.
            .filter(|review| sources.insert(review.listing_source_id))
            .partition(|review| review.final_round == FinalRoundStatus::Ended);
        let mut taken: Vec<QueuedReview> = ended.into_iter().take(free).collect();
        let free = free - taken.len();
        self.with(|shared| {
            let admitted = due.len().min(free).min(shared.final_rounds_left);
            shared.final_rounds_left -= admitted;
            shared.summary.final_rounds_held_back += due.len().min(free) - admitted;
            taken.extend(due.into_iter().take(admitted));
        });
        taken
    }

    /// The review's event trail as a final-round process reads it after its prompt, as data: the
    /// latest events with who did what and their notes. Empty when the trail cannot be read; the
    /// agent then reads the latest events itself.
    pub(super) async fn final_round_trail(&self, review: &QueuedReview) -> String {
        match review_trail(self.console, review.review_id).await {
            Ok(events) => trail_text(&events),
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    "Cannot read the review's event trail for its final round; the agent reads the latest events itself"
                );
                String::new()
            }
        }
    }

    /// Works the final round on `review`: starts it when it is due, runs the final-round author
    /// and, when it leaves a candidate, the final-round reviewer, and parks the source when the
    /// round ends without an approval or a rejection. When the reviewer asks for a repair and the
    /// console keeps the round open for a [repair pass](FINAL_ROUND_REPAIR_PASSES), the author
    /// repairs the candidate and the reviewer judges it once more before any park. A round a usage
    /// limit, a pause or the runner's stop interrupts stays open, and the next run goes on with it.
    pub(super) async fn work_final_round(&self, review: QueuedReview) {
        if review.final_round == FinalRoundStatus::Arbitration {
            self.arbitrate(&review).await;
            return;
        }
        if review.final_round == FinalRoundStatus::Arbitrated {
            self.leave_for_human(&review, LeftForHumanCause::Tie).await;
            return;
        }
        if review.final_round == FinalRoundStatus::Due && !self.start_final_round(&review).await {
            self.cool_down(&review);
            return;
        }
        if review.final_round == FinalRoundStatus::Ended {
            self.park_ended_round(&review).await;
            return;
        }
        self.with(|shared| shared.summary.final_rounds += 1);
        let exchange = self.final_round_exchange(&review).await;
        match self.repair_passes(&review, exchange).await {
            Exchange::Interrupted => {
                self.finish_final_round(&review, FinalRoundOutcome::Open, None)
            }
            Exchange::AuthorParked => self.record_author_park(&review).await,
            Exchange::Park(park) => self.park(&review, park).await,
            Exchange::Decided(outcome) => {
                self.with(|shared| {
                    shared.summary.decided += 1;
                    shared.summary.final_rounds_approved +=
                        usize::from(outcome == FinalRoundOutcome::Approved);
                });
                self.finish_final_round(&review, outcome, None);
            }
            Exchange::Undecided {
                author,
                reviewer,
                repair_requested,
            } => {
                if repair_requested && self.ends_in_a_tie(&review).await {
                    self.settle_tie(review).await;
                    return;
                }
                let park = unresolved(
                    "The final round ended without an approval.",
                    author.as_deref(),
                    reviewer.as_deref(),
                );
                self.park(&review, park).await;
            }
        }
    }

    /// Whether the final round on `review` ended in a tie: a review that waits for a human after
    /// the final-round reviewer's needs-repair verdict while the approval guard [passes its
    /// candidate](guard_passes). The guard shows the candidate is a usable URL pattern or schema;
    /// what the reviewer still asks for is a judgement the guard cannot make, or a fix the guard
    /// would refuse, which no further repair settles, so parking the source would only switch off
    /// its crawl, and with it the captures its live schemas still make: an
    /// [arbiter](Self::arbitrate) judges it instead. A review or a guard the runner cannot read
    /// counts as no tie, and the source is parked as before.
    async fn ends_in_a_tie(&self, review: &QueuedReview) -> bool {
        matches!(
            waits_for_human(self.console, review.review_id).await,
            Ok(true)
        ) && matches!(
            approval_failures(self.console, review.review_id).await,
            Ok(Some(failed)) if guard_passes(&failed)
        )
    }

    /// Whether the final round on `review` ended undecided on a candidate that changes or drops
    /// the ListingSource's live listing-row rule, which only a human may: the items captured under
    /// the rule keep being captured while the source is crawled, so parking it would only switch
    /// that off, and [`Self::park`] leaves the review to a human instead. A guard the runner
    /// cannot read counts as no such change.
    async fn needs_a_rule_change(&self, review: &QueuedReview) -> bool {
        matches!(
            approval_failures(self.console, review.review_id).await,
            Ok(Some(failed)) if failed.iter().any(|check| check == LISTING_ROWS_NEED_HUMAN)
        )
    }

    /// Leaves `review`, whose final round ended in a [tie](Self::ends_in_a_tie) the arbiter
    /// upheld or no arbitration could take up, or [on a rule change](Self::needs_a_rule_change),
    /// to a human: its source stays unlabelled and crawled,
    /// the console keeps it among the reviews that need a human with both agents' positions in its
    /// trail, and no agent process works it until a human acts on it or the hold ends after as
    /// long as a first park would last, when the agents try it afresh on the sample the crawl grew
    /// meanwhile.
    async fn leave_for_human(&self, review: &QueuedReview, cause: LeftForHumanCause) {
        match self.trail_check(review).await {
            TrailCheck::Runs(_) => {}
            TrailCheck::HumanTookOver => {
                self.finish_final_round(review, FinalRoundOutcome::HandedBack, None);
                return;
            }
            TrailCheck::Unknown => {
                self.finish_final_round(review, FinalRoundOutcome::NotParked, None);
                self.cool_down(review);
                return;
            }
        }
        let since = OffsetDateTime::now_utc();
        let hold = LeftForHuman {
            since,
            until: since + time::Duration::days(i64::from(self.limits.park_max_age_days.get())),
        };
        self.with(|shared| {
            shared.state.left_for_human.insert(review.review_id, hold);
            shared.summary.left_for_human += 1;
            self.keep_state(&shared.state);
        });
        info!(
            event = "crawler.review_agent.final_round_left_for_human",
            review_id = %review.review_id,
            listing_source_id = %review.listing_source_id,
            listing_source_name = review.listing_source_name.as_deref(),
            until = %crate::review_agent_runner::digest::timestamp(hold.until),
            artifact_type = %review.artifact_type,
            cause = cause.as_str(),
            "The final round is left to a human; its source stays crawled"
        );
        self.finish_final_round(review, FinalRoundOutcome::LeftForHuman, None);
    }

    /// Runs one exchange of the final round on `review`: the final-round author and, when it
    /// leaves a candidate the guard does not refuse outright, the final-round reviewer.
    async fn final_round_exchange(&self, review: &QueuedReview) -> Exchange {
        let author = match self.run_process(AgentProcess::Author, review).await.step {
            Step::NotStarted | Step::UsageLimit | Step::RunnerStop => return Exchange::Interrupted,
            Step::NoDecision => None,
            Step::Reported(AgentReport::Author(report)) => Some(report),
            Step::Reported(_) => None,
        };
        if let Some(report) = &author
            && report.action == AuthorAction::SourceLabelled
        {
            return Exchange::AuthorParked;
        }
        if let Some(park) = author_park(author.as_ref(), review.artifact_type) {
            return Exchange::Park(park);
        }
        if self.waits_after_final_author(review).await {
            return Exchange::Park(unresolved(
                "The final-round author ended the round with a needs-repair verdict.",
                author.as_ref(),
                None,
            ));
        }
        if let Some(park) = self.guard_park(review, author.as_ref()).await {
            return Exchange::Park(park);
        }
        if let Some(until) = self.reviewer_pause_until(OffsetDateTime::now_utc()) {
            self.hold_back_reviewer(review, until);
            return Exchange::Interrupted;
        }
        let processed = self
            .run_process(
                AgentProcess::Reviewer {
                    author: author.as_ref(),
                },
                review,
            )
            .await;
        let reviewer = match processed.step {
            Step::NotStarted | Step::UsageLimit | Step::RunnerStop => return Exchange::Interrupted,
            Step::Reported(report) => {
                self.pause_reviewers_at_decision_cap(&report).await;
                match report {
                    AgentReport::Reviewer(report) => Some(report),
                    AgentReport::Author(_) => None,
                }
            }
            Step::NoDecision => None,
        };
        match processed.trail_verdict.and_then(decided_outcome) {
            Some(outcome) => Exchange::Decided(outcome),
            None => Exchange::Undecided {
                author: author.map(Box::new),
                reviewer: reviewer.map(Box::new),
                repair_requested: processed.trail_verdict == Some(TrailVerdict::RepairRequested),
            },
        }
    }

    /// Runs the round's repair passes after `exchange`: while its reviewer asked for a repair and
    /// the console keeps the round open, one more exchange, at most
    /// [`FINAL_ROUND_REPAIR_PASSES`]. The console bounds the passes across runs; this bounds them
    /// within one run too. Answers how the last exchange ended.
    async fn repair_passes(&self, review: &QueuedReview, mut exchange: Exchange) -> Exchange {
        for _ in 0..FINAL_ROUND_REPAIR_PASSES {
            let repair_requested = matches!(
                exchange,
                Exchange::Undecided {
                    repair_requested: true,
                    ..
                }
            );
            if !repair_requested || !self.final_round_still_open(review).await {
                break;
            }
            self.with(|shared| shared.summary.final_round_repair_passes += 1);
            info!(
                event = "crawler.review_agent.final_round_repair_pass",
                review_id = %review.review_id,
                listing_source_id = %review.listing_source_id,
                listing_source_name = review.listing_source_name.as_deref(),
                artifact_type = %review.artifact_type,
                "The final-round reviewer asked for a repair; the final-round author repairs the candidate once more"
            );
            exchange = self.final_round_exchange(review).await;
        }
        exchange
    }

    /// Whether the final round on `review` is still open on the console after a needs-repair
    /// verdict in it, so its author has a repair pass left. A review the runner cannot read counts
    /// as ended, so the round parks instead of running more processes.
    async fn final_round_still_open(&self, review: &QueuedReview) -> bool {
        matches!(
            waits_for_human(self.console, review.review_id).await,
            Ok(false)
        )
    }

    /// Settles `review`, whose final round ended in a [tie](Self::ends_in_a_tie): the arbiter
    /// judges it once the console starts its arbitration, and a human when it does not.
    async fn settle_tie(&self, review: QueuedReview) {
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

    /// Starts the arbitration of `review`'s final round, which ended in a [tie](Self::ends_in_a_tie),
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
    async fn arbitrate(&self, review: &QueuedReview) {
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

    /// Leaves `review`, whose final round ended without a decision on a candidate that
    /// [changes the live listing-row rule](Self::needs_a_rule_change), to a human, handed over
    /// first so the console lists it among the reviews that need one. A hand-over the console does
    /// not take parks nothing: the review cools down and the next run tries again.
    async fn leave_rule_change_for_human(&self, review: &QueuedReview) {
        let note = "The final round ended without a decision on a candidate that changes or drops the source's live listing-row rule, which only a human may change.";
        if self.handed_to_human(review, note).await {
            self.leave_for_human(review, LeftForHumanCause::RuleChange)
                .await;
        } else {
            self.finish_final_round(review, FinalRoundOutcome::NotParked, None);
            self.cool_down(review);
        }
    }

    /// Whether `review` waits for a human on the console, after the author agent's hand-over
    /// with `note` where it did not yet; `false`, logged, when the console cannot be read or
    /// does not take the hand-over.
    async fn handed_to_human(&self, review: &QueuedReview, note: &str) -> bool {
        match waits_for_human(self.console, review.review_id).await {
            Ok(true) => return true,
            Ok(false) => {}
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    "Cannot read whether the review waits for a human; it cools down and the next run tries again"
                );
                return false;
            }
        }
        let cause = HandoverCause {
            reason: HandoverReason::NeedsHuman,
            category: HandoverCategory::Other,
        };
        match hand_to_human(self.console, review.review_id, cause, note).await {
            Ok(()) => true,
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    cause = ?std::error::Error::source(&error),
                    "The console did not take the hand-over of the review's final round; it cools down and the next run tries again"
                );
                false
            }
        }
    }

    /// Starts the final round on the console; `false`, logged, when the console does not take it,
    /// such as at the agents' hourly decision cap.
    async fn start_final_round(&self, review: &QueuedReview) -> bool {
        match self
            .console
            .post(
                &format!("/api/reviews/{}/final-round", review.review_id),
                &serde_json::json!({}),
            )
            .await
        {
            Ok(_) => {
                parking::record(
                    &self.settings.state_dir,
                    &ParkingRecord {
                        at: OffsetDateTime::now_utc(),
                        listing_source_id: review.listing_source_id,
                        listing_source_name: review.listing_source_name.clone().unwrap_or_default(),
                        event: ParkingEvent::FinalRoundStarted {
                            review_id: review.review_id,
                        },
                    },
                );
                info!(
                    event = "crawler.review_agent.final_round_started",
                    review_id = %review.review_id,
                    listing_source_id = %review.listing_source_id,
                    listing_source_name = review.listing_source_name.as_deref(),
                    artifact_type = %review.artifact_type,
                    "The agents stopped on the review; its final round starts on the final round's model"
                );
                true
            }
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    cause = ?std::error::Error::source(&error),
                    "The console did not start the review's final round; the review cools down"
                );
                false
            }
        }
    }

    /// Whether the final-round author's own needs-repair verdict or hand-over ended the round, so
    /// the review waits for a human and only a park takes it further. A review the runner cannot
    /// read counts as not waiting.
    async fn waits_after_final_author(&self, review: &QueuedReview) -> bool {
        waits_for_human(self.console, review.review_id)
            .await
            .unwrap_or(false)
    }

    /// The park the approval guard's dry run calls for before the final-round reviewer runs;
    /// any other refusal is left to the reviewer, who names it.
    async fn guard_park(
        &self,
        review: &QueuedReview,
        author: Option<&AuthorReport>,
    ) -> Option<Park> {
        let failed = approval_failures(self.console, review.review_id)
            .await
            .ok()
            .flatten()?;
        refusal_park(&failed, author)
    }

    /// Parks the review's source with `park`'s label and note as the author agent, and records
    /// how the final round ended. A round whose candidate changes the live listing-row rule is
    /// [left to a human](Self::leave_rule_change_for_human) instead, whatever ended it, and an
    /// `AGENTS_UNRESOLVED` park waits while the shop does not answer ([`Self::waits_for_shop`]).
    async fn park(&self, review: &QueuedReview, park: Park) {
        if self.needs_a_rule_change(review).await {
            self.leave_rule_change_for_human(review).await;
            return;
        }
        if park.label == SourceLabel::AgentsUnresolved && self.waits_for_shop(review).await {
            self.finish_final_round(review, FinalRoundOutcome::Open, None);
            return;
        }
        match self.trail_check(review).await {
            TrailCheck::Runs(_) => {}
            TrailCheck::HumanTookOver => {
                self.finish_final_round(review, FinalRoundOutcome::HandedBack, None);
                return;
            }
            TrailCheck::Unknown => {
                self.finish_final_round(review, FinalRoundOutcome::NotParked, None);
                self.cool_down(review);
                return;
            }
        }
        match self.label_source(review, &park).await {
            Ok(applied) => {
                let parked_again = self.parked_again(&applied);
                self.with(|shared| shared.summary.parked += 1);
                self.finish_final_round(
                    review,
                    FinalRoundOutcome::Parked,
                    Some((applied.label.as_str().to_owned(), parked_again)),
                );
            }
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    label = park.label.as_str(),
                    error = %error,
                    cause = ?std::error::Error::source(&error),
                    "Cannot park the source after the review's final round; the round is ended so the next run only parks, after the cooldown"
                );
                if review.final_round != FinalRoundStatus::Ended {
                    self.end_final_round(review, &park).await;
                }
                self.finish_final_round(review, FinalRoundOutcome::NotParked, None);
                self.cool_down(review);
            }
        }
    }

    /// Whether the round on `review` waits for its shop instead of parking it: the shop did not
    /// answer the console's live fetch of a review page, which says nothing about the agents'
    /// work, so the review cools down and the next run goes on with the round. A shop that does not
    /// answer on [`MAX_UNREACHABLE_SHOP_WAITS`] runs in a row is parked as before, so a site that
    /// is gone does not hold its review open; one the console cannot ask about is parked at once.
    async fn waits_for_shop(&self, review: &QueuedReview) -> bool {
        let answer = shop_answer(self.console, review.review_id).await;
        let waits = self.with(|shared| {
            let waits = shared
                .state
                .unreachable_shops
                .get(&review.review_id)
                .map_or(0, |waited| waited.in_a_row);
            if answer != ShopAnswer::Unreachable || waits >= MAX_UNREACHABLE_SHOP_WAITS {
                shared.state.unreachable_shops.remove(&review.review_id);
                return None;
            }
            shared.state.unreachable_shops.insert(
                review.review_id,
                QualificationFailures {
                    in_a_row: waits + 1,
                    until: OffsetDateTime::now_utc() + self.settings.cooldown,
                },
            );
            Some(waits + 1)
        });
        let Some(waits) = waits else {
            return false;
        };
        info!(
            event = "crawler.review_agent.final_round_waits_for_shop",
            review_id = %review.review_id,
            listing_source_id = %review.listing_source_id,
            listing_source_name = review.listing_source_name.as_deref(),
            waits,
            max_waits = MAX_UNREACHABLE_SHOP_WAITS,
            "The shop did not answer when the final round would have parked its source; the review cools down and the next run goes on with the round"
        );
        self.cool_down(review);
        true
    }

    /// Parks the source of `review`, whose final round ended on an earlier run without a park,
    /// with the last positions the round's trail records; no process starts and no final round of
    /// the day's cap is spent.
    async fn park_ended_round(&self, review: &QueuedReview) {
        let events = match self.trail_check(review).await {
            TrailCheck::Runs(events) => events,
            TrailCheck::HumanTookOver => {
                self.finish_final_round(review, FinalRoundOutcome::HandedBack, None);
                return;
            }
            TrailCheck::Unknown => {
                self.finish_final_round(review, FinalRoundOutcome::NotParked, None);
                self.cool_down(review);
                return;
            }
        };
        if ended_on_reviewer_repair(&events) && self.ends_in_a_tie(review).await {
            self.settle_tie(review.clone()).await;
            return;
        }
        let park = Park {
            label: SourceLabel::AgentsUnresolved,
            note: note_with_sides(
                "The final round ended without a decision.",
                &final_round_positions(&events),
            ),
        };
        self.park(review, park).await;
    }

    /// Ends the open final round of `review` with a hand-over of the author agent carrying the
    /// park's note, so the next run only parks the source instead of running the round's processes
    /// again; a hand-over the console does not take is logged, and the cooldown bounds the reruns.
    async fn end_final_round(&self, review: &QueuedReview, park: &Park) {
        let cause = HandoverCause {
            reason: HandoverReason::NeedsHuman,
            category: HandoverCategory::Other,
        };
        if let Err(error) = hand_to_human(self.console, review.review_id, cause, &park.note).await {
            warn!(
                review_id = %review.review_id,
                error = %error,
                cause = ?std::error::Error::source(&error),
                "Cannot end the review's final round after its park failed; it is worked again after the cooldown"
            );
        }
    }

    /// Whether the review's trail still holds the final round it was given: a `FINAL_ROUND_STARTED`
    /// event no `HUMAN` event follows. A human who changed or judged the review meanwhile took it
    /// over, so the runner parks nothing; a trail it cannot read parks nothing either, and the
    /// review cools down before the next run tries again.
    async fn trail_check(&self, review: &QueuedReview) -> TrailCheck {
        match review_trail(self.console, review.review_id).await {
            Ok(events) if final_round_runs_in(&events) => TrailCheck::Runs(events),
            Ok(_) => TrailCheck::HumanTookOver,
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    "Cannot read the review's trail before parking its source; it cools down and the next run tries again"
                );
                TrailCheck::Unknown
            }
        }
    }

    /// Records the park the final-round author set itself, with the label the console stores.
    async fn record_author_park(&self, review: &QueuedReview) {
        let label = match self.source_label(review).await {
            Ok(label) => label,
            Err(error) => {
                warn!(
                    review_id = %review.review_id,
                    error = %error,
                    "Cannot read the label the final-round author set; the digest names none"
                );
                None
            }
        };
        let parked_again = label
            .as_ref()
            .is_some_and(|applied| self.parked_again(applied));
        self.with(|shared| shared.summary.parked += 1);
        self.finish_final_round(
            review,
            FinalRoundOutcome::Parked,
            label.map(|applied| (applied.label.as_str().to_owned(), parked_again)),
        );
    }

    /// Whether `applied` waits longer than a first park: the source was parked before since a
    /// human last labelled it.
    fn parked_again(&self, applied: &AppliedLabel) -> bool {
        applied.retry_at.is_some_and(|retry_at| {
            retry_at - applied.labelled_at
                > time::Duration::days(i64::from(self.limits.park_max_age_days.get()))
        })
    }

    async fn label_source(
        &self,
        review: &QueuedReview,
        park: &Park,
    ) -> Result<AppliedLabel, ConsoleError> {
        self.console
            .post(
                &format!("/api/reviews/{}/source-label", review.review_id),
                &serde_json::json!({ "label": park.label, "note": park.note }),
            )
            .await?
            .decode()
    }

    async fn source_label(
        &self,
        review: &QueuedReview,
    ) -> Result<Option<AppliedLabel>, ConsoleError> {
        #[derive(Deserialize)]
        struct Source {
            source_label: Option<AppliedLabel>,
        }
        let source: Source = self
            .console
            .get(&format!(
                "/api/listing-sources/{}",
                review.listing_source_id
            ))
            .await?
            .decode()?;
        Ok(source.source_label)
    }

    /// Logs and records how the final round on `review` ended, with the label and whether it
    /// parked the source again when it parked it.
    fn finish_final_round(
        &self,
        review: &QueuedReview,
        outcome: FinalRoundOutcome,
        parked: Option<(String, bool)>,
    ) {
        let (label, parked_again) =
            parked.map_or((None, false), |(label, again)| (Some(label), again));
        info!(
            event = "crawler.review_agent.final_round_finished",
            review_id = %review.review_id,
            listing_source_id = %review.listing_source_id,
            listing_source_name = review.listing_source_name.as_deref(),
            artifact_type = %review.artifact_type,
            outcome = ?outcome,
            label = label.as_deref(),
            parked_again,
            "Final round of a review finished"
        );
        parking::record(
            &self.settings.state_dir,
            &ParkingRecord {
                at: OffsetDateTime::now_utc(),
                listing_source_id: review.listing_source_id,
                listing_source_name: review.listing_source_name.clone().unwrap_or_default(),
                event: ParkingEvent::FinalRound {
                    review_id: review.review_id,
                    artifact_type: review.artifact_type.as_str().to_owned(),
                    outcome,
                    label,
                    parked_again,
                },
            },
        );
    }
}

/// A label as the console answers it.
#[derive(Debug, Deserialize)]
struct AppliedLabel {
    label: SourceLabel,
    #[serde(with = "time::serde::rfc3339")]
    labelled_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    retry_at: Option<OffsetDateTime>,
}

/// The park the approval guard's `failed` checks call for before the final-round reviewer runs: a
/// `NO_PATTERN` candidate, which no agent may approve, parks the source as one whose URLs no
/// pattern tells apart, and an approval that would only close one more round of the crawler's
/// non-product page loop, while the author neither narrowed the URL pattern, recorded why no
/// exclusion fits nor labelled the source, parks it unresolved, since the reviewer could neither
/// approve nor reject.
fn refusal_park(failed: &[String], author: Option<&AuthorReport>) -> Option<Park> {
    let refused = |code: &str| failed.iter().any(|check| check == code);
    if refused(NO_PATTERN_NEEDS_HUMAN) {
        return Some(Park {
            label: SourceLabel::UrlPatternApproachNotApplicable,
            note: park_note(
                "The final-round candidate is NO_PATTERN, which no agent may approve: the shop's product URLs show no pattern.",
                author,
                None,
            ),
        });
    }
    refused(NON_PRODUCT_LOOP_UNRESOLVED).then(|| {
        unresolved(
            "The crawler's non-product page loop held the review, and the final round ruled its pages no product pages again without narrowing the URL pattern, recording why no exclusion fits or labelling the source.",
            author,
            None,
        )
    })
}

/// The park the final-round author's report calls for at once: one that could not work the review
/// or handed it over. A staged candidate and `NOTHING_TO_STAGE` go to the final-round reviewer,
/// who judges whether author and reviewer still disagree.
fn author_park(author: Option<&AuthorReport>, artifact: ReviewArtifact) -> Option<Park> {
    let Some(report) = author else {
        return Some(unresolved(
            "The final-round author ended without a report.",
            None,
            None,
        ));
    };
    match report.action {
        AuthorAction::NeedsHuman => Some(Park {
            label: handover_label(report.handover_category, artifact),
            note: park_note(
                "The final-round author could not finish the review.",
                Some(report),
                None,
            ),
        }),
        AuthorAction::Skipped => Some(unresolved(
            "The final-round author skipped the review.",
            Some(report),
            None,
        )),
        AuthorAction::Staged | AuthorAction::NothingToStage | AuthorAction::SourceLabelled => None,
    }
}

/// The label a hand-over of `category` on a review of `artifact` parks its source with: the
/// approach label of the review's approach when no shop-wide pattern or no candidate can work,
/// and `AGENTS_UNRESOLVED` for everything else, which the agents retry.
fn handover_label(category: HandoverCategory, artifact: ReviewArtifact) -> SourceLabel {
    match (category, artifact) {
        (HandoverCategory::NoShopWidePattern, ReviewArtifact::UrlPattern) => {
            SourceLabel::UrlPatternApproachNotApplicable
        }
        (HandoverCategory::NoWorkableCandidate, ReviewArtifact::ProductSchema) => {
            SourceLabel::ProductSchemaApproachNotApplicable
        }
        _ => SourceLabel::AgentsUnresolved,
    }
}

fn unresolved(why: &str, author: Option<&AuthorReport>, reviewer: Option<&ReviewerReport>) -> Park {
    Park {
        label: SourceLabel::AgentsUnresolved,
        note: park_note(why, author, reviewer),
    }
}

/// Whether the final round `events` record, the events after its latest `FINAL_ROUND_STARTED`,
/// ended on the reviewer agent's needs-repair verdict rather than on a hand-over or the author's
/// own verdict.
fn ended_on_reviewer_repair(events: &[TrailEvent]) -> bool {
    let started = events
        .iter()
        .rposition(|event| event.action == "FINAL_ROUND_STARTED")
        .unwrap_or(0);
    events[started..]
        .iter()
        .rev()
        .find(|event| matches!(event.actor.as_str(), "AGENT_AUTHOR" | "AGENT_REVIEWER"))
        .is_some_and(|event| event.actor == "AGENT_REVIEWER" && event.action == "REPAIR_REQUESTED")
}

/// Whether the approval guard's `failed` checks pass the candidate: none failed, or only the age of
/// a product-schema review's live matrix, which still evaluated this candidate and its pages and
/// found nothing else; a round's two exchanges can outlast the age an agent approval admits.
fn guard_passes(failed: &[String]) -> bool {
    failed.iter().all(|check| check == LIVE_MATRIX_EXPIRED)
}

/// Whether `events`, the review's trail oldest first, holds a final round no human acted after.
fn final_round_runs_in(events: &[TrailEvent]) -> bool {
    let Some(started) = events
        .iter()
        .rposition(|event| event.action == "FINAL_ROUND_STARTED")
    else {
        return false;
    };
    !events[started..].iter().any(|event| event.actor == "HUMAN")
}

/// The outcome a decision the trail records gives the final round; `None` for no decision.
fn decided_outcome(verdict: TrailVerdict) -> Option<FinalRoundOutcome> {
    match verdict {
        TrailVerdict::Approved => Some(FinalRoundOutcome::Approved),
        TrailVerdict::Rejected => Some(FinalRoundOutcome::Rejected),
        TrailVerdict::RepairRequested | TrailVerdict::NoVerdict => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::{HandoverCategory, MAX_SOURCE_LABEL_NOTE_CHARS};

    fn author(action: AuthorAction, category: HandoverCategory, summary: &str) -> AuthorReport {
        serde_json::from_value(serde_json::json!({
            "review_id": "cr_1",
            "action": action,
            "candidate_version": 1,
            "handover_category": category,
            "summary": summary,
            "risks": [],
        }))
        .unwrap_or_else(|error| panic!("{error}"))
    }

    /// The label follows why the agents stopped, as #2990's table says: an approach label where
    /// the review's approach cannot work, `AGENTS_UNRESOLVED` for everything the agents retry
    /// without a better label.
    #[test]
    fn should_park_a_hand_over_with_the_label_its_category_calls_for() {
        for (category, artifact, label) in [
            (
                HandoverCategory::NoShopWidePattern,
                ReviewArtifact::UrlPattern,
                SourceLabel::UrlPatternApproachNotApplicable,
            ),
            (
                HandoverCategory::NoWorkableCandidate,
                ReviewArtifact::ProductSchema,
                SourceLabel::ProductSchemaApproachNotApplicable,
            ),
            (
                HandoverCategory::NoShopWidePattern,
                ReviewArtifact::ProductSchema,
                SourceLabel::AgentsUnresolved,
            ),
            (
                HandoverCategory::CandidateAlreadyHolds,
                ReviewArtifact::ProductSchema,
                SourceLabel::AgentsUnresolved,
            ),
            (
                HandoverCategory::PagesUnreadable,
                ReviewArtifact::UrlPattern,
                SourceLabel::AgentsUnresolved,
            ),
            (
                HandoverCategory::Other,
                ReviewArtifact::UrlPattern,
                SourceLabel::AgentsUnresolved,
            ),
        ] {
            let report = author(AuthorAction::NeedsHuman, category, "no pattern");
            assert_eq!(
                author_park(Some(&report), artifact).map(|park| park.label),
                Some(label),
                "{category:?} {artifact:?}"
            );
        }
    }

    /// A staged candidate and a candidate the author says already holds go to the final-round
    /// reviewer; an author that ended without a report or skipped parks the source at once.
    #[test]
    fn should_leave_a_candidate_to_the_final_reviewer_and_park_a_failed_author() {
        for action in [AuthorAction::Staged, AuthorAction::NothingToStage] {
            let report = author(action, HandoverCategory::None, "staged");
            assert_eq!(author_park(Some(&report), ReviewArtifact::UrlPattern), None);
        }
        let skipped = author(AuthorAction::Skipped, HandoverCategory::None, "skipped");
        for park in [
            author_park(None, ReviewArtifact::UrlPattern),
            author_park(Some(&skipped), ReviewArtifact::ProductSchema),
        ] {
            assert_eq!(
                park.map(|park| park.label),
                Some(SourceLabel::AgentsUnresolved)
            );
        }
    }

    /// The guard's refusals that no reviewer can answer park the source before the final-round
    /// reviewer runs: `NO_PATTERN` as one whose URLs no pattern tells apart, and a non-product
    /// page loop the author neither narrowed nor labelled as unresolved, naming the loop. A
    /// refusal the author can still fix, such as a stale matrix, is left to the reviewer.
    #[test]
    fn should_park_before_the_reviewer_on_a_refusal_no_reviewer_can_answer() {
        let report = author(
            AuthorAction::NothingToStage,
            HandoverCategory::None,
            "the gallery page shows no product",
        );
        let park = |failed: &[&str]| {
            let failed: Vec<String> = failed.iter().map(|code| (*code).to_owned()).collect();
            refusal_park(&failed, Some(&report))
        };

        assert_eq!(
            park(&[NO_PATTERN_NEEDS_HUMAN]).map(|park| park.label),
            Some(SourceLabel::UrlPatternApproachNotApplicable)
        );
        let looped = park(&["LIVE_MATRIX_MISSING", NON_PRODUCT_LOOP_UNRESOLVED])
            .expect("the unresolved loop parks the source");
        assert_eq!(looped.label, SourceLabel::AgentsUnresolved);
        assert!(
            looped.note.contains("non-product page loop"),
            "{}",
            looped.note
        );
        assert!(
            looped.note.contains("the gallery page shows no product"),
            "{}",
            looped.note
        );
        assert_eq!(park(&["LIVE_MATRIX_MISSING"]), None);
        assert_eq!(park(&[]), None);
    }

    /// The note names both sides' last positions and always fits the console's label note.
    #[test]
    fn should_name_both_positions_in_a_note_the_console_takes() {
        let report = author(
            AuthorAction::NothingToStage,
            HandoverCategory::CandidateAlreadyHolds,
            &"the h1 holds the title ".repeat(40),
        );
        let reviewer: ReviewerReport = serde_json::from_value(serde_json::json!({
            "review_id": "cr_1",
            "decision": "NEEDS_REPAIR",
            "confidence": "HIGH",
            "summary": "the h1 holds the shop name",
            "risks": [],
            "field_findings": [],
            "server_answer": {"outcome": "ACCEPTED", "kind": "", "failed_checks": [], "detail": ""},
        }))
        .unwrap_or_else(|error| panic!("{error}"));

        let park = unresolved(
            "The final round ended without an approval.",
            Some(&report),
            Some(&reviewer),
        );

        assert_eq!(park.label, SourceLabel::AgentsUnresolved);
        assert!(
            park.note.chars().count() <= MAX_SOURCE_LABEL_NOTE_CHARS,
            "{}",
            park.note
        );
        assert!(
            park.note
                .starts_with("The final round ended without an approval. Author: the h1")
        );
        assert!(
            park.note.ends_with("Reviewer: the h1 holds the shop name"),
            "{}",
            park.note
        );
    }

    /// A round the reviewer ended with a needs-repair verdict can be a tie a human settles; one an
    /// agent's hand-over or the author's own verdict ended is not.
    #[test]
    fn should_tell_a_round_the_reviewer_s_repair_request_ended() {
        let event = |actor: &str, action: &str| TrailEvent {
            actor: actor.to_owned(),
            action: action.to_owned(),
            candidate_version: 1,
            notes: None,
            created: OffsetDateTime::UNIX_EPOCH,
        };
        let started = || event("AGENT_AUTHOR", "FINAL_ROUND_STARTED");
        let reviewer_repair = || event("AGENT_REVIEWER", "REPAIR_REQUESTED");

        assert!(ended_on_reviewer_repair(&[
            started(),
            reviewer_repair(),
            event("AGENT_AUTHOR", "CANDIDATE_EDITED"),
            reviewer_repair(),
            event("SYSTEM", "PAGE_ADDED"),
        ]));
        assert!(!ended_on_reviewer_repair(&[
            reviewer_repair(),
            started(),
            event("AGENT_AUTHOR", "HANDED_TO_HUMAN"),
        ]));
        assert!(!ended_on_reviewer_repair(&[
            started(),
            reviewer_repair(),
            event("AGENT_AUTHOR", "REPAIR_REQUESTED"),
        ]));
        assert!(!ended_on_reviewer_repair(&[started()]));
    }

    /// A human who changed or judged the review after its final round started took it over: the
    /// runner parks nothing then.
    #[test]
    fn should_park_only_while_no_human_acted_after_the_final_round_started() {
        let event = |actor: &str, action: &str| TrailEvent {
            actor: actor.to_owned(),
            action: action.to_owned(),
            candidate_version: 1,
            notes: None,
            created: OffsetDateTime::UNIX_EPOCH,
        };
        let started = event("AGENT_AUTHOR", "FINAL_ROUND_STARTED");
        let repair = event("AGENT_REVIEWER", "REPAIR_REQUESTED");
        let human = event("HUMAN", "CANDIDATE_EDITED");

        assert!(final_round_runs_in(&[
            event("HUMAN", "REPAIR_REQUESTED"),
            event("AGENT_AUTHOR", "FINAL_ROUND_STARTED"),
            event("AGENT_REVIEWER", "REPAIR_REQUESTED"),
        ]));
        assert!(!final_round_runs_in(&[started, repair, human]));
        assert!(!final_round_runs_in(&[event(
            "AGENT_REVIEWER",
            "REPAIR_REQUESTED"
        )]));
    }

    /// Only the matrix's age says nothing against a candidate the final-round reviewer judged;
    /// any other refusal keeps the park.
    #[rstest::rstest]
    #[case::nothing_failed(&[], true)]
    #[case::only_the_matrix_age(&["LIVE_MATRIX_EXPIRED"], true)]
    #[case::a_check_beside_the_age(&["LIVE_MATRIX_EXPIRED", "NO_SOLD_PAGE_TESTED"], false)]
    #[case::a_refused_pattern(&["PATTERN_TAKES_PROBE_PATHS"], false)]
    #[case::an_outdated_matrix(&["LIVE_MATRIX_OUTDATED"], false)]
    fn should_pass_the_guard_only_when_no_check_but_the_matrix_age_failed(
        #[case] failed: &[&str],
        #[case] passes: bool,
    ) {
        let failed: Vec<String> = failed.iter().map(|check| (*check).to_owned()).collect();
        assert_eq!(guard_passes(&failed), passes);
    }
}
