use super::product_listing_details_reader::{
    ProductListingDetailsRow, SelectedMatch, product_details_select,
};
use application::error::box_error;
use localization::Language;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_service::ports::{
    PersonalizedProductListingDetailsReadModel, ProductListingDetailsBatchReadError,
    ProductListingDetailsBatchReadRequest, ProductListingDetailsBatchReader,
};
use sqlx::{PgExecutor, PgPool, Postgres, QueryBuilder};
use std::collections::HashMap;
use user_core::user_id::UserId;

#[derive(Debug, Clone)]
pub struct SqlxProductListingDetailsBatchReader {
    pool: PgPool,
}

impl SqlxProductListingDetailsBatchReader {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("product details batch SQL query failed")]
struct ProductListingDetailsBatchQuerySqlxError(#[source] sqlx::Error);

#[derive(Debug, thiserror::Error)]
#[error("product details batch row could not map to the read model")]
struct ProductListingDetailsBatchReadModelMappingError {
    #[source]
    source: super::product_listing_details_reader::ProductListingDetailsRowMappingError,
}

impl From<ProductListingDetailsBatchQuerySqlxError> for ProductListingDetailsBatchReadError {
    fn from(source: ProductListingDetailsBatchQuerySqlxError) -> Self {
        Self::QueryFailed {
            source: box_error(source),
        }
    }
}

impl From<ProductListingDetailsBatchReadModelMappingError> for ProductListingDetailsBatchReadError {
    fn from(source: ProductListingDetailsBatchReadModelMappingError) -> Self {
        Self::InvalidReadModel {
            source: box_error(source),
        }
    }
}

#[async_trait::async_trait]
impl ProductListingDetailsBatchReader for SqlxProductListingDetailsBatchReader {
    async fn find_for_user(
        &self,
        request: &ProductListingDetailsBatchReadRequest,
    ) -> Result<
        HashMap<ProductListingId, PersonalizedProductListingDetailsReadModel>,
        ProductListingDetailsBatchReadError,
    > {
        find_details_batch(
            &self.pool,
            request.user_id,
            request.language,
            &request.product_listing_ids,
            SelectedMatch::OfSearchFilter(request.search_filter_id),
        )
        .await
    }
}

/// Loads the personalized details of the requested listings in one statement, keyed by
/// listing ID. A listing that no longer exists or is taken down is absent from the result.
pub(super) async fn find_details_batch<'e>(
    executor: impl PgExecutor<'e>,
    user_id: UserId,
    language: Language,
    product_listing_ids: &[ProductListingId],
    selected_match: SelectedMatch,
) -> Result<
    HashMap<ProductListingId, PersonalizedProductListingDetailsReadModel>,
    ProductListingDetailsBatchReadError,
> {
    if product_listing_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let product_listing_ids = product_listing_ids
        .iter()
        .copied()
        .map(|id| id.into_uuid())
        .collect::<Vec<_>>();
    let mut query =
        QueryBuilder::<Postgres>::new(product_details_select(REQUESTED_NOTIFICATION_STATES));
    query.push(" AND p.product_listing_id = ANY($4)");
    let rows = query
        .build_query_as::<ProductListingDetailsRow>()
        .bind(language.as_str())
        .bind(user_id.as_uuid())
        .bind(selected_match.search_filter_id())
        .bind(product_listing_ids)
        .fetch_all(executor)
        .await
        .map_err(ProductListingDetailsBatchQuerySqlxError)?;

    rows.into_iter()
        .map(|row| {
            let details = PersonalizedProductListingDetailsReadModel::try_from(row)
                .map_err(|source| ProductListingDetailsBatchReadModelMappingError { source })?;
            Ok((details.item.product_listing_id, details))
        })
        .collect()
}

/// Unseen notifications of the requested listings (`$4`) only, so the batch does not
/// aggregate every unseen notification the user has.
const REQUESTED_NOTIFICATION_STATES: &str = r#"
    requested_products AS (
        SELECT DISTINCT requested.product_listing_id
        FROM UNNEST($4::uuid[]) AS requested(product_listing_id)
    ),
    notification_states AS (
        SELECT
            notification.product_listing_id,
            array_agg(
                notification.notification_id
                ORDER BY notification.created DESC, notification.notification_id DESC
            ) AS unseen_notification_ids
        FROM notifications notification
        JOIN requested_products requested
            ON requested.product_listing_id = notification.product_listing_id
        WHERE notification.user_id = $2
            AND notification.seen = false
        GROUP BY notification.product_listing_id
    )
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_preserve_sqlx_query_source() {
        let error: ProductListingDetailsBatchReadError =
            ProductListingDetailsBatchQuerySqlxError(sqlx::Error::RowNotFound).into();

        let ProductListingDetailsBatchReadError::QueryFailed { source } = error else {
            panic!("expected batch query failure");
        };
        assert!(
            source
                .downcast_ref::<ProductListingDetailsBatchQuerySqlxError>()
                .is_some()
        );
        assert!(source.source().is_some());
    }

    #[test]
    fn should_map_read_model_failure_without_exposing_row() {
        let error: ProductListingDetailsBatchReadError =
            ProductListingDetailsBatchReadModelMappingError {
                source: crate::readers::product_listing_details_reader::ProductListingDetailsRowMappingError::InvalidValue(
                    crate::readers::listing_row_values::InvalidListingRowValue::rejected(
                        "lifecycle",
                        "unknown lifecycle code",
                    ),
                ),
            }
            .into();

        let ProductListingDetailsBatchReadError::InvalidReadModel { source } = error else {
            panic!("expected invalid batch read model");
        };
        assert!(
            source
                .downcast_ref::<ProductListingDetailsBatchReadModelMappingError>()
                .is_some()
        );
    }
}
