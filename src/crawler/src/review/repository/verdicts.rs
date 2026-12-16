//! The verdicts a pending review takes: approval, which makes its candidate the live
//! configuration, rejection and the needs-repair verdict. Each locks the review first, so
//! verdicts, edits and page joins on it apply one after the other. The review agents' approvals
//! and rejections pass the actor's role, the limits of the [`AgentDecisionPolicy`] and, for
//! approvals, the four-eyes rule and the [approval guard](crate::review::approval_guard) here, and
//! no agent verdict is taken on a review that waits for a human, so no caller decides for an agent
//! without them.

use super::classifier_rejection::{admit_classification_actor, admit_classifier_rejection};
use super::non_product_loop::UnresolvedNonProductLoop;
use super::not_product_pages::retire_marked_pages;
use super::rearm::rearm_pages_for_new_configuration;
use super::rejected_pages::RejectedPages;
use super::repair_rounds::refuse_agent_while_human_required;
use super::review_events::{
    LiveUrlPattern, ProductSchemaApprovalRecord, ReviewMutation, UrlPatternApprovalRecord,
    commit_with_event, has_no_sold_page_record,
};
use super::sample_labels::url_pattern_review_crawl_host;
use super::sample_redirects::{fetch_failed_probes, fetch_sample_redirects};
use super::schema_payload::ProductSchemaReviewCandidate;
use super::url_pattern_sample::fetch_sample_urls;
use super::{
    CrawlerReviewRepository, ReviewRepositoryError, fetch_review_pages,
    listing_source_id_from_uuid, live_product_schemas, lock_live_product_schemas,
    persist_product_schemas,
};
use crate::CrawlerReviewId;
use crate::review::agent_decisions::AgentDecisionPolicy;
use crate::review::approval_guard::{
    CurrentReview, FailedApprovalCheck, captured_listing_page_check, captured_product_url_check,
    product_schema_approval_checks, redirect_probe_urls, url_pattern_approval_checks,
};
use crate::review::model::*;
use crate::review::page_coverage::{IncompleteCoverage, ReviewPageCoverage};
use crate::review::schema_evaluation::stored_schema_matrix;
use crate::scraper::css_selector::product_schema::{
    ListingSourceProductSchema, ProductCssSelectorSchema,
};
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::scraper::css_selector::removed_page_schema_repository::{
    lock_stored_removed_page_schemas, store_removed_page_schemas, stored_removed_page_schemas,
};
use crate::spider::candidate_service::AWAITING_URL_PATTERN_REVIEW_CRAWL_OUTCOME;
use crate::spider::classification::listing_rows::listing_rows_from_persisted;
use crate::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use crate::spider::classification::url_classifier::UrlClassifier;
use crate::spider::classification::url_metadata::UrlClass;
use crate::spider::classification::url_metadata_repository::UrlMetadataRepositoryImpl;
use listing_source_core::ListingSourceId;
use serde::Deserialize;
use sqlx::Row;
use std::num::NonZeroU32;
use std::time::Duration;
use time::OffsetDateTime;
use tracing::debug;

/// The approval-guard checks of the URL-pattern review `review_id`'s `candidate`, read from its
/// stored sample, the sample redirects the console recorded and the ListingSource's captured
/// product URLs, which `url_classifier` classifies as approval would.
pub(super) async fn guarded_url_pattern_checks(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    listing_source_id: &ListingSourceId,
    candidate: &UrlPatternReviewCandidate,
    url_classifier: UrlClassifier,
) -> Result<Vec<FailedApprovalCheck>, ReviewRepositoryError> {
    let crawl_host = url_pattern_review_crawl_host(transaction, review_id).await?;
    let sample = fetch_sample_urls(&mut **transaction, review_id).await?;
    let probe_urls = redirect_probe_urls(candidate, &crawl_host, &sample);
    let redirects =
        fetch_sample_redirects(transaction, review_id, listing_source_id, &probe_urls).await?;
    let failed_fetches = fetch_failed_probes(transaction, review_id, &probe_urls).await?;
    let captured = captured_product_urls(transaction, listing_source_id).await?;
    // The live rule as the source stores it, never as an edit of the candidate says it is.
    let live = read_live_url_pattern(&mut **transaction, listing_source_id)
        .await?
        .ok_or(ReviewRepositoryError::ListingSourceNotFound(
            *listing_source_id,
        ))?;
    Ok(url_pattern_approval_checks(
        candidate,
        live.url_pattern_listing_rows.as_ref(),
        &crawl_host,
        &sample,
        &redirects,
        &failed_fetches,
    )
    .into_iter()
    .chain(captured_product_url_check(
        candidate,
        &captured,
        url_classifier,
    ))
    .chain(captured_listing_page_check(
        candidate,
        live.url_pattern_listing_rows.as_ref(),
        &captured,
        url_classifier,
    ))
    .collect())
}

/// The ListingSource's active product URLs whose listings were captured, which approving a URL
/// pattern classifies again, leaving out those a rejected manual review covers: approval keeps
/// them `other` whatever the decision.
pub(super) async fn captured_product_urls(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<Vec<String>, ReviewRepositoryError> {
    let urls: Vec<String> = sqlx::query_scalar(
        "SELECT url FROM listing_source_urls \
         WHERE listing_source_id = $1 AND url_class = 'product' \
           AND crawler_disposition = 'ACTIVE' \
           AND last_captured_raw_input_sha256 IS NOT NULL \
         ORDER BY url",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_all(&mut **transaction)
    .await?;
    let rejected = RejectedPages::load(&mut **transaction, listing_source_id).await?;
    Ok(urls
        .into_iter()
        .filter(|url| !rejected.covers(url))
        .collect())
}

/// An approval of a pending review as its approver sends it.
#[derive(Debug, Clone, Copy)]
pub struct Approval<'a> {
    /// The candidate version the approver read. An approval of any other version is refused, so
    /// an edit made since is never approved unseen.
    pub expected_candidate_version: i64,
    pub notes: Option<&'a str>,
    /// Whether a product-schema candidate that does not cover every review page is approved;
    /// URL patterns have no page coverage and ignore it.
    pub incomplete_coverage: IncompleteCoverage,
}

impl CrawlerReviewRepository {
    /// The approval-guard checks an agent approval of the review `review_id`'s current candidate
    /// would fail now, read without changing anything, so the author can fix them and the review
    /// agent runner starts no reviewer whose approval the guard would refuse. A product-schema
    /// review is judged on its stored matrix: with none for the current candidate, or an expired
    /// one, the answer says so first (`LIVE_MATRIX_*`), and the author refreshes it. The
    /// four-eyes rule and the hourly cap are the approval's own and not part of the answer.
    pub async fn approval_failures(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<Vec<FailedApprovalCheck>, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let review = sqlx::query(
            "SELECT status, listing_source_id, artifact_type, candidate_payload, \
                    candidate_version, validation_summary, removed_page_schemas_base \
             FROM crawler_reviews WHERE review_id = $1",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        let status: String = review.try_get("status")?;
        if status != STATUS_PENDING_REVIEW {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }
        let review = ReviewUnderVerdict {
            listing_source_id: listing_source_id_from_uuid(
                review.try_get::<uuid::Uuid, _>("listing_source_id")?,
            )?,
            artifact_type: review.try_get("artifact_type")?,
            candidate_payload: review.try_get("candidate_payload")?,
            candidate_version: review.try_get("candidate_version")?,
            validation_summary: review.try_get("validation_summary")?,
            removed_page_schemas_base: review.try_get("removed_page_schemas_base")?,
        };
        match review.artifact_type.as_str() {
            ARTIFACT_URL_PATTERN => {
                let candidate = UrlPatternReviewCandidate::deserialize(&review.candidate_payload)
                    .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
                guarded_url_pattern_checks(
                    &mut transaction,
                    review_id,
                    &review.listing_source_id,
                    &candidate,
                    self.url_classifier,
                )
                .await
            }
            ARTIFACT_PRODUCT_SCHEMA => {
                let going_live = read_product_schemas_going_live(&mut transaction, &review).await?;
                let pages = fetch_review_pages(&mut *transaction, review_id).await?;
                let matrix = stored_schema_matrix(&review.validation_summary).and_then(Result::ok);
                guarded_product_schema_checks(
                    &mut transaction,
                    review_id,
                    &review,
                    &pages,
                    matrix.as_ref(),
                    &going_live.live,
                    self.agent_decisions.limits().max_matrix_age(),
                )
                .await
            }
            other => Err(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                other.into(),
            )),
        }
    }

    /// Makes the pending review's candidate, at the approved candidate version, the active
    /// configuration. A product-schema candidate that does not cover every review page is
    /// approved only with [`IncompleteCoverage::Acknowledged`] of the review's current coverage,
    /// which a review agent never sends; an agent's approval also passes the four-eyes rule and
    /// the approval guard. Approval moves the review past the approved candidate version, so an
    /// edit based on the pending review no longer applies. The approval's event keeps the live
    /// configuration it replaced and the one it made live.
    pub async fn approve_review(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        approval: Approval<'_>,
    ) -> Result<(), ReviewRepositoryError> {
        admit_approval(actor, approval.incomplete_coverage)?;
        let mut transaction = self.pool.begin().await?;
        let review =
            lock_review_for_verdict(&mut transaction, review_id, actor, &self.agent_decisions)
                .await?;
        review.check_candidate_version(review_id, approval.expected_candidate_version)?;
        let guarded = actor.is_agent();
        if guarded {
            check_agent_decision_rate(
                &mut transaction,
                self.agent_decisions.limits().max_decisions_per_hour,
            )
            .await?;
            refuse_approval_of_own_change(&mut transaction, review_id, actor, &review).await?;
        }

        let event = match review.artifact_type.as_str() {
            ARTIFACT_URL_PATTERN => {
                let candidate = UrlPatternReviewCandidate::deserialize(&review.candidate_payload)
                    .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
                if guarded {
                    // The guard judges the candidate against the live rule the approval replaces,
                    // so a change of the live configuration waits until the approval ends.
                    lock_live_url_pattern(&mut transaction, &review.listing_source_id).await?;
                    refuse_failed_checks(
                        review_id,
                        guarded_url_pattern_checks(
                            &mut transaction,
                            review_id,
                            &review.listing_source_id,
                            &candidate,
                            self.url_classifier,
                        )
                        .await?,
                    )?;
                }
                let configuration = make_reviewed_url_pattern_live(
                    &mut transaction,
                    review_id,
                    &review,
                    &candidate,
                    self.url_classifier,
                )
                .await?;
                ReviewMutation::UrlPatternApproved {
                    notes: approval.notes,
                    sample_labels: candidate.sample_labels,
                    configuration,
                }
            }
            ARTIFACT_PRODUCT_SCHEMA => {
                let going_live = lock_product_schemas_going_live(&mut transaction, &review).await?;
                let pages = fetch_review_pages(&mut *transaction, review_id).await?;
                let matrix = stored_schema_matrix(&review.validation_summary).and_then(Result::ok);
                if guarded {
                    refuse_failed_checks(
                        review_id,
                        guarded_product_schema_checks(
                            &mut transaction,
                            review_id,
                            &review,
                            &pages,
                            matrix.as_ref(),
                            &going_live.live,
                            self.agent_decisions.limits().max_matrix_age(),
                        )
                        .await?,
                    )?;
                }
                let coverage = check_approval_coverage(
                    review_id,
                    matrix.as_ref(),
                    &pages,
                    approval.incomplete_coverage,
                )?;
                let configuration = make_product_schemas_live(
                    &mut transaction,
                    review_id,
                    &review.listing_source_id,
                    going_live,
                )
                .await?;
                rearm_pages_for_new_configuration(
                    &mut transaction,
                    &review.listing_source_id,
                    &configuration.approved_removed_page_schemas,
                )
                .await?;
                let retired_not_product_urls =
                    retire_marked_pages(&mut transaction, review_id, &review.listing_source_id)
                        .await?;
                ReviewMutation::ProductSchemasApproved {
                    notes: approval.notes,
                    coverage,
                    live_evaluation: matrix.and_then(|matrix| matrix.live_evaluation),
                    retired_not_product_urls,
                    configuration,
                }
            }
            other => {
                return Err(ReviewRepositoryError::UnsupportedArtifact(
                    review_id,
                    other.into(),
                ));
            }
        };

        close_approved_review(&mut transaction, review_id, &review, approval).await?;
        release_work_waiting_on(&mut transaction, &review.waiting_work()).await?;
        commit_with_event(transaction, review_id, actor, event).await?;
        Ok(())
    }

    /// Closes the review without changing configuration and, as approval does, releases the work
    /// waiting on it: the review is decided, so a page that waited on a product-schema review is
    /// retried at once and the next crawl of a source that waited on a URL-pattern review may open
    /// a new one. A review agent's rejection says why in its notes. A rejection that rests on the
    /// page classifier's verdicts carries them as `classification`, which only the reviewer agent
    /// sends and which the review must still admit under its row lock
    /// ([`admit_classifier_rejection`]); its event keeps them.
    pub async fn reject_review(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        notes: Option<&str>,
        classification: Option<&PageClassification>,
    ) -> Result<(), ReviewRepositoryError> {
        admit_rejection(actor, notes)?;
        admit_classification_actor(actor, classification)?;
        let mut transaction = self.pool.begin().await?;
        let review =
            lock_review_for_verdict(&mut transaction, review_id, actor, &self.agent_decisions)
                .await?;
        if let Some(classification) = classification {
            admit_classifier_rejection(
                &mut transaction,
                review_id,
                &review.listing_source_id,
                classification,
            )
            .await?;
        }
        if actor.is_agent() {
            refuse_rejection_in_unresolved_loop(&mut transaction, review_id).await?;
            check_agent_decision_rate(
                &mut transaction,
                self.agent_decisions.limits().max_decisions_per_hour,
            )
            .await?;
        }
        sqlx::query(
            "UPDATE crawler_reviews \
             SET status = 'REJECTED', reviewer_notes = COALESCE($2, reviewer_notes), \
                 reviewed = NOW(), updated = NOW() \
             WHERE review_id = $1 AND status = 'PENDING_REVIEW'",
        )
        .bind(review_id.as_uuid())
        .bind(notes)
        .execute(&mut *transaction)
        .await?;
        release_work_waiting_on(&mut transaction, &review.waiting_work()).await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::Rejected {
                notes,
                classification,
            },
        )
        .await?;
        Ok(())
    }

    /// Records the needs-repair verdict on a pending review. The review stays pending, so its
    /// candidate stays editable, its pages and the pages waiting on it stay attached, and no
    /// second review opens for the same artifact; the reviewer later approves or rejects it. A
    /// repeated verdict replaces the note. A review agent's verdict is one round of the agents'
    /// back-and-forth; the one that reaches the cap is taken and leaves the review waiting for a
    /// human.
    pub async fn request_repair(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        note: Option<&str>,
    ) -> Result<(), ReviewRepositoryError> {
        let note = note
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .ok_or(ReviewRepositoryError::MissingRepairNote)?;
        let mut transaction = self.pool.begin().await?;
        lock_review_for_verdict(&mut transaction, review_id, actor, &self.agent_decisions).await?;
        sqlx::query(
            "UPDATE crawler_reviews \
             SET repair_requested = NOW(), repair_note = $2, updated = NOW() \
             WHERE review_id = $1 AND status = 'PENDING_REVIEW'",
        )
        .bind(review_id.as_uuid())
        .bind(note)
        .execute(&mut *transaction)
        .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::RepairRequested { note },
        )
        .await?;
        Ok(())
    }
}

impl CrawlerReviewRepository {
    /// Hands a pending review to a human at once: the review agent runner, with the author
    /// agent's token, for an author that cannot take the review further, such as one that has
    /// nothing to change on a candidate the reviewer already judged, or to end a final round whose
    /// park the console refused; it names the cause as `cause` and says why in `note`. The reviewer
    /// agent gives a verdict instead and has no hand-over: no tool of its own and no runner path
    /// sends one, so the console refuses its token rather than offer a path the agents'
    /// instructions close. The event trail keeps both, and `crawler.review.decided` logs the
    /// cause, never the note. From then on the review waits for a human exactly as one at the
    /// repair-round cap does, until a human changes or judges it. It counts no needs-repair round,
    /// replaces no repair request and changes no candidate.
    pub async fn hand_to_human(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        cause: HandoverCause,
        note: Option<&str>,
    ) -> Result<(), ReviewRepositoryError> {
        match actor {
            ReviewActor::AgentAuthor => {}
            ReviewActor::AgentReviewer => {
                return Err(ReviewRepositoryError::ReviewerMayNotHandOver);
            }
            ReviewActor::Human | ReviewActor::System => {
                return Err(ReviewRepositoryError::OnlyAgentsHandOver);
            }
        }
        let note = note
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .ok_or(ReviewRepositoryError::MissingHandoverNote)?;
        let mut transaction = self.pool.begin().await?;
        lock_review_for_verdict(&mut transaction, review_id, actor, &self.agent_decisions).await?;
        sqlx::query("UPDATE crawler_reviews SET updated = NOW() WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::HandedToHuman { note, cause },
        )
        .await?;
        Ok(())
    }
}

/// Refuses, before any review is read, a verdict the actor may not give on any review: the author
/// agent's, which only stages. Other actors pass; only the console of `agent` authoring mode
/// lets a request act as the reviewer agent.
fn admit_agent_verdict(actor: ReviewActor) -> Result<(), ReviewRepositoryError> {
    if !actor.may_decide() {
        return Err(ReviewRepositoryError::AuthorMayNotDecide);
    }
    Ok(())
}

/// As [`admit_agent_verdict`], and refuses an agent approval that acknowledges incomplete
/// coverage: only a human approves a candidate that does not cover every review page.
fn admit_approval(
    actor: ReviewActor,
    incomplete_coverage: IncompleteCoverage,
) -> Result<(), ReviewRepositoryError> {
    admit_agent_verdict(actor)?;
    if actor.is_agent() && incomplete_coverage != IncompleteCoverage::Refuse {
        return Err(ReviewRepositoryError::AgentCoverageAcknowledgement);
    }
    Ok(())
}

/// As [`admit_agent_verdict`], and refuses an agent rejection without notes saying why.
fn admit_rejection(actor: ReviewActor, notes: Option<&str>) -> Result<(), ReviewRepositoryError> {
    admit_agent_verdict(actor)?;
    if actor.is_agent() && notes.is_none_or(|notes| notes.trim().is_empty()) {
        return Err(ReviewRepositoryError::MissingRejectionNote);
    }
    Ok(())
}

/// Refuses an agent's rejection of a review held for an
/// [unresolved non-product page loop](UnresolvedNonProductLoop): a rejection rules every page that
/// opened the review no product page, one more round of the loop. The caller holds the review's
/// row lock.
async fn refuse_rejection_in_unresolved_loop(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
) -> Result<(), ReviewRepositoryError> {
    match UnresolvedNonProductLoop::of_review(&mut **transaction, review_id).await? {
        Some(_) => Err(ReviewRepositoryError::NonProductLoopUnresolved(review_id)),
        None => Ok(()),
    }
}

/// Refuses an agent's approval of a review whose candidate or pages the same agent changed: no
/// agent approves its own work. Every event of a pending review records a candidate version up to
/// the one being approved, so each change it records is part of what the approval makes live. The
/// caller holds the review's row lock, so no change joins the trail meanwhile.
async fn refuse_approval_of_own_change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    review: &ReviewUnderVerdict,
) -> Result<(), ReviewRepositoryError> {
    let changed_by_approver = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM crawler_review_events \
         WHERE review_id = $1 AND actor = $2 AND action = ANY($3) AND candidate_version <= $4)",
    )
    .bind(review_id.as_uuid())
    .bind(actor.as_str())
    .bind(ReviewEventAction::CHANGES_CANDIDATE.map(ReviewEventAction::as_str))
    .bind(review.candidate_version)
    .fetch_one(&mut **transaction)
    .await?;
    if changed_by_approver {
        return refuse_failed_checks(review_id, vec![FailedApprovalCheck::ApproverIsAuthor]);
    }
    Ok(())
}

/// Advisory lock key that serializes the review agents' verdicts for the rest of their
/// transactions, so two of them never both pass the hourly cap. Only agent verdicts take it, after
/// their review's row lock.
const AGENT_DECISION_LOCK: i64 = 0x2533_0001;

/// The review agents' approvals, rejections, final rounds started and terms decisions within the
/// last hour, as the review event trail and the terms history record them, oldest first: for each, how many
/// seconds it stays within that hour. Reading them from the stores holds the cap across restarts.
/// The review events' bound by the statement's start time, which the bound by the clock implies,
/// only lets their indexes read the last hour: the clock is volatile and so no index condition.
async fn agent_decisions_of_the_last_hour(
    executor: impl sqlx::PgExecutor<'_>,
) -> Result<Vec<f64>, sqlx::Error> {
    sqlx::query_scalar::<_, f64>(
        "SELECT EXTRACT(EPOCH FROM decided + INTERVAL '1 hour' - clock_timestamp())::float8 \
         FROM (SELECT created AS decided FROM crawler_review_events \
               WHERE actor = ANY($1) AND action = ANY($2) \
                 AND created > statement_timestamp() - INTERVAL '1 hour' \
                 AND created > clock_timestamp() - INTERVAL '1 hour' \
               UNION ALL \
               SELECT occurred_at FROM listing_source_terms_events \
               WHERE actor = ANY($1) AND event_kind = 'DECIDED' \
                 AND occurred_at > clock_timestamp() - INTERVAL '1 hour') decisions \
         ORDER BY decided",
    )
    .bind(ReviewActor::AGENTS.map(ReviewActor::as_str))
    .bind([
        ReviewEventAction::Approved.as_str(),
        ReviewEventAction::Rejected.as_str(),
        ReviewEventAction::FinalRoundStarted.as_str(),
    ])
    .fetch_all(executor)
    .await
}

/// Refuses a review agent's verdict or terms decision once the agents made `limit` approvals,
/// rejections, final rounds started and terms decisions within the last hour.
pub(super) async fn check_agent_decision_rate(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    limit: NonZeroU32,
) -> Result<(), ReviewRepositoryError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(AGENT_DECISION_LOCK)
        .execute(&mut **transaction)
        .await?;
    let seconds_left = agent_decisions_of_the_last_hour(&mut **transaction).await?;
    match agent_decision_wait(&seconds_left, limit) {
        None => Ok(()),
        Some(retry_after) => Err(ReviewRepositoryError::AgentDecisionLimitReached {
            limit: limit.get(),
            retry_after,
        }),
    }
}

impl CrawlerReviewRepository {
    /// How many more approvals, rejections and terms decisions the review agents may make now
    /// before their hourly cap refuses one, for the runner to start no more terms checks than can
    /// decide. A snapshot: a decision made after it can still be refused.
    pub async fn agent_decisions_left(&self) -> Result<u32, ReviewRepositoryError> {
        let made = agent_decisions_of_the_last_hour(&self.pool).await?.len();
        let limit = self.agent_decisions.limits().max_decisions_per_hour.get();
        Ok(limit.saturating_sub(u32::try_from(made).unwrap_or(u32::MAX)))
    }
}

/// How long the review agents wait before their next verdict is taken, given how many seconds each
/// of their verdicts of the last hour, oldest first, stays within that hour; `None` while they
/// made fewer than `limit`. Enough of the oldest must leave the hour to get below `limit`.
fn agent_decision_wait(seconds_left: &[f64], limit: NonZeroU32) -> Option<Duration> {
    let limit = usize::try_from(limit.get()).unwrap_or(usize::MAX);
    let last_to_leave = seconds_left.len().checked_sub(limit)?;
    Some(Duration::from_secs_f64(
        seconds_left[last_to_leave].ceil().max(1.0),
    ))
}

/// The checks of the [approval guard](crate::review::approval_guard) a review agent's approval of
/// the product-schema review `review_id` fails, against `going_live`, what approval would make
/// live now, and the review's current `pages`, and the refusal of an approval that would only
/// close one more round of an [unresolved non-product page loop](UnresolvedNonProductLoop).
async fn guarded_product_schema_checks(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    review: &ReviewUnderVerdict,
    pages: &[CrawlerReviewPage],
    matrix: Option<&SchemaMatrix>,
    going_live: &ProductSchemaReviewCandidate,
    max_matrix_age: Duration,
) -> Result<Vec<FailedApprovalCheck>, ReviewRepositoryError> {
    let configuration_sha256 = going_live.fingerprint()?;
    let no_sold_page_recorded = has_no_sold_page_record(&mut **transaction, review_id).await?;
    let unresolved_loop =
        UnresolvedNonProductLoop::of_review(&mut **transaction, review_id).await?;
    Ok(product_schema_approval_checks(
        matrix,
        &CurrentReview {
            candidate_version: review.candidate_version,
            configuration_sha256: &configuration_sha256,
            pages,
            no_sold_page_recorded,
        },
        OffsetDateTime::now_utc(),
        max_matrix_age,
    )
    .into_iter()
    .chain(unresolved_loop.and_then(|unresolved| unresolved.approval_check(pages)))
    .collect())
}

fn refuse_failed_checks(
    review_id: CrawlerReviewId,
    failed_checks: Vec<FailedApprovalCheck>,
) -> Result<(), ReviewRepositoryError> {
    if failed_checks.is_empty() {
        return Ok(());
    }
    Err(ReviewRepositoryError::AgentApprovalRefused {
        review_id,
        failed_checks,
    })
}

/// Marks the review approved and moves it past the approved candidate version, so an edit based
/// on the pending review is refused as stale instead of rewriting the live configuration, and
/// supersedes other pending reviews of the same artifact.
async fn close_approved_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    review: &ReviewUnderVerdict,
    approval: Approval<'_>,
) -> Result<(), ReviewRepositoryError> {
    // Storing a rebased candidate already moved the version once; it moves once.
    sqlx::query(
        "UPDATE crawler_reviews \
         SET status = 'APPROVED', reviewer_notes = COALESCE($2, reviewer_notes), \
             candidate_version = $3 + 1, reviewed = NOW(), updated = NOW() \
         WHERE review_id = $1 AND status = 'PENDING_REVIEW'",
    )
    .bind(review_id.as_uuid())
    .bind(approval.notes)
    .bind(review.candidate_version)
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "UPDATE crawler_reviews \
         SET status = 'SUPERSEDED', reviewed = NOW(), updated = NOW() \
         WHERE listing_source_id = $1 AND artifact_type = $2 \
           AND status = 'PENDING_REVIEW' AND review_id <> $3",
    )
    .bind(uuid::Uuid::from(review.listing_source_id))
    .bind(&review.artifact_type)
    .bind(review_id.as_uuid())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Makes the reviewed decision of the URL-pattern review, its `candidate`, the live decision of
/// its ListingSource inside the approval's transaction, classifies the source's stored URLs with it by
/// `url_classifier`, and returns the decision it replaced and the one it made live.
async fn make_reviewed_url_pattern_live(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    review: &ReviewUnderVerdict,
    candidate: &UrlPatternReviewCandidate,
    url_classifier: UrlClassifier,
) -> Result<UrlPatternApprovalRecord, ReviewRepositoryError> {
    let pattern = candidate
        .validated_pattern()
        .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
    let replaced = lock_live_url_pattern(transaction, &review.listing_source_id).await?;
    let approved = LiveUrlPattern::of(pattern.as_ref());
    let reclassified = make_url_pattern_live(
        transaction,
        &review.listing_source_id,
        &approved,
        url_classifier,
    )
    .await?;
    debug!(
        review_id = %review_id,
        reclassified_urls = reclassified,
        "Approved URL pattern classified the ListingSource's stored URLs"
    );
    Ok(UrlPatternApprovalRecord {
        replaced_url_pattern: replaced,
        approved_url_pattern: approved,
    })
}

/// The columns of a ListingSource's live URL-pattern decision, of the ListingSource bound as `$1`.
macro_rules! live_url_pattern_select {
    () => {
        "SELECT url_pattern, url_pattern_exclude, url_pattern_matching, \
                url_pattern_requires_product_markup, url_pattern_listing_rows, \
                url_pattern_product_page_selector, url_pattern_state \
         FROM listing_sources WHERE listing_source_id = $1"
    };
}

/// Locks and reads the ListingSource's live URL-pattern decision. A review's ListingSource
/// outlives it, so a source that is gone fails as a database error.
pub(super) async fn lock_live_url_pattern(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<LiveUrlPattern, ReviewRepositoryError> {
    let row = sqlx::query_as(concat!(live_url_pattern_select!(), " FOR UPDATE"))
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(ReviewRepositoryError::Database(sqlx::Error::RowNotFound))?;
    live_url_pattern_of_row(row)
}

/// A row of [`live_url_pattern_select`].
type LiveUrlPatternRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    Option<serde_json::Value>,
    Option<String>,
    String,
);

/// Reads the ListingSource's live URL-pattern decision without locking it; `None` when no such
/// ListingSource exists.
pub(super) async fn read_live_url_pattern<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
) -> Result<Option<LiveUrlPattern>, ReviewRepositoryError> {
    sqlx::query_as(live_url_pattern_select!())
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(executor)
        .await?
        .map(live_url_pattern_of_row)
        .transpose()
}

/// The decision a [`live_url_pattern_select`] row holds; a stored matching it cannot read fails.
fn live_url_pattern_of_row(
    (
        url_pattern,
        url_pattern_exclude,
        url_pattern_matching,
        url_pattern_requires_product_markup,
        url_pattern_listing_rows,
        url_pattern_product_page_selector,
        url_pattern_state,
    ): LiveUrlPatternRow,
) -> Result<LiveUrlPattern, ReviewRepositoryError> {
    Ok(LiveUrlPattern {
        url_pattern,
        url_pattern_exclude,
        url_pattern_matching: UrlPatternMatching::from_persisted_column(
            url_pattern_matching.as_deref(),
        )
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
        url_pattern_requires_product_markup,
        url_pattern_listing_rows: listing_rows_from_persisted(url_pattern_listing_rows)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
        url_pattern_product_page_selector,
        url_pattern_state,
    })
}

/// Stores `decision` as the ListingSource's live URL-pattern decision and classifies the source's
/// stored URLs with it by `url_classifier`, as the spider would on its next crawl. Returns how
/// many URLs changed class. Only a `MATCHED` decision classifies URLs as products.
pub(super) async fn make_url_pattern_live(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    decision: &LiveUrlPattern,
    url_classifier: UrlClassifier,
) -> Result<u64, ReviewRepositoryError> {
    let decision = decision.clone().normalized();
    sqlx::query(
        "UPDATE listing_sources \
         SET url_pattern = $2, url_pattern_exclude = $3, url_pattern_matching = $4, \
             url_pattern_state = $5, url_pattern_requires_product_markup = $6, \
             url_pattern_listing_rows = $7, url_pattern_product_page_selector = $8 \
         WHERE listing_source_id = $1",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(decision.url_pattern.as_deref())
    .bind(decision.url_pattern_exclude.as_deref())
    .bind(
        decision
            .url_pattern_matching
            .map(UrlPatternMatching::as_str),
    )
    .bind(&decision.url_pattern_state)
    .bind(decision.url_pattern_requires_product_markup)
    .bind(
        decision
            .url_pattern_listing_rows
            .as_ref()
            .map(sqlx::types::Json),
    )
    .bind(decision.url_pattern_product_page_selector.as_deref())
    .execute(&mut **transaction)
    .await?;
    let live_pattern = decision
        .live_pattern()
        .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
    reclassify_source_urls(
        transaction,
        listing_source_id,
        live_pattern.as_ref(),
        url_classifier,
    )
    .await
}

/// The ListingSource's product-schema configuration an approval replaces and the one it makes
/// live, read under the locks of the live schema list and the stored removed-page templates,
/// which the approval holds until it commits.
struct ProductSchemasGoingLive {
    reviewed: ProductSchemaReviewCandidate,
    live: ProductSchemaReviewCandidate,
    /// The live schema list, `None` when none is live.
    replaced_product_schemas: Option<Vec<ProductCssSelectorSchema>>,
    replaced_removed_page_schemas: Vec<RemovedPageSchema>,
}

/// Locks the ListingSource's live schema list and stored removed-page templates and reads what
/// approving the review makes live in their place (see
/// [`ProductSchemaReviewCandidate::going_live`]). A stored list or base that no longer decodes
/// fails the approval.
async fn lock_product_schemas_going_live(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review: &ReviewUnderVerdict,
) -> Result<ProductSchemasGoingLive, ReviewRepositoryError> {
    let existing = lock_live_product_schemas(transaction, &review.listing_source_id).await?;
    let stored = lock_stored_removed_page_schemas(transaction, &review.listing_source_id)
        .await?
        .unwrap_or_default();
    product_schemas_going_live(review, existing, stored)
}

/// Reads, without locking them, the ListingSource's live schema list and stored removed-page
/// templates and what approving the review makes live in their place, for the guard's dry run,
/// which changes nothing and so holds up no approval or schema write of the ListingSource.
async fn read_product_schemas_going_live(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review: &ReviewUnderVerdict,
) -> Result<ProductSchemasGoingLive, ReviewRepositoryError> {
    let existing = live_product_schemas(transaction, &review.listing_source_id).await?;
    let stored = stored_removed_page_schemas(transaction, &review.listing_source_id)
        .await?
        .unwrap_or_default();
    product_schemas_going_live(review, existing, stored)
}

/// What approving `review` makes live in place of the `existing` live schema list and the
/// `stored` removed-page templates. A candidate or base that no longer decodes fails it.
fn product_schemas_going_live(
    review: &ReviewUnderVerdict,
    existing: Option<ListingSourceProductSchema>,
    stored: Vec<RemovedPageSchema>,
) -> Result<ProductSchemasGoingLive, ReviewRepositoryError> {
    let reviewed = ProductSchemaReviewCandidate::parse(&review.candidate_payload)?;
    let base: Vec<RemovedPageSchema> =
        serde_json::from_value(review.removed_page_schemas_base.clone())
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let live = reviewed.going_live(&base, &stored);
    Ok(ProductSchemasGoingLive {
        reviewed,
        live,
        replaced_product_schemas: existing.map(|existing| existing.product_schemas),
        replaced_removed_page_schemas: stored,
    })
}

/// Makes `going_live` the ListingSource's live schema list and stored removed-page templates
/// inside the approval's transaction. The review keeps what went live, so edits through it are
/// not refused as stale. Returns what it replaced and what it made live.
async fn make_product_schemas_live(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    listing_source_id: &ListingSourceId,
    going_live: ProductSchemasGoingLive,
) -> Result<ProductSchemaApprovalRecord, ReviewRepositoryError> {
    let ProductSchemasGoingLive {
        reviewed,
        live,
        replaced_product_schemas,
        replaced_removed_page_schemas,
    } = going_live;
    persist_product_schemas(transaction, listing_source_id, &live.schemas).await?;
    if live.removed_page_schemas != replaced_removed_page_schemas {
        store_removed_page_schemas(transaction, listing_source_id, &live.removed_page_schemas)
            .await?;
        debug!(
            review_id = %review_id,
            listing_source_id = %listing_source_id,
            removed_page_template_count = live.removed_page_schemas.len(),
            retired_template_count = replaced_removed_page_schemas
                .iter()
                .filter(|schema| !live.removed_page_schemas.contains(schema))
                .count(),
            "Approved removed-page templates from a product schema review"
        );
    }
    if live != reviewed {
        sqlx::query("UPDATE crawler_reviews SET candidate_payload = $2 WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .bind(live.to_payload()?)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(ProductSchemaApprovalRecord {
        replaced_product_schemas,
        replaced_removed_page_schemas,
        approved_product_schemas: live.schemas,
        approved_removed_page_schemas: live.removed_page_schemas,
    })
}

/// The state of a pending review a verdict decides on, read under the review's row lock.
struct ReviewUnderVerdict {
    listing_source_id: ListingSourceId,
    artifact_type: String,
    candidate_payload: serde_json::Value,
    candidate_version: i64,
    validation_summary: serde_json::Value,
    removed_page_schemas_base: serde_json::Value,
}

impl ReviewUnderVerdict {
    /// Refuses a verdict based on another candidate version than the review's, with the same
    /// refusal as a stale candidate edit.
    fn check_candidate_version(
        &self,
        review_id: CrawlerReviewId,
        expected: i64,
    ) -> Result<(), ReviewRepositoryError> {
        if self.candidate_version == expected {
            return Ok(());
        }
        Err(ReviewRepositoryError::StaleCandidateVersion {
            review_id,
            expected,
            current: self.candidate_version,
        })
    }

    fn waiting_work(&self) -> WaitingWork {
        WaitingWork {
            artifact_type: self.artifact_type.clone(),
            listing_source_id: self.listing_source_id,
        }
    }
}

/// Locks the review for `actor`'s verdict, so verdicts, edits and page joins on it apply one after
/// the other, and reads what the verdict decides on. Only a pending review takes a verdict; an
/// unknown review is told apart from a closed one. A review agent's verdict on a review that waits
/// for a human by `agent_decisions` is refused.
async fn lock_review_for_verdict(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<ReviewUnderVerdict, ReviewRepositoryError> {
    let review = sqlx::query(
        "SELECT status, listing_source_id, artifact_type, candidate_payload, \
                candidate_version, validation_summary, removed_page_schemas_base \
         FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
    )
    .bind(review_id.as_uuid())
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ReviewRepositoryError::NotFound(review_id))?;
    let status: String = review.try_get("status")?;
    if status != STATUS_PENDING_REVIEW {
        return Err(ReviewRepositoryError::NotPending(review_id));
    }
    refuse_agent_while_human_required(transaction, review_id, actor, &status, agent_decisions)
        .await?;
    let candidate_version: i64 = review.try_get("candidate_version")?;
    if actor == ReviewActor::AgentReviewer {
        refuse_repeated_reviewer_verdict(transaction, review_id, candidate_version).await?;
    }
    Ok(ReviewUnderVerdict {
        listing_source_id: listing_source_id_from_uuid(
            review.try_get::<uuid::Uuid, _>("listing_source_id")?,
        )?,
        artifact_type: review.try_get("artifact_type")?,
        candidate_payload: review.try_get("candidate_payload")?,
        candidate_version,
        validation_summary: review.try_get("validation_summary")?,
        removed_page_schemas_base: review.try_get("removed_page_schemas_base")?,
    })
}

/// Refuses the reviewer agent a further verdict on a review it already judged as it is: its
/// needs-repair verdict at the current candidate version, with no later event of another actor
/// and no review page fetched after it, the state in which the review agent runner starts no
/// reviewer (`reviewer_judged_review`). A reviewer that asked for a repair and
/// then approved, rejected or asked again on the same candidate gave a second verdict on what it
/// already judged; a rejection by mistake closes a review no agent can reopen. A new candidate
/// version, a page the author added, a record it made or withdrew, the final round's start or a
/// human's event opens the review to a verdict again. The caller holds the review's row lock.
async fn refuse_repeated_reviewer_verdict(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    candidate_version: i64,
) -> Result<(), ReviewRepositoryError> {
    let judged = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM crawler_review_events verdict \
         WHERE verdict.review_id = $1 AND verdict.actor = $2 AND verdict.action = $3 \
           AND verdict.candidate_version = $4 \
           AND NOT EXISTS (SELECT 1 FROM crawler_review_events later \
               WHERE later.review_id = $1 AND later.actor <> $2 \
                 AND later.created > verdict.created) \
           AND NOT EXISTS (SELECT 1 FROM crawler_review_pages page \
               WHERE page.review_id = $1 AND page.fetched > verdict.created))",
    )
    .bind(review_id.as_uuid())
    .bind(ReviewActor::AgentReviewer.as_str())
    .bind(ReviewEventAction::RepairRequested.as_str())
    .bind(candidate_version)
    .fetch_one(&mut **transaction)
    .await?;
    if judged {
        return Err(ReviewRepositoryError::ReviewerAlreadyJudged(
            review_id,
            candidate_version,
        ));
    }
    Ok(())
}

/// Refuses to approve a product-schema candidate whose stored schema `matrix` does not cover
/// every review page, unless the approver acknowledged exactly the review's current coverage.
/// The caller holds the review's row lock, which page joins and removals, candidate edits and
/// matrix stores take first too, so the coverage checked is the one the approval decides on. A
/// candidate change drops the stored matrix, so a stored matrix evaluated the current candidate;
/// one that no longer decodes vouches for no page. Returns the coverage the approval goes ahead
/// under.
fn check_approval_coverage(
    review_id: CrawlerReviewId,
    matrix: Option<&SchemaMatrix>,
    pages: &[CrawlerReviewPage],
    incomplete_coverage: IncompleteCoverage,
) -> Result<ReviewPageCoverage, ReviewRepositoryError> {
    let coverage = ReviewPageCoverage::of(matrix, pages);
    if !coverage.admits(incomplete_coverage) {
        return Err(match incomplete_coverage {
            IncompleteCoverage::Refuse => ReviewRepositoryError::IncompleteCoverage {
                review_id,
                coverage,
            },
            IncompleteCoverage::Acknowledged(acknowledged) => {
                ReviewRepositoryError::StaleCoverageAcknowledgement {
                    review_id,
                    coverage,
                    acknowledged,
                }
            }
        });
    }
    if !coverage.is_complete() {
        debug!(
            review_id = %review_id,
            covered_pages = coverage.covered,
            removed_pages = coverage.removed,
            review_pages = coverage.total,
            not_evaluated_pages = coverage.not_evaluated,
            "Approving a product schema candidate with acknowledged incomplete coverage"
        );
    }
    Ok(coverage)
}

/// The work that waits on a review: the pages of its ListingSource that wait on its
/// product-schema review, or its crawl that waits on its URL-pattern review.
pub(super) struct WaitingWork {
    pub(super) artifact_type: String,
    pub(super) listing_source_id: ListingSourceId,
}

/// Releases the work that waited on a decided review for an immediate retry: every page of the
/// ListingSource that waits on its product-schema review, or its crawl that waits on its URL-pattern
/// review. A verdict runs it last in its transaction, after the review row is locked
/// and closed, so a wait written while the verdict commits waits for it and then finds the review
/// closed instead of holding back a page the verdict released; a restore releases the same work
/// once the configuration it brought back is stored.
pub(super) async fn release_work_waiting_on(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review: &WaitingWork,
) -> Result<(), ReviewRepositoryError> {
    match review.artifact_type.as_str() {
        ARTIFACT_PRODUCT_SCHEMA => {
            sqlx::query(
                "UPDATE listing_source_urls \
                 SET next_retry_at = NULL, last_error_kind = NULL, \
                     last_error_message = NULL, schema_review_waited_on = NULL, \
                     schema_review_wait_streak = 0, updated = NOW() \
                 WHERE listing_source_id = $1 \
                   AND last_error_kind = 'PendingSchemaReview' \
                   AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')",
            )
            .bind(uuid::Uuid::from(review.listing_source_id))
            .execute(&mut **transaction)
            .await?;
        }
        ARTIFACT_URL_PATTERN => {
            release_crawl_waiting_for_url_pattern(transaction, &review.listing_source_id).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Classifies the ListingSource's stored URLs with the pattern decision that just went live, as the
/// spider would on its next crawl, so URLs a crawl stored while the review was pending need no
/// second crawl from the root. Sold URLs keep their class, as a re-crawl leaves them, and a page
/// a rejection covers, or a standing no-product verdict, stays `other`, as the spider stores
/// it. A URL that becomes a product while
/// stored under a spelling the crawler no longer produces is collapsed onto its current spelling,
/// as a spider pass collapses product rows (`docs/crawler/networking.md#stored-urls`).
async fn reclassify_source_urls(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    pattern: Option<&ProductUrlPattern>,
    url_classifier: UrlClassifier,
) -> Result<u64, ReviewRepositoryError> {
    let stored = sqlx::query_as::<_, (String, String, bool)>(
        "SELECT url, url_class, COALESCE(no_product_until > NOW(), FALSE) \
         FROM listing_source_urls \
         WHERE listing_source_id = $1 AND crawler_disposition = 'ACTIVE'",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_all(&mut **transaction)
    .await?;
    let rejected = RejectedPages::load(&mut **transaction, listing_source_id).await?;
    let (urls, classes): (Vec<String>, Vec<String>) = stored
        .into_iter()
        .filter_map(|(url, current_class, empty_document)| {
            let class = if empty_document || rejected.covers(&url) {
                UrlClass::Other
            } else {
                url_classifier.classify(&url, pattern)
            }
            .to_string();
            (class != current_class).then_some((url, class))
        })
        .unzip();
    if urls.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query(
        "UPDATE listing_source_urls AS u \
         SET url_class = input.url_class, updated = NOW() \
         FROM UNNEST($1::text[], $2::text[]) AS input(url, url_class) \
         WHERE u.url = input.url AND u.listing_source_id = $3",
    )
    .bind(&urls)
    .bind(&classes)
    .bind(uuid::Uuid::from(*listing_source_id))
    .execute(&mut **transaction)
    .await?;
    UrlMetadataRepositoryImpl::collapse_reclassified_product_urls(
        transaction,
        *listing_source_id,
        newly_classified_products(&urls, &classes),
    )
    .await?;
    Ok(result.rows_affected())
}

/// Those of the reclassified `urls` whose new class, at the same position in `classes`, is
/// `product`.
fn newly_classified_products(urls: &[String], classes: &[String]) -> Vec<String> {
    let product = UrlClass::ProductListing.to_string();
    urls.iter()
        .zip(classes)
        .filter(|(_, class)| **class == product)
        .map(|(url, _)| url.clone())
        .collect()
}

/// Lets the scheduler crawl a ListingSource again whose last crawl stopped at a URL-pattern
/// review, now that the review is decided, and clears that crawl's review-wait outcome, so the
/// source reports no crawl outcome until its next crawl records one. A source that still has a
/// pending URL-pattern review keeps the outcome, which then reports its wait on that review; only
/// a restore can find one, since a verdict has just closed the source's one pending review. Rows
/// written before the review-wait outcome existed carry the wait as `last_crawl_error_kind`
/// instead and are released the same way. A released source no longer matches, so releasing it
/// again changes nothing.
///
/// The pending-review check takes no lock of its own: a review opened for the source while the
/// caller's transaction runs is either seen by it or commits after it. Opening a review locks
/// the source row `FOR KEY SHARE`, which waits for the `FOR UPDATE` lock approval and restore
/// take on it first, and a rejection's closed review keeps the source's one pending URL-pattern
/// review slot in the unique index until it commits. A crawl that opens a review after the
/// release records its own wait on it.
async fn release_crawl_waiting_for_url_pattern(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<(), ReviewRepositoryError> {
    sqlx::query(
        "UPDATE listing_sources AS s \
         SET next_crawl_at = NULL, \
             last_crawl_error_kind = CASE \
                 WHEN s.last_crawl_error_kind = 'PendingUrlPatternReview' THEN NULL \
                 ELSE s.last_crawl_error_kind \
             END, \
             last_crawl_outcome = CASE \
                 WHEN s.last_crawl_outcome = $2 AND NOT EXISTS ( \
                     SELECT 1 FROM crawler_reviews r \
                     WHERE r.listing_source_id = s.listing_source_id \
                       AND r.artifact_type = 'URL_PATTERN' \
                       AND r.status = 'PENDING_REVIEW' \
                 ) THEN NULL \
                 ELSE s.last_crawl_outcome \
             END \
         WHERE s.listing_source_id = $1 \
           AND (s.last_crawl_error_kind = 'PendingUrlPatternReview' OR s.last_crawl_outcome = $2)",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(AWAITING_URL_PATTERN_REVIEW_CRAWL_OUTCOME)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::page_coverage::ReviewPageCoverage;

    const ACKNOWLEDGED: IncompleteCoverage = IncompleteCoverage::Acknowledged(ReviewPageCoverage {
        covered: 1,
        removed: 0,
        total: 2,
        not_evaluated: 0,
    });

    #[test]
    fn should_collapse_only_urls_that_became_products_when_a_pattern_reclassifies() {
        let urls = [
            "https://shop.example/item/1?cur=EUR",
            "https://shop.example/about?cur=EUR",
        ]
        .map(String::from);
        let classes = ["product", "info"].map(String::from);

        assert_eq!(
            newly_classified_products(&urls, &classes),
            ["https://shop.example/item/1?cur=EUR"]
        );
    }

    /// The reviewer agent's verdicts pass on to the review's own checks, and humans and the
    /// crawler decide with or without acknowledged coverage and notes.
    #[test]
    fn should_admit_the_verdicts_of_the_reviewer_agent_humans_and_the_crawler() {
        assert!(admit_approval(ReviewActor::AgentReviewer, IncompleteCoverage::Refuse).is_ok());
        assert!(admit_rejection(ReviewActor::AgentReviewer, Some("not a product page")).is_ok());
        for actor in [ReviewActor::Human, ReviewActor::System] {
            assert!(admit_approval(actor, ACKNOWLEDGED).is_ok(), "{actor}");
            assert!(admit_rejection(actor, None).is_ok(), "{actor}");
        }
    }

    /// The author agent stages and never decides.
    #[test]
    fn should_refuse_every_verdict_of_an_agent_that_does_not_decide() {
        let actor = ReviewActor::AgentAuthor;
        assert!(matches!(
            admit_approval(actor, IncompleteCoverage::Refuse),
            Err(ReviewRepositoryError::AuthorMayNotDecide)
        ));
        assert!(matches!(
            admit_rejection(actor, Some("not a product page")),
            Err(ReviewRepositoryError::AuthorMayNotDecide)
        ));
    }

    #[test]
    fn should_refuse_an_agent_approval_that_acknowledges_coverage_and_a_rejection_without_notes() {
        assert!(matches!(
            admit_approval(ReviewActor::AgentReviewer, ACKNOWLEDGED),
            Err(ReviewRepositoryError::AgentCoverageAcknowledgement)
        ));
        for notes in [None, Some(""), Some(" \n ")] {
            assert!(
                matches!(
                    admit_rejection(ReviewActor::AgentReviewer, notes),
                    Err(ReviewRepositoryError::MissingRejectionNote)
                ),
                "{notes:?}"
            );
        }
    }

    /// Below the cap the agent decides at once; at it, it waits until enough of its oldest
    /// decisions of the hour leave the hour to get below the cap again.
    #[test]
    fn should_wait_until_enough_agent_decisions_leave_the_hour() {
        let cap = NonZeroU32::new(3).unwrap_or(NonZeroU32::MIN);

        assert_eq!(agent_decision_wait(&[], cap), None);
        assert_eq!(agent_decision_wait(&[10.0, 20.0], cap), None);
        assert_eq!(
            agent_decision_wait(&[10.2, 20.0, 30.0], cap),
            Some(Duration::from_secs(11))
        );
        assert_eq!(
            agent_decision_wait(&[10.0, 20.0, 30.0, 40.0, 50.0], cap),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            agent_decision_wait(&[0.2, 20.0, 30.0], cap),
            Some(Duration::from_secs(1)),
            "a decision about to leave the hour still waits a second"
        );
    }
}
