//! ListingSource ingestion-method counts for the admin overviews, read live and exact.

use crate::row_mapping::{AdminOverviewRowMappingError, count};
use admin_overview_service::{
    ports::AdminOverviewReadError,
    use_cases::get_admin_overview::{
        AdminOverviewListingSourceMethodAssignmentCounts, AdminOverviewListingSources,
    },
};
use application::error::box_error;

// A source may have several ingestion methods, so the assignments count source-method rows.
const LISTING_SOURCE_INGESTION_COUNTS_SQL: &str = r#"
WITH
listing_source_counts AS (
    SELECT
        COUNT(*)::bigint AS listing_sources_total,
        COUNT(*) FILTER (
            WHERE NOT EXISTS (
                SELECT 1
                FROM listing_source_ingestion_methods methods
                WHERE methods.listing_source_id = sources.listing_source_id
            )
        )::bigint AS listing_sources_without_ingestion_method
    FROM listing_sources sources
),
listing_source_method_counts AS (
    SELECT
        COUNT(*) FILTER (WHERE ingestion_method = 'WEB_CRAWL')::bigint AS listing_source_web_crawl_assignments,
        COUNT(*) FILTER (WHERE ingestion_method = 'SHOPIFY')::bigint AS listing_source_shopify_assignments,
        COUNT(*) FILTER (WHERE ingestion_method = 'WOOCOMMERCE')::bigint AS listing_source_woocommerce_assignments,
        COUNT(*) FILTER (WHERE ingestion_method = 'PARTNER_API')::bigint AS listing_source_partner_api_assignments
    FROM listing_source_ingestion_methods
)
SELECT *
FROM listing_source_counts
CROSS JOIN listing_source_method_counts
"#;

#[derive(Debug, sqlx::FromRow)]
struct ListingSourceIngestionCountsRow {
    listing_sources_total: i64,
    listing_sources_without_ingestion_method: i64,
    listing_source_web_crawl_assignments: i64,
    listing_source_shopify_assignments: i64,
    listing_source_woocommerce_assignments: i64,
    listing_source_partner_api_assignments: i64,
}

pub(crate) async fn read_listing_source_ingestion_counts(
    connection: &mut sqlx::PgConnection,
) -> Result<AdminOverviewListingSources, AdminOverviewReadError> {
    let row =
        sqlx::query_as::<_, ListingSourceIngestionCountsRow>(LISTING_SOURCE_INGESTION_COUNTS_SQL)
            .fetch_one(&mut *connection)
            .await
            .map_err(|source| AdminOverviewReadError::TemporarilyUnavailable {
                source: box_error(source),
            })?;
    AdminOverviewListingSources::try_from(row).map_err(|source| {
        AdminOverviewReadError::InvalidReadModel {
            source: box_error(source),
        }
    })
}

impl TryFrom<ListingSourceIngestionCountsRow> for AdminOverviewListingSources {
    type Error = AdminOverviewRowMappingError;

    fn try_from(row: ListingSourceIngestionCountsRow) -> Result<Self, Self::Error> {
        Ok(Self {
            total: count("listing_sources_total", row.listing_sources_total)?,
            without_ingestion_method: count(
                "listing_sources_without_ingestion_method",
                row.listing_sources_without_ingestion_method,
            )?,
            method_assignments: AdminOverviewListingSourceMethodAssignmentCounts {
                web_crawl: count(
                    "listing_source_web_crawl_assignments",
                    row.listing_source_web_crawl_assignments,
                )?,
                shopify: count(
                    "listing_source_shopify_assignments",
                    row.listing_source_shopify_assignments,
                )?,
                woocommerce: count(
                    "listing_source_woocommerce_assignments",
                    row.listing_source_woocommerce_assignments,
                )?,
                partner_api: count(
                    "listing_source_partner_api_assignments",
                    row.listing_source_partner_api_assignments,
                )?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_negative_persisted_ingestion_count() {
        let result = AdminOverviewListingSources::try_from(ListingSourceIngestionCountsRow {
            listing_sources_total: 1,
            listing_sources_without_ingestion_method: 0,
            listing_source_web_crawl_assignments: -1,
            listing_source_shopify_assignments: 0,
            listing_source_woocommerce_assignments: 0,
            listing_source_partner_api_assignments: 0,
        });

        assert!(matches!(
            result,
            Err(AdminOverviewRowMappingError::Count {
                field: "listing_source_web_crawl_assignments",
                ..
            })
        ));
    }
}
