//! Repository for ListingSource URL patterns and crawl scheduling state.

use crate::spider::classification::listing_rows::{ListingRows, listing_rows_from_persisted};
use crate::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use crate::spider::crawled_root::{CrawlOutcomeWrite, CrawledRoot, FullCrawlCoverage};
use async_trait::async_trait;
use listing_source_core::ListingSourceId;
use sqlx::{FromRow, PgPool, Row};
use strum::IntoEnumIterator;
use thiserror::Error;
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumIter)]
pub enum UrlPatternState {
    Unknown,
    Matched,
    NoPattern,
}

impl UrlPatternState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Matched => "MATCHED",
            Self::NoPattern => "NO_PATTERN",
        }
    }
}

#[derive(Debug, Error)]
#[error("invalid persisted URL-pattern state: {0}")]
struct UrlPatternStateParseError(String);

impl UrlPatternState {
    fn from_persisted(value: String) -> Result<Self, UrlPatternStateParseError> {
        Self::iter()
            .find(|state| state.as_str() == value)
            .ok_or(UrlPatternStateParseError(value))
    }
}

#[derive(Debug, Clone)]
pub struct ListingSourceUrlPatternRecord {
    pub listing_source_id: ListingSourceId,
    pub url_pattern: Option<String>,
    pub url_pattern_exclude: Option<String>,
    /// What the pattern is matched against; `None` without a pattern.
    pub url_pattern_matching: Option<UrlPatternMatching>,
    /// Whether the pattern requires product markup; `false` without a pattern.
    pub url_pattern_requires_product_markup: bool,
    /// The pattern's listing-row rule; `None` without one.
    pub url_pattern_listing_rows: Option<ListingRows>,
    /// The pattern's product page selector; `None` without one.
    pub url_pattern_product_page_selector: Option<String>,
    pub url_pattern_state: UrlPatternState,
    pub last_crawled: Option<OffsetDateTime>,
}

impl FromRow<'_, sqlx::postgres::PgRow> for ListingSourceUrlPatternRecord {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let listing_source_id: uuid::Uuid = row.try_get("listing_source_id")?;
        Ok(Self {
            listing_source_id: ListingSourceId::try_from(listing_source_id)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            url_pattern: row.try_get("url_pattern")?,
            url_pattern_exclude: row.try_get("url_pattern_exclude")?,
            url_pattern_matching: UrlPatternMatching::from_persisted_column(
                row.try_get::<Option<&str>, _>("url_pattern_matching")?,
            )
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            url_pattern_requires_product_markup: row
                .try_get("url_pattern_requires_product_markup")?,
            url_pattern_listing_rows: listing_rows_from_persisted(
                row.try_get("url_pattern_listing_rows")?,
            )
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            url_pattern_product_page_selector: row.try_get("url_pattern_product_page_selector")?,
            url_pattern_state: UrlPatternState::from_persisted(
                row.try_get::<String, _>("url_pattern_state")?,
            )
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            last_crawled: row.try_get("last_crawled")?,
        })
    }
}

#[async_trait]
#[mockall::automock]
pub trait ListingSourceUrlPatternRepository: Send + Sync {
    async fn find_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<ListingSourceUrlPatternRecord>, sqlx::Error>;

    async fn save_pattern(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: Option<&ProductUrlPattern>,
    ) -> Result<(), sqlx::Error>;

    async fn save_no_pattern(&self, listing_source_id: &ListingSourceId)
    -> Result<(), sqlx::Error>;

    /// Records a full crawl of `root` now, while its ListingSource still has that crawl root,
    /// and, when `coverage` is complete, a complete crawl.
    async fn mark_as_crawled(
        &self,
        root: &CrawledRoot,
        coverage: FullCrawlCoverage,
    ) -> Result<CrawlOutcomeWrite, sqlx::Error>;

    async fn increment_listing_source_llm_calls(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
    ) -> Result<(), sqlx::Error>;
}

pub struct ListingSourceUrlPatternRepositoryImpl {
    pool: PgPool,
}

impl ListingSourceUrlPatternRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ListingSourceUrlPatternRepository for ListingSourceUrlPatternRepositoryImpl {
    async fn find_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<ListingSourceUrlPatternRecord>, sqlx::Error> {
        sqlx::query_as::<_, ListingSourceUrlPatternRecord>(
            "SELECT listing_source_id, url_pattern, url_pattern_exclude, url_pattern_matching, \
                    url_pattern_requires_product_markup, url_pattern_listing_rows, \
                    url_pattern_product_page_selector, url_pattern_state, last_crawled \
             FROM listing_sources \
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&self.pool)
        .await
    }

    async fn save_pattern(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: Option<&ProductUrlPattern>,
    ) -> Result<(), sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_sources \
             SET url_pattern = $2, \
                 url_pattern_exclude = $3, \
                 url_pattern_matching = $4, \
                 url_pattern_requires_product_markup = COALESCE($5, FALSE), \
                 url_pattern_listing_rows = $6, \
                 url_pattern_product_page_selector = $7, \
                 url_pattern_state = CASE WHEN $2 IS NULL THEN 'UNKNOWN' ELSE 'MATCHED' END \
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(pattern.map(ProductUrlPattern::include_source))
        .bind(pattern.and_then(ProductUrlPattern::exclude_source))
        .bind(pattern.map(|pattern| pattern.matching().as_str()))
        .bind(pattern.map(ProductUrlPattern::requires_product_markup))
        .bind(
            pattern
                .and_then(ProductUrlPattern::listing_rows)
                .map(sqlx::types::Json),
        )
        .bind(
            pattern
                .and_then(ProductUrlPattern::product_page_selector)
                .map(|selector| selector.as_str()),
        )
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    async fn save_no_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_sources \
             SET url_pattern = NULL, url_pattern_exclude = NULL, url_pattern_matching = NULL, \
                 url_pattern_requires_product_markup = FALSE, url_pattern_listing_rows = NULL, \
                 url_pattern_product_page_selector = NULL, url_pattern_state = 'NO_PATTERN' \
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    async fn mark_as_crawled(
        &self,
        root: &CrawledRoot,
        coverage: FullCrawlCoverage,
    ) -> Result<CrawlOutcomeWrite, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_sources \
             SET last_crawled = NOW(), \
                 last_complete_crawl_at = CASE WHEN $3 THEN NOW() \
                                               ELSE last_complete_crawl_at END \
             WHERE listing_source_id = $1 AND crawl_root_url = $2",
        )
        .bind(root.listing_source_id.as_uuid())
        .bind(&root.crawl_root_url)
        .bind(coverage.is_complete())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() > 0 {
            return Ok(CrawlOutcomeWrite::Recorded);
        }
        let source_exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM listing_sources WHERE listing_source_id = $1)",
        )
        .bind(root.listing_source_id.as_uuid())
        .fetch_one(&self.pool)
        .await?;
        match source_exists {
            true => Ok(CrawlOutcomeWrite::RootMoved),
            false => Err(sqlx::Error::RowNotFound),
        }
    }

    async fn increment_listing_source_llm_calls(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
    ) -> Result<(), sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_sources \
             SET llm_calls_count = llm_calls_count + $2, updated = NOW() \
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(delta)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }
}
