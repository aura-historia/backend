use super::product_listing_details_batch_reader::find_details_batch;
use super::product_listing_details_reader::SelectedMatch;
use crate::object_id::{PersistedObjectIdError, try_from_uuid};
use application::error::box_error;
use application::pagination::{Cursor, CursoredResult};
use platform_postgres::SqlxTransaction;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_service::ports::{
    PersonalizedProductListingDetailsReadModel, ProductListingDetailsBatchReadError,
    ProductListingWatchlistDetailsCursor, ProductListingWatchlistDetailsReadError,
    ProductListingWatchlistDetailsReader, ProductListingWatchlistDetailsReaderFactory,
    ProductListingWatchlistDetailsRequest,
};
use sqlx::PgConnection;
use std::collections::HashMap;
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
        let details = find_details_batch(
            &mut *self.connection,
            request.user_id,
            request.language,
            &product_listing_ids,
            SelectedMatch::Earliest,
        )
        .await
        .map_err(watchlist_read_error)?;

        Ok(CursoredResult {
            items: watched_in_page_order(&product_listing_ids, details),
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

/// Orders the details as the page lists them. The batch reads its own snapshot, so a
/// listing deleted, taken down or unwatched since the page was selected is left out. `watching` means
/// the watchlist row exists in any state. Details without user state stay, so the
/// service rejects them as invalid instead of hiding them.
fn watched_in_page_order(
    page: &[ProductListingId],
    mut details: HashMap<ProductListingId, PersonalizedProductListingDetailsReadModel>,
) -> Vec<PersonalizedProductListingDetailsReadModel> {
    page.iter()
        .filter_map(|product_listing_id| details.remove(product_listing_id))
        .filter(|details| {
            details
                .user_state
                .as_ref()
                .is_none_or(|user_state| user_state.watchlist.watching)
        })
        .collect()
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

/// Served by the `(user_id, created DESC, product_listing_id ASC)` watchlist index. Entries of
/// taken-down listings are hidden, so they neither fill a page nor end it early.
const SELECT_WATCHLIST_PAGE: &str = r#"
    SELECT watchlist.product_listing_id, watchlist.created
    FROM product_listing_watchlist watchlist
    WHERE watchlist.user_id = $1
        AND NOT EXISTS (
            SELECT 1
            FROM product_listings taken_down
            WHERE taken_down.product_listing_id = watchlist.product_listing_id
                AND taken_down.taken_down_at IS NOT NULL
        )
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
    use application::personalized::Personalized;
    use domain_primitives::event_id::EventId;
    use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId, ViewLink};
    use product_listing_core::listing_lifecycle::ListingLifecycle;
    use product_listing_core::product_listing::ProductListingPricing;
    use product_listing_core::product_listing_slug_id::ProductListingSlugId;
    use product_listing_core::source_listing_id::SourceListingId;
    use product_listing_service::listing_text::ListingText;
    use product_listing_service::ports::{
        ListingSourceOperatorSummary, ListingSourceSummary, ProductListingDetailsReadModel,
    };
    use product_listing_service::user_state::{ProductListingUserState, WatchlistUserState};
    use url::Url;

    #[test]
    fn should_keep_page_order_and_leave_out_listings_gone_or_unwatched_since_the_page() {
        let [first, deleted, unwatched, unpersonalized, last] =
            [(); 5].map(|()| ProductListingId::new());
        let mut without_user_state = watched_details(unpersonalized, true);
        without_user_state.user_state = None;
        let details = HashMap::from([
            (last, watched_details(last, true)),
            (unpersonalized, without_user_state),
            (unwatched, watched_details(unwatched, false)),
            (first, watched_details(first, true)),
        ]);

        let items =
            watched_in_page_order(&[first, deleted, unwatched, unpersonalized, last], details);

        assert_eq!(
            vec![first, unpersonalized, last],
            items
                .iter()
                .map(|details| details.item.product_listing_id)
                .collect::<Vec<_>>()
        );
    }

    fn watched_details(
        product_listing_id: ProductListingId,
        watching: bool,
    ) -> PersonalizedProductListingDetailsReadModel {
        let url = Url::parse("https://example.test/listing")
            .unwrap_or_else(|error| panic!("valid test URL: {error}"));
        Personalized {
            item: ProductListingDetailsReadModel {
                product_listing_id,
                product_listing_title_slug_id: ProductListingSlugId::raw("listing-a1b2c3")
                    .unwrap_or_else(|error| panic!("valid test title slug: {error}")),
                event_id: EventId::new(),
                source: ListingSourceSummary {
                    listing_source_id: ListingSourceId::new(),
                    name: ListingSourceName::try_from("Source")
                        .unwrap_or_else(|error| panic!("valid test source name: {error}")),
                    slug_id: ListingSourceSlugId::raw("source")
                        .unwrap_or_else(|error| panic!("valid test source slug: {error}")),
                    operator: ListingSourceOperatorSummary {
                        name: party_core::party_name::PartyName::try_from("Operator")
                            .unwrap_or_else(|error| panic!("valid test operator name: {error}")),
                        partner: false,
                    },
                },
                source_listing_id: SourceListingId::try_from("listing")
                    .unwrap_or_else(|error| panic!("valid test source listing ID: {error}")),
                title: ListingText::select(None, None),
                pricing: ProductListingPricing {
                    price: None,
                    price_estimate_min: None,
                    price_estimate_max: None,
                },
                sale_observation: None,
                availability: None,
                lifecycle: ListingLifecycle::Active,
                url: url.clone(),
                view_link: ViewLink::non_affiliate(url),
                images: Default::default(),
                content_policy: None,
                auction: None,
                lot: None,
                geography: None,
                created: OffsetDateTime::UNIX_EPOCH,
                updated: OffsetDateTime::UNIX_EPOCH,
            },
            user_state: Some(ProductListingUserState {
                watchlist: WatchlistUserState {
                    watching,
                    notifications: watching,
                },
                ..ProductListingUserState::default()
            }),
        }
    }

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
