//! Which ListingSources the crawler's latest scope refresh admits, read at raw-capture time.
//!
//! A source leaves the scope when it is withdrawn, deleted or no longer crawled through
//! `WEB_CRAWL`. Pages scraped before the refresh that removed it are still in flight; the raw
//! capture fence asks this scope and discards them instead of submitting them.

use async_trait::async_trait;
use listing_source_core::ListingSourceId;
use sqlx::PgPool;
use std::collections::HashSet;

#[derive(Debug, thiserror::Error)]
#[error("crawler scope could not be read")]
pub struct CrawlScopeError(#[source] pub(crate) sqlx::Error);

#[async_trait]
pub trait CrawlScope: Send + Sync {
    /// The subset of `listing_source_ids` the latest scope refresh admits.
    async fn in_scope(
        &self,
        listing_source_ids: &[ListingSourceId],
    ) -> Result<HashSet<ListingSourceId>, CrawlScopeError>;
}

/// Reads the scope from `listing_sources.in_crawl_scope`, which every refresh sets for exactly the
/// sources it admits with a crawl root. Unlike `crawl_enabled` it ignores a source's label and
/// qualification: a source a reviewer parks is still in the business scope, and its pages already
/// scraped still count.
pub struct PostgresCrawlScope {
    pool: PgPool,
}

impl PostgresCrawlScope {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl CrawlScope for PostgresCrawlScope {
    async fn in_scope(
        &self,
        listing_source_ids: &[ListingSourceId],
    ) -> Result<HashSet<ListingSourceId>, CrawlScopeError> {
        let ids = listing_source_ids
            .iter()
            .map(|id| uuid::Uuid::from(*id))
            .collect::<Vec<_>>();
        let admitted = sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT listing_source_id FROM listing_sources \
             WHERE listing_source_id = ANY($1) AND in_crawl_scope",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(CrawlScopeError)?;
        Ok(listing_source_ids
            .iter()
            .copied()
            .filter(|id| admitted.contains(&uuid::Uuid::from(*id)))
            .collect())
    }
}
