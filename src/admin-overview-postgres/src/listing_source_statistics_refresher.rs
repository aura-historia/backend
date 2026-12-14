//! Recalculates the stored per-ListingSource ProductListing statistics that the admin
//! listing-source overview reads, so a dashboard request never counts the whole catalogue.
//!
//! The calculation never aggregates every listing either: presence, the newest listing and the
//! listings created in the last 168 hours are looked up per source along the source's indexes,
//! so they stay exact at a cost that grows with the sources and the window. The listings per
//! source are counted in [`LISTINGS_PER_SOURCE_SAMPLE`] and scaled up by its inverse sampling
//! fraction, which keeps the mean unbiased but leaves sources with few listings often at zero.

use crate::{
    listing_sample::{ListingSample, SAMPLE_SEED, measurement_code},
    row_mapping::{AdminOverviewRowMappingError, count},
    stored_calculation::StoredCalculation,
};
use admin_overview_service::{
    ports::{
        AdminListingSourceStatisticsRefreshError, AdminListingSourceStatisticsRefresher,
        AdminListingSourceStatisticsRefresherFactory,
    },
    use_cases::{
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        refresh_admin_listing_source_statistics::AdminListingSourceStatisticsRefresh,
    },
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use std::time::Duration;
use time::OffsetDateTime;
use uuid::Uuid;

/// Far above the pool's statement default for the one-off sample read; the hourly
/// `ops backend-cleanup` run that refreshes it allows for it. It is also the transaction's lock
/// timeout, so a refresh can wait for a concurrent one to finish instead of failing.
const STORED_CALCULATION: StoredCalculation = StoredCalculation {
    timeout: "480s",
    // Readers of either table never wait for this lock.
    serialize_refreshes_sql: "LOCK TABLE admin_listing_source_statistics_calculation IN SHARE ROW EXCLUSIVE MODE",
    current_sql: "SELECT EXISTS (SELECT 1 FROM admin_listing_source_statistics_calculation WHERE as_of > clock_timestamp() - make_interval(secs => $1))",
};

/// Large enough that a source with a few hundred listings rarely estimates zero, small enough
/// to read in seconds whatever the catalogue's size.
const LISTINGS_PER_SOURCE_SAMPLE: ListingSample = ListingSample {
    exact_below: 200_000.0,
    target_listings: 100_000.0,
};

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

// A read-only statement that fixes the snapshot and `as_of`, and returns one array element per
// source with listings: the arrays of one aggregate share their order. The lateral lookup of a
// source's newest listing drops the sources without one; it, the window count and the active
// check read `product_listings_listing_source_created_idx` and
// `product_listings_listing_source_active_idx` only. `$1` and `$2` are the sample's block
// percentage and seed, `$3` its inverse sampling fraction. Withdrawn listings never carry an
// availability, and the 168-hour window keeps the session time zone out of it.
const CALCULATE_SQL: &str = r#"
WITH sampled AS (
    SELECT
        listing_source_id,
        COUNT(*) AS listings,
        COUNT(*) FILTER (WHERE lifecycle = 'ACTIVE') AS active_listings,
        COUNT(*) FILTER (
            WHERE lifecycle = 'ACTIVE'
              AND availability IN ('SOLD_OUT', 'UNAVAILABLE', 'OUT_OF_STOCK')
        ) AS active_sold_or_unavailable_listings
    FROM product_listings TABLESAMPLE SYSTEM ($1::real) REPEATABLE ($2::float8)
    GROUP BY listing_source_id
),
calculated AS (
    SELECT
        source.listing_source_id,
        EXISTS (
            SELECT 1
            FROM product_listings listing
            WHERE listing.listing_source_id = source.listing_source_id
              AND listing.lifecycle = 'ACTIVE'
        ) AS has_active_listings,
        newest.created AS last_listing_created,
        (
            SELECT COUNT(*)
            FROM product_listings listing
            WHERE listing.listing_source_id = source.listing_source_id
              AND listing.created > statement_timestamp() - interval '168 hours'
              AND listing.created <= statement_timestamp()
        ) AS listings_created_last_7_days,
        COALESCE(sampled.listings, 0) * $3::float8 AS estimated_listings,
        COALESCE(sampled.active_listings, 0) * $3::float8 AS estimated_active_listings,
        COALESCE(sampled.active_sold_or_unavailable_listings, 0) * $3::float8
            AS estimated_active_sold_or_unavailable_listings
    FROM listing_sources source
    CROSS JOIN LATERAL (
        SELECT listing.created
        FROM product_listings listing
        WHERE listing.listing_source_id = source.listing_source_id
        ORDER BY listing.created DESC
        LIMIT 1
    ) newest
    LEFT JOIN sampled ON sampled.listing_source_id = source.listing_source_id
)
SELECT
    statement_timestamp() AS as_of,
    (SELECT COALESCE(SUM(listings), 0)::bigint FROM sampled) AS measured_listings,
    COALESCE(array_agg(listing_source_id), '{}') AS listing_source_ids,
    COALESCE(array_agg(has_active_listings), '{}') AS has_active_listings,
    COALESCE(array_agg(last_listing_created), '{}') AS last_listing_created,
    COALESCE(array_agg(listings_created_last_7_days), '{}') AS listings_created_last_7_days,
    COALESCE(array_agg(estimated_listings), '{}') AS estimated_listings,
    COALESCE(array_agg(estimated_active_listings), '{}') AS estimated_active_listings,
    COALESCE(array_agg(estimated_active_sold_or_unavailable_listings), '{}')
        AS estimated_active_sold_or_unavailable_listings
FROM calculated
"#;

// Replaces the stored rows with the calculation, one small row per source. Upserting the
// sources that have listings and deleting the others touch disjoint rows. A source deleted
// since the calculation has no listings, so it has no element; the constraints reject
// inconsistent counts.
const STORE_SQL: &str = r#"
WITH calculated AS (
    SELECT *
    FROM unnest(
        $3::uuid[], $4::boolean[], $5::timestamptz[], $6::bigint[],
        $7::float8[], $8::float8[], $9::float8[]
    ) AS calculated (
        listing_source_id, has_active_listings, last_listing_created,
        listings_created_last_7_days, estimated_listings, estimated_active_listings,
        estimated_active_sold_or_unavailable_listings
    )
),
stored AS (
    INSERT INTO admin_listing_source_statistics (
        listing_source_id, has_active_listings, last_listing_created,
        listings_created_last_7_days, estimated_listings, estimated_active_listings,
        estimated_active_sold_or_unavailable_listings
    )
    SELECT
        listing_source_id, has_active_listings, last_listing_created,
        listings_created_last_7_days, estimated_listings, estimated_active_listings,
        estimated_active_sold_or_unavailable_listings
    FROM calculated
    ON CONFLICT (listing_source_id) DO UPDATE SET
        has_active_listings = EXCLUDED.has_active_listings,
        last_listing_created = EXCLUDED.last_listing_created,
        listings_created_last_7_days = EXCLUDED.listings_created_last_7_days,
        estimated_listings = EXCLUDED.estimated_listings,
        estimated_active_listings = EXCLUDED.estimated_active_listings,
        estimated_active_sold_or_unavailable_listings =
            EXCLUDED.estimated_active_sold_or_unavailable_listings
),
removed AS (
    DELETE FROM admin_listing_source_statistics statistics
    WHERE NOT EXISTS (
        SELECT 1 FROM calculated WHERE calculated.listing_source_id = statistics.listing_source_id
    )
)
INSERT INTO admin_listing_source_statistics_calculation (as_of, listings_per_source_measurement)
VALUES ($1, $2)
ON CONFLICT (singleton) DO UPDATE SET
    as_of = EXCLUDED.as_of,
    listings_per_source_measurement = EXCLUDED.listings_per_source_measurement
"#;

/// The per-source columns of a calculation; element `i` of each describes the same source.
#[derive(Debug, sqlx::FromRow)]
struct CalculationRow {
    as_of: OffsetDateTime,
    measured_listings: i64,
    listing_source_ids: Vec<Uuid>,
    has_active_listings: Vec<bool>,
    last_listing_created: Vec<OffsetDateTime>,
    listings_created_last_7_days: Vec<i64>,
    estimated_listings: Vec<f64>,
    estimated_active_listings: Vec<f64>,
    estimated_active_sold_or_unavailable_listings: Vec<f64>,
}

#[async_trait::async_trait]
impl AdminListingSourceStatisticsRefresher for SqlxAdminListingSourceStatisticsRefresher<'_> {
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<Option<AdminListingSourceStatisticsRefresh>, AdminListingSourceStatisticsRefreshError>
    {
        if STORED_CALCULATION
            .begin_refresh(self.connection, max_age)
            .await
            .map_err(temporary)?
        {
            return Ok(None);
        }

        let sample = LISTINGS_PER_SOURCE_SAMPLE
            .plan(self.connection)
            .await
            .map_err(temporary)?;
        let calculation = sqlx::query_as::<_, CalculationRow>(CALCULATE_SQL)
            .bind(sample.percent)
            .bind(SAMPLE_SEED)
            .bind(100.0 / f64::from(sample.percent))
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let refresh = calculation.refresh(sample.measurement).map_err(|source| {
            AdminListingSourceStatisticsRefreshError::InvalidReadModel {
                source: box_error(source),
            }
        })?;
        sqlx::query(STORE_SQL)
            .bind(calculation.as_of)
            .bind(measurement_code(sample.measurement))
            .bind(calculation.listing_source_ids)
            .bind(calculation.has_active_listings)
            .bind(calculation.last_listing_created)
            .bind(calculation.listings_created_last_7_days)
            .bind(calculation.estimated_listings)
            .bind(calculation.estimated_active_listings)
            .bind(calculation.estimated_active_sold_or_unavailable_listings)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        Ok(Some(refresh))
    }
}

impl CalculationRow {
    /// What the calculation covers; its columns must describe the same sources.
    fn refresh(
        &self,
        measurement: AdminProductListingMeasurement,
    ) -> Result<AdminListingSourceStatisticsRefresh, AdminOverviewRowMappingError> {
        let sources = self.listing_source_ids.len();
        if [
            self.has_active_listings.len(),
            self.last_listing_created.len(),
            self.listings_created_last_7_days.len(),
            self.estimated_listings.len(),
            self.estimated_active_listings.len(),
            self.estimated_active_sold_or_unavailable_listings.len(),
        ]
        .iter()
        .any(|&len| len != sources)
        {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "listing_source_statistics_calculation",
                reason: "per-source columns differ in length",
            });
        }
        Ok(AdminListingSourceStatisticsRefresh {
            as_of: self.as_of,
            sources: sources as u64,
            measurement,
            measured_listings: count("measured_listings", self.measured_listings)?,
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

    fn calculation(sources: usize, measured_listings: i64) -> CalculationRow {
        CalculationRow {
            as_of: datetime!(2026-11-29 06:00 UTC),
            measured_listings,
            listing_source_ids: (0..sources).map(|_| Uuid::now_v7()).collect(),
            has_active_listings: vec![true; sources],
            last_listing_created: vec![datetime!(2026-11-01 00:00 UTC); sources],
            listings_created_last_7_days: vec![0; sources],
            estimated_listings: vec![1.0; sources],
            estimated_active_listings: vec![1.0; sources],
            estimated_active_sold_or_unavailable_listings: vec![0.0; sources],
        }
    }

    #[test]
    fn should_report_the_sources_and_listings_a_calculation_covers() {
        let refresh = calculation(2, 7)
            .refresh(AdminProductListingMeasurement::Sample)
            .unwrap_or_else(|error| panic!("refresh mapping failed: {error}"));

        assert_eq!(
            (2, AdminProductListingMeasurement::Sample, 7),
            (
                refresh.sources,
                refresh.measurement,
                refresh.measured_listings
            )
        );
    }

    #[test]
    fn should_reject_a_calculation_whose_columns_do_not_line_up() {
        let mut misaligned = calculation(2, 7);
        misaligned.estimated_active_listings.pop();

        assert!(
            misaligned
                .refresh(AdminProductListingMeasurement::Exact)
                .is_err()
        );
        assert!(
            calculation(1, -1)
                .refresh(AdminProductListingMeasurement::Exact)
                .is_err()
        );
    }
}
