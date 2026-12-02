//! The approval guard's dry run of a URL pattern proposed for a pending URL-pattern review, read
//! without staging it ([`crate::review::url_pattern_proposal`]).

use super::sample_labels::url_pattern_review_crawl_host;
use super::url_pattern_sample::fetch_sample_urls;
use super::verdicts::guarded_url_pattern_checks;
use super::{CrawlerReviewRepository, ReviewRepositoryError, listing_source_id_from_uuid};
use crate::CrawlerReviewId;
use crate::review::model::{
    ARTIFACT_URL_PATTERN, STATUS_PENDING_REVIEW, UrlPatternReviewCandidate,
};
use crate::review::url_pattern_proposal::{
    UrlPatternProposal, UrlPatternProposalChecks, proposal_checks,
};
use serde::Deserialize;
use sqlx::Row;

impl CrawlerReviewRepository {
    /// What the approval guard says about `proposal`, a pattern for the pending
    /// URL-pattern review `review_id` that nobody staged: the checks an agent approval of it would
    /// fail on the review's stored sample and the ListingSource's captured product URLs, and the
    /// sample URLs it decides otherwise than the review's candidate. Changes and fetches nothing.
    pub async fn url_pattern_proposal_checks(
        &self,
        review_id: CrawlerReviewId,
        proposal: &UrlPatternProposal,
    ) -> Result<UrlPatternProposalChecks, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let review = sqlx::query(
            "SELECT status, listing_source_id, artifact_type, candidate_payload \
             FROM crawler_reviews WHERE review_id = $1",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        let artifact_type: String = review.try_get("artifact_type")?;
        if artifact_type != ARTIFACT_URL_PATTERN {
            return Err(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                artifact_type,
            ));
        }
        if review.try_get::<String, _>("status")? != STATUS_PENDING_REVIEW {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }
        let listing_source_id =
            listing_source_id_from_uuid(review.try_get::<uuid::Uuid, _>("listing_source_id")?)?;
        let candidate = UrlPatternReviewCandidate::deserialize(
            &review.try_get::<serde_json::Value, _>("candidate_payload")?,
        )
        .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
        let current = candidate.decision.candidate_pattern().ok().flatten();
        let proposed = UrlPatternReviewCandidate {
            decision: proposal.decision().clone(),
            ..candidate
        };
        let failed_checks = guarded_url_pattern_checks(
            &mut transaction,
            review_id,
            &listing_source_id,
            &proposed,
            self.url_classifier,
        )
        .await?;
        let crawl_host = url_pattern_review_crawl_host(&mut transaction, review_id).await?;
        let sample = fetch_sample_urls(&mut *transaction, review_id).await?;
        transaction.commit().await?;
        Ok(proposal_checks(
            proposal.pattern(),
            current.as_ref(),
            &crawl_host,
            &sample,
            failed_checks,
        ))
    }
}
