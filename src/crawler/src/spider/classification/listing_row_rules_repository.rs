//! Reads the listing-row rules of the ListingSources' approved URL patterns
//! (`docs/crawler/extraction-and-review.md#listing-rows`).

use crate::network::policy::canonical_crawl_host;
use crate::spider::classification::listing_rows::{
    ListingRowRules, ListingRows, listing_rows_from_persisted,
};
use async_trait::async_trait;
use sqlx::PgPool;

pub struct ListingRowRulesRepositoryImpl {
    pool: PgPool,
}

impl ListingRowRulesRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("ListingSources crawled on {host} store different listing-row rules")]
struct ConflictingListingRowRules {
    host: String,
}

#[async_trait]
impl ListingRowRules for ListingRowRulesRepositoryImpl {
    async fn listing_rows_on(
        &self,
        host: &str,
    ) -> Result<Option<ListingRows>, application::error::BoxError> {
        let host = canonical_crawl_host(host);
        let stored: Vec<Option<serde_json::Value>> = sqlx::query_scalar(
            "SELECT url_pattern_listing_rows FROM listing_sources \
             WHERE crawl_host = $1 \
               AND crawl_enabled \
               AND url_pattern_state = 'MATCHED' \
               AND url_pattern_listing_rows IS NOT NULL",
        )
        .bind(&host)
        .fetch_all(&self.pool)
        .await?;
        let mut rules = stored
            .into_iter()
            .map(listing_rows_from_persisted)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten();
        let Some(rule) = rules.next() else {
            return Ok(None);
        };
        // Two sources on one host that read its rows differently leave no item URL with one
        // meaning, so neither rule serves it.
        if rules.any(|other| other != rule) {
            return Err(Box::new(ConflictingListingRowRules { host }));
        }
        Ok(Some(rule))
    }
}
