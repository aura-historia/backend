//! The review agents' final round: once a pending review would wait for a human, because their
//! needs-repair rounds reached the cap or a review was handed over, the author agent starts one
//! more round with the strongest model before the review's ListingSource is parked. Starting it
//! appends a `FINAL_ROUND_STARTED` event, from which the review is the agents' again until a
//! hand-over, or a needs-repair verdict beyond the round's repair passes
//! ([`FINAL_ROUND_REPAIR_PASSES`](crate::review::agent_decisions::FINAL_ROUND_REPAIR_PASSES)),
//! ends the round ([`FinalRound`]): after the first needs-repair verdict in it the author repairs
//! the candidate once more and the reviewer judges it again. Approvals in it pass the
//! unchanged approval guard and four-eyes rule. A review gets it at most once within the round
//! window since a human last acted on it, and starting it counts towards the agents' hourly
//! decision cap. A round that ended on the reviewer's needs-repair verdict may be followed by one
//! arbitration, in which the reviewer agent judges the candidate once more
//! ([`start_arbitration`](CrawlerReviewRepository::start_arbitration)). The contract is in
//! `docs/crawler/operations.md` (review agents).

use super::repair_rounds::rounds_under_lock;
use super::review_events::{ReviewMutation, commit_with_event};
use super::verdicts::check_agent_decision_rate;
use super::{CrawlerReviewRepository, ReviewRepositoryError};
use crate::CrawlerReviewId;
use crate::review::agent_decisions::FinalRound;
use crate::review::model::{FinalRoundCause, ReviewActor, STATUS_PENDING_REVIEW};

impl CrawlerReviewRepository {
    /// Starts the agents' final round on the review `review_id` as `actor`, which must be the author
    /// agent: the review must be pending and [due](crate::review::agent_decisions::AgentDecisionPolicy::final_round_due)
    /// for it, and the agents' hourly decision cap must have room.
    pub async fn start_final_round(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> Result<FinalRoundCause, ReviewRepositoryError> {
        match actor {
            ReviewActor::AgentAuthor => {}
            ReviewActor::AgentReviewer => {
                return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
            }
            ReviewActor::Human | ReviewActor::System => {
                return Err(ReviewRepositoryError::FinalRoundNeedsAuthorAgent);
            }
        }
        let mut transaction = self.pool.begin().await?;
        let (status, reason) = sqlx::query_as::<_, (String, String)>(
            "SELECT status, reason FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        if status != STATUS_PENDING_REVIEW {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }
        let rounds = rounds_under_lock(&mut transaction, review_id, &self.agent_decisions).await?;
        if !self
            .agent_decisions
            .final_round_due(&status, &reason, rounds)
        {
            return Err(ReviewRepositoryError::FinalRoundNotDue(review_id));
        }
        check_agent_decision_rate(
            &mut transaction,
            self.agent_decisions.limits().max_decisions_per_hour,
        )
        .await?;
        let after = if rounds.handed_to_human {
            FinalRoundCause::HandedOver
        } else {
            FinalRoundCause::RepairCap
        };
        sqlx::query("UPDATE crawler_reviews SET updated = NOW() WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::FinalRoundStarted { after },
        )
        .await?;
        Ok(after)
    }

    /// Starts an arbitration of the agents' final round on the review `review_id` as `actor`,
    /// which must be the author agent: the review must be pending, its final round must have ended
    /// on an agent's needs-repair verdict rather than a hand-over, and the agents' hourly decision
    /// cap must have room. The review is then the agents' again for one verdict, as
    /// [`FinalRound::Arbitration`] says; a later needs-repair verdict or hand-over leaves it to a
    /// human. The review runner starts one only where the approval guard passes the candidate,
    /// and an approval in it passes the guard and the four-eyes rule as any other.
    pub async fn start_arbitration(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> Result<(), ReviewRepositoryError> {
        match actor {
            ReviewActor::AgentAuthor => {}
            ReviewActor::AgentReviewer => {
                return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
            }
            ReviewActor::Human | ReviewActor::System => {
                return Err(ReviewRepositoryError::FinalRoundNeedsAuthorAgent);
            }
        }
        let mut transaction = self.pool.begin().await?;
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        if status != STATUS_PENDING_REVIEW {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }
        let rounds = rounds_under_lock(&mut transaction, review_id, &self.agent_decisions).await?;
        if rounds.final_round != FinalRound::Ended
            || !ended_on_reviewer_repair(&mut transaction, review_id).await?
        {
            return Err(ReviewRepositoryError::ArbitrationNotDue(review_id));
        }
        check_agent_decision_rate(
            &mut transaction,
            self.agent_decisions.limits().max_decisions_per_hour,
        )
        .await?;
        sqlx::query("UPDATE crawler_reviews SET updated = NOW() WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::FinalRoundStarted {
                after: FinalRoundCause::Arbitration,
            },
        )
        .await?;
        Ok(())
    }
}

/// Whether the final round of the review `review_id` ended on the reviewer agent's needs-repair
/// verdict: the latest agent event after its latest `FINAL_ROUND_STARTED` event that can end the
/// round, a hand-over or a needs-repair verdict, is the reviewer agent's needs-repair verdict.
async fn ended_on_reviewer_repair(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT e.actor = $3 AND e.action = 'REPAIR_REQUESTED' \
          FROM crawler_review_events e \
          WHERE e.review_id = $1 AND e.actor = ANY($2) \
            AND e.action IN ('HANDED_TO_HUMAN', 'REPAIR_REQUESTED') \
            AND e.created > (SELECT MAX(s.created) FROM crawler_review_events s \
                             WHERE s.review_id = $1 AND s.action = 'FINAL_ROUND_STARTED') \
          ORDER BY e.created DESC, e.event_id DESC LIMIT 1), FALSE)",
    )
    .bind(review_id.as_uuid())
    .bind(ReviewActor::AGENTS.map(ReviewActor::as_str))
    .bind(ReviewActor::AgentReviewer.as_str())
    .fetch_one(&mut **transaction)
    .await
}
