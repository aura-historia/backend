use super::product_listing_details_batch_reader::find_details_batch;
use super::product_listing_details_reader::SelectedMatch;
use crate::object_id::{PersistedObjectIdError, try_from_uuid};
use application::error::box_error;
use application::pagination::{Cursor, CursoredResult};
use platform_postgres::SqlxTransaction;
use product_listing_service::ports::{
    PersonalizedProductListingDetailsReadModel, ProductListingDetailsBatchReadError,
    ProductListingWatchlistDetailsCursor, ProductListingWatchlistDetailsReadError,
    ProductListingWatchlistDetailsReader, ProductListingWatchlistDetailsReaderFactory,
    ProductListingWatchlistDetailsRequest,
};
use sqlx::PgConnection;
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxProductListingWatchlistDetailsReaderFactory;

struct SqlxProductListingWatchlistDetailsReader<'tx> {
    connection: &'tx mut PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct WatchlistPageRow {
    product_listing_id: uuid::Uuid,
    created: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
#[error("product watchlist page SQL query failed")]
struct WatchlistPageQueryError(#[source] sqlx::Error);

#[derive(Debug, thiserror::Error)]
#[error("product watchlist page row contains an invalid persisted object ID")]
struct WatchlistPageRowMappingError(#[source] PersistedObjectIdError);

impl SqlxProductListingWatchlistDetailsReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ProductListingWatchlistDetailsReaderFactory<SqlxTransaction>
    for SqlxProductListingWatchlistDetailsReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ProductListingWatchlistDetailsReader + 'tx {
        SqlxProductListingWatchlistDetailsReader {
            connection: tx.connection(),
        }
    }
}

#[async_trait::async_trait]
impl ProductListingWatchlistDetailsReader for SqlxProductListingWatchlistDetailsReader<'_> {
    async fn find_for_user(
        &mut self,
        request: &ProductListingWatchlistDetailsRequest,
    ) -> Result<
        CursoredResult<
            PersonalizedProductListingDetailsReadModel,
            ProductListingWatchlistDetailsCursor,
        >,
        ProductListingWatchlistDetailsReadError,
    > {
        let (page, search_after) = self.find_page(request).await?;
        let product_listing_ids = page
            .iter()
            .map(|entry| entry.product_listing_id)
            .collect::<Vec<_>>();
        let mut details = find_details_batch(
            &mut *self.connection,
            request.user_id,
            request.language,
            &product_listing_ids,
            SelectedMatch::Earliest,
        )
        .await
        .map_err(watchlist_read_error)?;

        Ok(CursoredResult {
            items: product_listing_ids
                .iter()
                .filter_map(|product_listing_id| details.remove(product_listing_id))
                .collect(),
            cursor: Cursor {
                size: request.cursor.size,
                search_after,
            },
            total: None,
        })
    }
}

impl SqlxProductListingWatchlistDetailsReader<'_> {
    /// Selects the page from the watchlist alone, so its cost does not grow with the
    /// detail select. Each entry doubles as the cursor position after it.
    async fn find_page(
        &mut self,
        request: &ProductListingWatchlistDetailsRequest,
    ) -> Result<
        (
            Vec<ProductListingWatchlistDetailsCursor>,
            Option<ProductListingWatchlistDetailsCursor>,
        ),
        ProductListingWatchlistDetailsReadError,
    > {
        let page_size = usize::try_from(request.cursor.size).map_err(|source| {
            ProductListingWatchlistDetailsReadError::QueryFailed {
                source: box_error(source),
            }
        })?;
        let query_limit =
            i64::try_from(request.cursor.size.saturating_add(1)).map_err(|source| {
                ProductListingWatchlistDetailsReadError::QueryFailed {
                    source: box_error(source),
                }
            })?;
        let search_after = request.cursor.search_after;
        let mut rows = sqlx::query_as::<_, WatchlistPageRow>(SELECT_WATCHLIST_PAGE)
            .bind(request.user_id.as_uuid())
            .bind(query_limit)
            .bind(search_after.map(|cursor| cursor.watchlist_created))
            .bind(search_after.map(|cursor| cursor.product_listing_id.into_uuid()))
            .fetch_all(&mut *self.connection)
            .await
            .map_err(
                |source| ProductListingWatchlistDetailsReadError::QueryFailed {
                    source: box_error(WatchlistPageQueryError(source)),
                },
            )?;

        let has_more = rows.len() > page_size;
        rows.truncate(page_size);
        let page = rows
            .into_iter()
            .map(|row| {
                Ok(ProductListingWatchlistDetailsCursor {
                    watchlist_created: row.created,
                    product_listing_id: try_from_uuid(row.product_listing_id, "ProductListing ID")
                        .map_err(WatchlistPageRowMappingError)?,
                })
            })
            .collect::<Result<Vec<_>, WatchlistPageRowMappingError>>()
            .map_err(
                |source| ProductListingWatchlistDetailsReadError::InvalidReadModel {
                    source: box_error(source),
                },
            )?;
        let search_after = if has_more { page.last().copied() } else { None };
        Ok((page, search_after))
    }
}

fn watchlist_read_error(
    error: ProductListingDetailsBatchReadError,
) -> ProductListingWatchlistDetailsReadError {
    match error {
        ProductListingDetailsBatchReadError::QueryFailed { source } => {
            ProductListingWatchlistDetailsReadError::QueryFailed { source }
        }
        ProductListingDetailsBatchReadError::InvalidReadModel { source } => {
            ProductListingWatchlistDetailsReadError::InvalidReadModel { source }
        }
    }
}

/// Served by the `(user_id, created DESC, product_listing_id ASC)` watchlist index.
const SELECT_WATCHLIST_PAGE: &str = r#"
    SELECT watchlist.product_listing_id, watchlist.created
    FROM product_listing_watchlist watchlist
    WHERE watchlist.user_id = $1
        AND (
            $3::timestamptz IS NULL
            OR watchlist.created < $3
            OR (watchlist.created = $3 AND watchlist.product_listing_id > $4)
        )
    ORDER BY watchlist.created DESC, watchlist.product_listing_id ASC
    LIMIT $2
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use application::error::static_error;

    #[test]
    fn should_keep_batch_failure_source_and_kind() {
        let query_failed = watchlist_read_error(ProductListingDetailsBatchReadError::QueryFailed {
            source: static_error("database connection lost"),
        });
        let invalid = watchlist_read_error(ProductListingDetailsBatchReadError::InvalidReadModel {
            source: static_error("persisted details are invalid"),
        });

        assert!(matches!(
            query_failed,
            ProductListingWatchlistDetailsReadError::QueryFailed { source }
                if source.to_string() == "database connection lost"
        ));
        assert!(matches!(
            invalid,
            ProductListingWatchlistDetailsReadError::InvalidReadModel { source }
                if source.to_string() == "persisted details are invalid"
        ));
    }
}
