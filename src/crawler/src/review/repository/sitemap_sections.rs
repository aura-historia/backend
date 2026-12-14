//! The sitemap sections a crawl that waits on a pending URL-pattern review records on it: evidence
//! for the pattern's authors of how the shop's sitemaps group its pages, which changes no candidate
//! and no classification. The contract is in `docs/crawler/extraction-and-review.md`
//! (URL-pattern sample evidence).

use super::{CrawlerReviewRepository, ReviewRepositoryError};
use crate::CrawlerReviewId;
use crate::review::model::{
    ARTIFACT_URL_PATTERN, SITEMAP_SECTIONS_KEY, STATUS_PENDING_REVIEW, SitemapSection,
};

impl CrawlerReviewRepository {
    /// Records `sections` on the review `review_id` while it is a pending URL-pattern review,
    /// replacing the sections an earlier crawl recorded, and answers whether it recorded them. A
    /// review decided meanwhile, or of another artifact, keeps its validation summary.
    pub async fn record_sitemap_sections(
        &self,
        review_id: CrawlerReviewId,
        sections: &[SitemapSection],
    ) -> Result<bool, ReviewRepositoryError> {
        let recorded = sqlx::query(
            "UPDATE crawler_reviews \
             SET validation_summary = \
                 CASE jsonb_typeof(validation_summary) \
                     WHEN 'object' THEN validation_summary \
                     ELSE jsonb_build_object('summary', validation_summary) \
                 END \
                 || jsonb_build_object($2::text, $3::jsonb) \
             WHERE review_id = $1 AND artifact_type = $4 AND status = $5",
        )
        .bind(review_id.as_uuid())
        .bind(SITEMAP_SECTIONS_KEY)
        .bind(serde_json::to_value(sections)?)
        .bind(ARTIFACT_URL_PATTERN)
        .bind(STATUS_PENDING_REVIEW)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(recorded > 0)
    }
}
