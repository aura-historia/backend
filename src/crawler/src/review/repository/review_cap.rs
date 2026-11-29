//! The per-source daily cap on `manual_schema_required` reviews in `agent` mode: a ListingSource
//! whose pages fail its schemas one after another, as in a loop of non-product, empty or placeholder
//! pages the other guards do not catch, opens a review for each, and each costs agent runs. When
//! the crawler opens the review that brings the source's count within [`REVIEW_CAP_WINDOW_HOURS`]
//! to the cap, it parks the source in the same transaction, as the agents park one, so the
//! pending reviews leave the agents' queue and no further page opens one until the park expires.
//! The contract is in `docs/crawler/extraction-and-review.md` (review cap).

use super::ReviewRepositoryError;
use super::source_label::{StoredLabel, store_label};
use crate::review::model::{
    ParkSchedule, ReviewActor, SourceLabel, SourceLabelNote, SourceLabelRequest,
};
use crate::scraper::scraper_service::extraction::manual_schema_review::MANUAL_SCHEMA_REASON;
use listing_source_core::ListingSourceId;
use std::num::NonZeroU32;

/// The window, in hours, in which the cap counts a ListingSource's opened reviews.
pub(super) const REVIEW_CAP_WINDOW_HOURS: i32 = 24;

/// A ListingSource the cap parked: how many reviews it opened within the window, and the park.
pub(super) struct ReviewCapPark {
    pub(super) opened: u32,
    pub(super) stored: StoredLabel,
    pub(super) request: SourceLabelRequest,
}

/// Parks `listing_source_id` as the crawler when the `manual_schema_required` reviews it opened
/// within [`REVIEW_CAP_WINDOW_HOURS`], the one `transaction` just opened included, reached `cap`;
/// `None` while they did not. The label is `AGENTS_UNRESOLVED` on `park`'s schedule, with a note
/// naming the count and what to look for.
pub(super) async fn park_at_review_cap(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    cap: NonZeroU32,
    park: ParkSchedule,
) -> Result<Option<ReviewCapPark>, ReviewRepositoryError> {
    let opened = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM crawler_reviews \
         WHERE listing_source_id = $1 AND artifact_type = 'PRODUCT_SCHEMA' AND reason = $2 \
           AND created > NOW() - make_interval(hours => $3)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(MANUAL_SCHEMA_REASON)
    .bind(REVIEW_CAP_WINDOW_HOURS)
    .fetch_one(&mut **transaction)
    .await?;
    let opened = u32::try_from(opened).unwrap_or(u32::MAX);
    if opened < cap.get() {
        return Ok(None);
    }
    let request = cap_park_request(opened)?;
    let stored = store_label(
        transaction,
        listing_source_id,
        ReviewActor::System,
        &request,
        park,
    )
    .await?;
    Ok(Some(ReviewCapPark {
        opened,
        stored,
        request,
    }))
}

/// The park label the cap sets after `opened` reviews.
fn cap_park_request(opened: u32) -> Result<SourceLabelRequest, ReviewRepositoryError> {
    let note = SourceLabelNote::try_from(format!(
        "The crawler opened {opened} manual product-schema reviews of this source within \
         {REVIEW_CAP_WINDOW_HOURS} hours, a loop of pages that fail its schemas: non-product, \
         empty or placeholder pages its URL pattern takes, or a template the schemas miss. Its \
         pending reviews show the pages; narrow the URL pattern, fix the schemas or label the \
         source before it is crawled again."
    ))
    .map_err(ReviewRepositoryError::InvalidSourceLabel)?;
    SourceLabelRequest::new(SourceLabel::AgentsUnresolved, Some(note))
        .map_err(ReviewRepositoryError::InvalidSourceLabel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_park_with_an_expiring_label_whose_note_names_the_loop() {
        let request = cap_park_request(10).unwrap_or_else(|error| panic!("{error}"));

        assert!(request.label().expires_when_agent_set());
        let note = request
            .note()
            .map(SourceLabelNote::as_str)
            .unwrap_or_default();
        assert!(
            note.contains("opened 10 manual product-schema reviews"),
            "{note}"
        );
    }
}
