use super::SqlxSearchFilterReader;
use crate::mapping::{MATCH_COLUMNS, MatchRow};
use application::error::box_error;
use application::pagination::{Cursor, CursoredResult};
use domain_primitives::sort::SortOrder;
use search_filter_service::ports::{
    SearchFilterMatchCursor, SearchFilterMatchListItem, SearchFilterMatchListQuery,
    SearchFilterMatchReadError, SearchFilterMatchReader,
};
use sqlx::{PgPool, Postgres, QueryBuilder};

#[async_trait::async_trait]
impl SearchFilterMatchReader for SqlxSearchFilterReader {
    async fn list_for_owned_filter(
        &self,
        query: &SearchFilterMatchListQuery,
    ) -> Result<
        Option<CursoredResult<SearchFilterMatchListItem, SearchFilterMatchCursor>>,
        SearchFilterMatchReadError,
    > {
        let filter_id = query.search_filter_id.into_uuid();
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM search_filters WHERE user_search_filter_id=$1 AND user_id=$2)",
        )
        .bind(filter_id)
        .bind(query.user_id.into_uuid())
        .fetch_one(&self.pool)
        .await
        .map_err(|source| SearchFilterMatchReadError::ReadFailed {
            source: box_error(source),
        })?;
        if !owned {
            return Ok(None);
        }

        let cursor = query.cursor.unwrap_or_default();
        let mut rows = match_rows(
            &self.pool,
            filter_id,
            cursor.search_after,
            cursor.size.saturating_add(1),
            query.order,
        )
        .await?;
        let has_more = rows.len()
            > usize::try_from(cursor.size).map_err(|source| {
                SearchFilterMatchReadError::ReadFailed {
                    source: box_error(source),
                }
            })?;
        if has_more {
            rows.pop();
        }
        let items = rows
            .into_iter()
            .map(|row| {
                let view = search_filter_service::ports::SearchFilterMatchView::try_from(row)
                    .map_err(|source| SearchFilterMatchReadError::InvalidPersistedState {
                        source: box_error(source),
                    })?;
                Ok(SearchFilterMatchListItem {
                    shipping_match_valuation: view.shipping_match_valuation,
                    product_listing_id: view.product_listing_id,
                    created: view.created,
                })
            })
            .collect::<Result<Vec<_>, SearchFilterMatchReadError>>()?;
        let search_after = has_more
            .then(|| {
                items.last().map(|item| SearchFilterMatchCursor {
                    created: item.created,
                    product_listing_id: item.product_listing_id,
                })
            })
            .flatten();

        Ok(Some(CursoredResult {
            items,
            cursor: Cursor {
                size: cursor.size,
                search_after,
            },
            total: None,
        }))
    }
}

/// Matches of taken-down listings are hidden (docs/product-listing.md#takedown), so they neither
/// fill a page nor end it early.
const EXCEPT_TAKEN_DOWN_LISTINGS: &str = " AND NOT EXISTS (SELECT 1 FROM product_listings taken_down WHERE taken_down.product_listing_id=search_filter_matches.product_listing_id AND taken_down.taken_down_at IS NOT NULL)";

async fn match_rows(
    pool: &PgPool,
    filter_id: uuid::Uuid,
    after: Option<SearchFilterMatchCursor>,
    size: u64,
    order: SortOrder,
) -> Result<Vec<MatchRow>, SearchFilterMatchReadError> {
    let mut query_builder = QueryBuilder::<Postgres>::new("SELECT ");
    query_builder
        .push(MATCH_COLUMNS)
        .push(" FROM search_filter_matches WHERE user_search_filter_id=$1")
        .push(EXCEPT_TAKEN_DOWN_LISTINGS);
    query_builder.push(match (order, after.is_some()) {
        (SortOrder::Asc, true) => {
            " AND (created>$2 OR (created=$2 AND product_listing_id>$3)) ORDER BY created ASC, product_listing_id ASC LIMIT $4"
        }
        (SortOrder::Asc, false) => " ORDER BY created ASC, product_listing_id ASC LIMIT $2",
        (SortOrder::Desc, true) => {
            " AND (created<$2 OR (created=$2 AND product_listing_id>$3)) ORDER BY created DESC, product_listing_id ASC LIMIT $4"
        }
        (SortOrder::Desc, false) => " ORDER BY created DESC, product_listing_id ASC LIMIT $2",
    });
    let mut query = query_builder.build_query_as::<MatchRow>().bind(filter_id);
    if let Some(after) = after {
        query = query
            .bind(after.created)
            .bind(after.product_listing_id.into_uuid());
    }
    query
        .bind(
            i64::try_from(size).map_err(|source| SearchFilterMatchReadError::ReadFailed {
                source: box_error(source),
            })?,
        )
        .fetch_all(pool)
        .await
        .map_err(|source| SearchFilterMatchReadError::ReadFailed {
            source: box_error(source),
        })
}
