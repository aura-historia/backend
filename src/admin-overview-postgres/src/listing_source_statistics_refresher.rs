//! Recalculates the stored per-ListingSource ProductListing statistics that the admin
//! listing-source overview reads, so a dashboard request never counts the whole catalogue.

use crate::row_mapping::{AdminOverviewRowMappingError, count};
use admin_overview_service::{
    ports::{
        AdminListingSourceStatisticsRefreshError, AdminListingSourceStatisticsRefresher,
        AdminListingSourceStatisticsRefresherFactory,
    },
    use_cases::refresh_admin_listing_source_statistics::AdminListingSourceStatisticsRefresh,
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use std::time::Duration;
use time::OffsetDateTime;

/// Scans every listing once, so it is far above the pool's statement default; the hourly
/// `ops backend-cleanup` run that refreshes it allows for it. It is also the transaction's lock
/// timeout, so a refresh can wait for a concurrent one to finish instead of failing.
const REFRESH_TIMEOUT: &str = "480s";

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminListingSourceStatisticsRefresherFactory;

impl SqlxAdminListingSourceStatisticsRefresherFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminListingSourceStatisticsRefresherFactory<SqlxTransaction>
    for SqlxAdminListingSourceStatisticsRefresherFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminListingSourceStatisticsRefresher + 'tx {
        SqlxAdminListingSourceStatisticsRefresher {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminListingSourceStatisticsRefresher<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

const RAISE_TIMEOUTS_SQL: &str =
    "SELECT set_config('statement_timeout', $1, true), set_config('lock_timeout', $1, true)";

// Refreshes serialize on this lock, which readers of either table never wait for: a refresh
// that waited for another one finds its calculation current and stores nothing.
const SERIALIZE_REFRESHES_SQL: &str =
    "LOCK TABLE admin_listing_source_statistics_calculation IN SHARE ROW EXCLUSIVE MODE";

// Compare with the database clock that also wrote `as_of`.
const CALCULATION_CURRENT_SQL: &str = "SELECT EXISTS (SELECT 1 FROM admin_listing_source_statistics_calculation WHERE as_of > clock_timestamp() - make_interval(secs => $1))";

// One statement fixes the snapshot and `as_of`. The aggregate finishes before any row is
// written, so the replaced rows stay locked only for the short write. Upserting the sources
// that have listings and deleting the others touch disjoint rows. Withdrawn listings never
// carry an availability, and the 168-hour window keeps the session time zone out of it.
const REFRESH_SQL: &str = r#"
WITH calculated AS (
    SELECT
        listing_source_id,
        COUNT(*) AS listings,
        COUNT(*) FILTER (WHERE lifecycle = 'ACTIVE') AS active_listings,
        COUNT(*) FILTER (
            WHERE lifecycle = 'ACTIVE'
              AND availability IN ('SOLD_OUT', 'UNAVAILABLE', 'OUT_OF_STOCK')
        ) AS active_sold_or_unavailable_listings,
        COUNT(*) FILTER (
            WHERE created > statement_timestamp() - interval '168 hours'
              AND created <= statement_timestamp()
        ) AS listings_created_last_7_days,
        MAX(created) AS last_listing_created
    FROM product_listings
    GROUP BY listing_source_id
),
stored AS (
    INSERT INTO admin_listing_source_statistics (
        listing_source_id, listings, active_listings, active_sold_or_unavailable_listings,
        listings_created_last_7_days, last_listing_created
    )
    SELECT
        listing_source_id, listings, active_listings, active_sold_or_unavailable_listings,
        listings_created_last_7_days, last_listing_created
    FROM calculated
    ON CONFLICT (listing_source_id) DO UPDATE SET
        listings = EXCLUDED.listings,
        active_listings = EXCLUDED.active_listings,
        active_sold_or_unavailable_listings = EXCLUDED.active_sold_or_unavailable_listings,
        listings_created_last_7_days = EXCLUDED.listings_created_last_7_days,
        last_listing_created = EXCLUDED.last_listing_created
    RETURNING listings
),
removed AS (
    DELETE FROM admin_listing_source_statistics statistics
    WHERE NOT EXISTS (
        SELECT 1 FROM calculated WHERE calculated.listing_source_id = statistics.listing_source_id
    )
),
calculation AS (
    INSERT INTO admin_listing_source_statistics_calculation (as_of)
    VALUES (statement_timestamp())
    ON CONFLICT (singleton) DO UPDATE SET as_of = EXCLUDED.as_of
    RETURNING as_of
)
SELECT
    (SELECT as_of FROM calculation) AS as_of,
    (SELECT COUNT(*) FROM stored)::bigint AS sources,
    (SELECT COALESCE(SUM(listings), 0) FROM stored)::bigint AS listings
"#;

#[derive(Debug, sqlx::FromRow)]
struct RefreshRow {
    as_of: OffsetDateTime,
    sources: i64,
    listings: i64,
}

#[async_trait::async_trait]
impl AdminListingSourceStatisticsRefresher for SqlxAdminListingSourceStatisticsRefresher<'_> {
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<Option<AdminListingSourceStatisticsRefresh>, AdminListingSourceStatisticsRefreshError>
    {
        sqlx::query(RAISE_TIMEOUTS_SQL)
            .bind(REFRESH_TIMEOUT)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        sqlx::query(SERIALIZE_REFRESHES_SQL)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let current: bool = sqlx::query_scalar(CALCULATION_CURRENT_SQL)
            .bind(max_age.as_secs_f64())
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        if current {
            return Ok(None);
        }

        let row = sqlx::query_as::<_, RefreshRow>(REFRESH_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        row.into_refresh().map(Some).map_err(|source| {
            AdminListingSourceStatisticsRefreshError::InvalidReadModel {
                source: box_error(source),
            }
        })
    }
}

impl RefreshRow {
    fn into_refresh(
        self,
    ) -> Result<AdminListingSourceStatisticsRefresh, AdminOverviewRowMappingError> {
        Ok(AdminListingSourceStatisticsRefresh {
            as_of: self.as_of,
            sources: count("refreshed_sources", self.sources)?,
            listings: count("refreshed_listings", self.listings)?,
        })
    }
}

fn temporary(source: sqlx::Error) -> AdminListingSourceStatisticsRefreshError {
    AdminListingSourceStatisticsRefreshError::TemporarilyUnavailable {
        source: box_error(source),
    }
}
