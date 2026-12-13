//! An operator's confirmation that a ListingSource's removals are a real bulk clearance, which
//! the scraper's mass-removal guard honours until it ends, and its revocation
//! (`docs/crawler/scheduling-and-retries.md`, mass-removal guard).

use super::review_log::{ReviewLogEntry, log_committed_source};
use super::{CrawlerReviewRepository, ReviewRepositoryError};
use crate::review::model::ReviewActor;
use crate::scraper::candidate_service::rearm_held_removals;
use crate::scraper::removal_guard::MassRemovalConfirmationHours;
use listing_source_core::ListingSourceId;
use serde::Serialize;
use time::OffsetDateTime;

/// A stored confirmation as `POST /api/listing-sources/{id}/mass-removal-confirmation` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MassRemovalConfirmation {
    #[serde(with = "time::serde::rfc3339")]
    pub mass_removal_confirmed_until: OffsetDateTime,
    pub mass_removal_confirmed_by: ReviewActor,
    /// The source's `MassRemovalHeld` URLs the confirmation made due at once.
    pub rearmed_held_urls: u64,
}

impl CrawlerReviewRepository {
    /// Confirms the ListingSource's mass removal for `hours` from now, replacing any earlier
    /// confirmation, and makes its held removals due at once so the next batches capture them
    /// instead of waiting for their scrape interval. The confirmation ends the source's episode of
    /// holds and lifts a veto on the scraper's own confirmation: the source's next mass removal
    /// starts afresh.
    pub async fn confirm_mass_removal(
        &self,
        listing_source_id: &ListingSourceId,
        actor: ReviewActor,
        hours: MassRemovalConfirmationHours,
    ) -> Result<MassRemovalConfirmation, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let confirmed_until = sqlx::query_scalar::<_, OffsetDateTime>(
            "UPDATE listing_sources \
             SET mass_removal_confirmed_until = NOW() + make_interval(hours => $2), \
                 mass_removal_confirmed_by = $3, \
                 mass_removal_held_since = NULL, mass_removal_last_held = NULL, \
                 mass_removal_live_pages = NULL, \
                 mass_removal_self_confirmation_vetoed = FALSE, \
                 updated = NOW() \
             WHERE listing_source_id = $1 \
             RETURNING mass_removal_confirmed_until",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(i32::try_from(hours.get()).unwrap_or(i32::MAX))
        .bind(actor.as_str())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::ListingSourceNotFound(
            *listing_source_id,
        ))?;
        let rearmed_held_urls = rearm_held_removals(&mut *transaction, listing_source_id).await?;
        transaction.commit().await?;
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::mass_removal_confirmed(
                actor,
                hours.get(),
                confirmed_until,
                rearmed_held_urls,
            ),
        )
        .await;
        Ok(MassRemovalConfirmation {
            mass_removal_confirmed_until: confirmed_until,
            mass_removal_confirmed_by: actor,
            rearmed_held_urls,
        })
    }

    /// Revokes the ListingSource's confirmation, so the guard holds its removals again from the
    /// next batch, and vetoes the scraper's own confirmation of its mass removals until an
    /// operator confirms one: an operator who revokes, the scraper's confirmation included, takes
    /// the source's mass removals into their own hands. The source's episode of holds ends.
    /// Revoking a source without a confirmation vetoes all the same and succeeds.
    pub async fn revoke_mass_removal_confirmation(
        &self,
        listing_source_id: &ListingSourceId,
        actor: ReviewActor,
    ) -> Result<(), ReviewRepositoryError> {
        sqlx::query_scalar::<_, bool>(
            "UPDATE listing_sources \
             SET mass_removal_confirmed_until = NULL, mass_removal_confirmed_by = NULL, \
                 mass_removal_held_since = NULL, mass_removal_last_held = NULL, \
                 mass_removal_live_pages = NULL, \
                 mass_removal_self_confirmation_vetoed = TRUE, \
                 updated = NOW() \
             WHERE listing_source_id = $1 \
             RETURNING TRUE",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ReviewRepositoryError::ListingSourceNotFound(
            *listing_source_id,
        ))?;
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::mass_removal_revoked(actor),
        )
        .await;
        Ok(())
    }
}
