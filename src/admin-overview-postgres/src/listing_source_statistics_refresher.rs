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
use uuid::Uuid;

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

// A read-only statement, so PostgreSQL may scan the listings with parallel workers; a statement
// that also writes never runs in parallel. It fixes the snapshot and `as_of`, and returns one
// array element per source with listings: the arrays of one aggregate share their order.
// Withdrawn listings never carry an availability, and the 168-hour window keeps the session
// time zone out of it.
const CALCULATE_SQL: &str = r#"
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
)
SELECT
    statement_timestamp() AS as_of,
    COALESCE(array_agg(listing_source_id), '{}') AS listing_source_ids,
    COALESCE(array_agg(listings), '{}') AS listings,
    COALESCE(array_agg(active_listings), '{}') AS active_listings,
    COALESCE(array_agg(active_sold_or_unavailable_listings), '{}') AS active_sold_or_unavailable_listings,
    COALESCE(array_agg(listings_created_last_7_days), '{}') AS listings_created_last_7_days,
    COALESCE(array_agg(last_listing_created), '{}') AS last_listing_created
FROM calculated
"#;

// Replaces the stored rows with the calculation, one small row per source. Upserting the
// sources that have listings and deleting the others touch disjoint rows. A source deleted
// since the calculation has no listings, so it has no element; the constraints reject
// inconsistent counts.
const STORE_SQL: &str = r#"
WITH calculated AS (
    SELECT *
    FROM unnest($2::uuid[], $3::bigint[], $4::bigint[], $5::bigint[], $6::bigint[], $7::timestamptz[])
        AS calculated (
            listing_source_id, listings, active_listings, active_sold_or_unavailable_listings,
            listings_created_last_7_days, last_listing_created
        )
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
),
removed AS (
    DELETE FROM admin_listing_source_statistics statistics
    WHERE NOT EXISTS (
        SELECT 1 FROM calculated WHERE calculated.listing_source_id = statistics.listing_source_id
    )
)
INSERT INTO admin_listing_source_statistics_calculation (as_of)
VALUES ($1)
ON CONFLICT (singleton) DO UPDATE SET as_of = EXCLUDED.as_of
"#;

/// The per-source columns of a calculation; element `i` of each describes the same source.
#[derive(Debug, sqlx::FromRow)]
struct CalculationRow {
    as_of: OffsetDateTime,
    listing_source_ids: Vec<Uuid>,
    listings: Vec<i64>,
    active_listings: Vec<i64>,
    active_sold_or_unavailable_listings: Vec<i64>,
    listings_created_last_7_days: Vec<i64>,
    last_listing_created: Vec<OffsetDateTime>,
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

        let calculation = sqlx::query_as::<_, CalculationRow>(CALCULATE_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let refresh = calculation.refresh().map_err(|source| {
            AdminListingSourceStatisticsRefreshError::InvalidReadModel {
                source: box_error(source),
            }
        })?;
        sqlx::query(STORE_SQL)
            .bind(calculation.as_of)
            .bind(calculation.listing_source_ids)
            .bind(calculation.listings)
            .bind(calculation.active_listings)
            .bind(calculation.active_sold_or_unavailable_listings)
            .bind(calculation.listings_created_last_7_days)
            .bind(calculation.last_listing_created)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        Ok(Some(refresh))
    }
}

impl CalculationRow {
    /// What the calculation covers; its columns must describe the same sources.
    fn refresh(&self) -> Result<AdminListingSourceStatisticsRefresh, AdminOverviewRowMappingError> {
        let sources = self.listing_source_ids.len();
        if [
            self.listings.len(),
            self.active_listings.len(),
            self.active_sold_or_unavailable_listings.len(),
            self.listings_created_last_7_days.len(),
            self.last_listing_created.len(),
        ]
        .iter()
        .any(|&len| len != sources)
        {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "listing_source_statistics_calculation",
                reason: "per-source columns differ in length",
            });
        }
        let mut listings = 0;
        for &source_listings in &self.listings {
            listings += count("calculated_listings", source_listings)?;
        }
        Ok(AdminListingSourceStatisticsRefresh {
            as_of: self.as_of,
            sources: sources as u64,
            listings,
        })
    }
}

fn temporary(source: sqlx::Error) -> AdminListingSourceStatisticsRefreshError {
    AdminListingSourceStatisticsRefreshError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn calculation(listings: Vec<i64>) -> CalculationRow {
        let sources = listings.len();
        CalculationRow {
            as_of: datetime!(2026-11-29 06:00 UTC),
            listing_source_ids: (0..sources).map(|_| Uuid::now_v7()).collect(),
            active_listings: vec![0; sources],
            active_sold_or_unavailable_listings: vec![0; sources],
            listings_created_last_7_days: vec![0; sources],
            last_listing_created: vec![datetime!(2026-11-01 00:00 UTC); sources],
            listings,
        }
    }

    #[test]
    fn should_report_the_sources_and_listings_a_calculation_covers() {
        let refresh = calculation(vec![3, 4])
            .refresh()
            .unwrap_or_else(|error| panic!("refresh mapping failed: {error}"));

        assert_eq!((2, 7), (refresh.sources, refresh.listings));
    }

    #[test]
    fn should_reject_a_calculation_whose_columns_do_not_line_up() {
        let mut misaligned = calculation(vec![3, 4]);
        misaligned.active_listings.pop();

        assert!(misaligned.refresh().is_err());
        assert!(calculation(vec![-1]).refresh().is_err());
    }
}
