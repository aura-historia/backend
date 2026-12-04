//! Content statistics of the active ProductListings for the admin product-listing overview.
//!
//! Measuring every listing reads the whole table and every description, so from
//! [`EXACT_MEASUREMENT_LISTING_LIMIT`] estimated listings on, each request measures a random
//! block sample of about [`SAMPLE_TARGET_LISTINGS`] listings instead: its cost stays flat as
//! the catalogue grows. The sample uses a fixed seed, so repeated requests read the same blocks
//! and the figures move only as the data changes. Below the limit, or before the table was ever
//! analyzed, every listing is measured.

use crate::product_listing_counts::read_product_listing_counts;
use crate::row_mapping::{
    AdminOverviewRowMappingError, count, group_measure, group_percentiles, listing_source_type,
};
use admin_overview_service::{
    ByListingSourceType,
    ports::{
        AdminOverviewReadError, AdminProductListingOverviewReader,
        AdminProductListingOverviewReaderFactory,
    },
    use_cases::{
        get_admin_overview::AdminOverviewProductListings,
        get_admin_product_listing_overview::{
            AdminAvailabilityShares, AdminPriceKindShares, AdminProductListingContentStatistics,
            AdminProductListingCoverage, AdminProductListingMeasurement,
            AdminProductListingOverview, AdminValueDistribution,
        },
    },
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;

/// Tables with fewer estimated listings are measured completely.
const EXACT_MEASUREMENT_LISTING_LIMIT: f64 = 100_000.0;

/// Listings of every lifecycle a sample reads; only the active ones among them are measured.
const SAMPLE_TARGET_LISTINGS: f64 = 10_000.0;

/// Any fixed seed keeps the sampled blocks stable between requests.
const SAMPLE_SEED: f64 = 3181.0;

// `reltuples` is -1 until the table was first vacuumed or analyzed. It only sizes the sample.
const ESTIMATED_LISTINGS_SQL: &str =
    "SELECT reltuples::float8 FROM pg_class WHERE oid = 'product_listings'::regclass";

// The materialized measurement computes each length once per listing instead of once per
// aggregate, and `octet_length` would count bytes rather than characters of non-Latin text.
// The grouping sets yield the row of all listings, without a type and also when none is
// measured, and one row per source type with measured listings. Ordered-set aggregates skip
// NULL, so a length's percentiles cover the listings that have the text. SYSTEM(100) reads
// every block. `availability_counts` follows the order of [`availability_shares`].
const CONTENT_STATISTICS_SQL: &str = r#"
WITH measured AS MATERIALIZED (
    SELECT
        source.listing_source_type,
        char_length(listing.title_text) AS title_length,
        char_length(listing.description_text) AS description_length,
        jsonb_array_length(listing.product_images) AS image_count,
        listing.availability,
        listing.embedding IS NOT NULL AS has_embedding,
        listing.price_kind
    FROM product_listings listing TABLESAMPLE SYSTEM ($1::real) REPEATABLE ($2::float8)
    JOIN listing_sources source ON source.listing_source_id = listing.listing_source_id
    WHERE listing.lifecycle = 'ACTIVE'
)
SELECT
    listing_source_type,
    COUNT(*)::bigint AS listings,
    COUNT(title_length)::bigint AS with_title,
    AVG(title_length)::float8 AS title_length_mean,
    percentile_cont(ARRAY[0.1, 0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY title_length::float8) AS title_length_percentiles,
    COUNT(description_length)::bigint AS with_description,
    AVG(description_length)::float8 AS description_length_mean,
    percentile_cont(ARRAY[0.1, 0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY description_length::float8) AS description_length_percentiles,
    AVG(image_count)::float8 AS image_count_mean,
    percentile_cont(ARRAY[0.1, 0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY image_count::float8) AS image_count_percentiles,
    COUNT(*) FILTER (WHERE image_count > 0)::bigint AS with_images,
    COUNT(availability)::bigint AS with_availability,
    ARRAY[
        COUNT(*) FILTER (WHERE availability = 'AVAILABLE'),
        COUNT(*) FILTER (WHERE availability = 'IN_STOCK'),
        COUNT(*) FILTER (WHERE availability = 'LIMITED_AVAILABILITY'),
        COUNT(*) FILTER (WHERE availability = 'BACK_ORDER'),
        COUNT(*) FILTER (WHERE availability = 'MADE_TO_ORDER'),
        COUNT(*) FILTER (WHERE availability = 'PRE_ORDER'),
        COUNT(*) FILTER (WHERE availability = 'PRE_SALE'),
        COUNT(*) FILTER (WHERE availability = 'UNAVAILABLE'),
        COUNT(*) FILTER (WHERE availability = 'RESERVED'),
        COUNT(*) FILTER (WHERE availability = 'OUT_OF_STOCK'),
        COUNT(*) FILTER (WHERE availability = 'SOLD_OUT')
    ]::bigint[] AS availability_counts,
    COUNT(*) FILTER (WHERE has_embedding)::bigint AS with_embedding,
    COUNT(*) FILTER (WHERE price_kind = 'MONETARY')::bigint AS monetary_price,
    COUNT(*) FILTER (WHERE price_kind = 'RANGE')::bigint AS range_price,
    COUNT(*) FILTER (WHERE price_kind = 'ON_REQUEST')::bigint AS on_request_price,
    COUNT(*) FILTER (WHERE price_kind IS NULL)::bigint AS without_price
FROM measured
GROUP BY GROUPING SETS ((), (listing_source_type))
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminProductListingOverviewReaderFactory;

impl SqlxAdminProductListingOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminProductListingOverviewReaderFactory<SqlxTransaction>
    for SqlxAdminProductListingOverviewReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminProductListingOverviewReader + 'tx {
        SqlxAdminProductListingOverviewReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminProductListingOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ContentStatisticsRow {
    /// `None` in the row of all listings.
    listing_source_type: Option<String>,
    listings: i64,
    with_title: i64,
    title_length_mean: Option<f64>,
    title_length_percentiles: Option<Vec<f64>>,
    with_description: i64,
    description_length_mean: Option<f64>,
    description_length_percentiles: Option<Vec<f64>>,
    image_count_mean: Option<f64>,
    image_count_percentiles: Option<Vec<f64>>,
    with_images: i64,
    with_availability: i64,
    /// Ordered like [`availability_shares`].
    availability_counts: Vec<i64>,
    with_embedding: i64,
    monetary_price: i64,
    range_price: i64,
    on_request_price: i64,
    without_price: i64,
}

#[async_trait::async_trait]
impl AdminProductListingOverviewReader for SqlxAdminProductListingOverviewReader<'_> {
    async fn read_product_listing_overview(
        &mut self,
    ) -> Result<AdminProductListingOverview, AdminOverviewReadError> {
        let counts = read_product_listing_counts(self.connection).await?;
        let (measurement, rows) = read_content_statistics(self.connection).await?;
        overview(counts, measurement, rows).map_err(|source| {
            AdminOverviewReadError::InvalidReadModel {
                source: box_error(source),
            }
        })
    }
}

/// Measures the active listings, exactly or from a sample, into one row of all listings and
/// one row per source type with measured listings; [`content_statistics`] maps them.
pub(crate) async fn read_content_statistics(
    connection: &mut sqlx::PgConnection,
) -> Result<(AdminProductListingMeasurement, Vec<ContentStatisticsRow>), AdminOverviewReadError> {
    let estimated_listings: f64 = sqlx::query_scalar(ESTIMATED_LISTINGS_SQL)
        .fetch_one(&mut *connection)
        .await
        .map_err(temporary)?;
    let (measurement, sample_percent) = measurement(estimated_listings);
    let rows = sqlx::query_as::<_, ContentStatisticsRow>(CONTENT_STATISTICS_SQL)
        .bind(sample_percent)
        .bind(SAMPLE_SEED)
        .fetch_all(&mut *connection)
        .await
        .map_err(temporary)?;
    Ok((measurement, rows))
}

fn temporary(source: sqlx::Error) -> AdminOverviewReadError {
    AdminOverviewReadError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

/// How to measure, and the share of table blocks to read in percent.
fn measurement(estimated_listings: f64) -> (AdminProductListingMeasurement, f32) {
    if estimated_listings.is_nan() || estimated_listings < EXACT_MEASUREMENT_LISTING_LIMIT {
        return (AdminProductListingMeasurement::Exact, 100.0);
    }
    let percent = (SAMPLE_TARGET_LISTINGS / estimated_listings * 100.0) as f32;
    (AdminProductListingMeasurement::Sample, percent)
}

fn overview(
    counts: AdminOverviewProductListings,
    measurement: AdminProductListingMeasurement,
    rows: Vec<ContentStatisticsRow>,
) -> Result<AdminProductListingOverview, AdminOverviewRowMappingError> {
    let ContentStatistics { all, by_type } = content_statistics(rows)?;
    Ok(AdminProductListingOverview {
        counts,
        measurement,
        all,
        by_type,
    })
}

/// The content statistics of all measured listings and of those of each source type.
pub(crate) struct ContentStatistics {
    pub(crate) all: AdminProductListingContentStatistics,
    pub(crate) by_type: ByListingSourceType<AdminProductListingContentStatistics>,
}

pub(crate) fn content_statistics(
    rows: Vec<ContentStatisticsRow>,
) -> Result<ContentStatistics, AdminOverviewRowMappingError> {
    let mut all = None;
    let mut by_type = ByListingSourceType::<AdminProductListingContentStatistics>::default();
    for row in rows {
        let group = row.listing_source_type.as_deref().map(listing_source_type);
        let statistics = row.into_content_statistics()?;
        match group {
            None => all = Some(statistics),
            Some(listing_source_type) => *by_type.get_mut(listing_source_type?) = statistics,
        }
    }
    Ok(ContentStatistics {
        all: all.ok_or(AdminOverviewRowMappingError::Measure {
            field: "product_listing_content_statistics",
            reason: "missing the row of all listings",
        })?,
        by_type,
    })
}

impl ContentStatisticsRow {
    fn into_content_statistics(
        self,
    ) -> Result<AdminProductListingContentStatistics, AdminOverviewRowMappingError> {
        let listings = count("measured_listings", self.listings)?;
        let with_title = count("with_title", self.with_title)?;
        let with_description = count("with_description", self.with_description)?;
        let share = |field: &'static str, value: i64| share(field, value, listings);
        let by_availability = availability_shares(
            &self.availability_counts,
            count("with_availability", self.with_availability)?,
            listings,
        )?;
        let price = AdminPriceKindShares {
            monetary: share("monetary_price", self.monetary_price)?,
            range: share("range_price", self.range_price)?,
            on_request: share("on_request_price", self.on_request_price)?,
            none: share("without_price", self.without_price)?,
        };
        Ok(AdminProductListingContentStatistics {
            listings,
            title_length: distribution(
                "title_length",
                with_title,
                self.title_length_mean,
                self.title_length_percentiles,
            )?,
            description_length: distribution(
                "description_length",
                with_description,
                self.description_length_mean,
                self.description_length_percentiles,
            )?,
            image_count: distribution(
                "image_count",
                listings,
                self.image_count_mean,
                self.image_count_percentiles,
            )?,
            coverage: AdminProductListingCoverage {
                title: share("with_title", self.with_title)?,
                description: share("with_description", self.with_description)?,
                images: share("with_images", self.with_images)?,
                availability: share("with_availability", self.with_availability)?,
                by_availability,
                embedding: share("with_embedding", self.with_embedding)?,
                price,
            },
        })
    }
}

fn distribution(
    field: &'static str,
    measured: u64,
    mean: Option<f64>,
    percentiles: Option<Vec<f64>>,
) -> Result<AdminValueDistribution, AdminOverviewRowMappingError> {
    let [p10, median, p90] = group_percentiles(field, percentiles, measured)?;
    Ok(AdminValueDistribution {
        mean: group_measure(field, mean, measured)?,
        p10,
        median,
        p90,
    })
}

/// The shares of the measured listings per availability, from counts that must add up to the
/// listings with an availability.
fn availability_shares(
    counts: &[i64],
    with_availability: u64,
    listings: u64,
) -> Result<AdminAvailabilityShares, AdminOverviewRowMappingError> {
    let [
        available,
        in_stock,
        limited_availability,
        back_order,
        made_to_order,
        pre_order,
        pre_sale,
        unavailable,
        reserved,
        out_of_stock,
        sold_out,
    ]: [i64; 11] = counts
        .try_into()
        .map_err(|_| AdminOverviewRowMappingError::Measure {
            field: "availability_counts",
            reason: "unexpected number of availabilities",
        })?;
    let mut counted = 0;
    for &value in counts {
        counted += count("availability_counts", value)?;
    }
    if counted != with_availability {
        return Err(AdminOverviewRowMappingError::Measure {
            field: "availability_counts",
            reason: "do not add up to the listings with an availability",
        });
    }
    let share = |value: i64| share("availability_counts", value, listings);
    Ok(AdminAvailabilityShares {
        available: share(available)?,
        in_stock: share(in_stock)?,
        limited_availability: share(limited_availability)?,
        back_order: share(back_order)?,
        made_to_order: share(made_to_order)?,
        pre_order: share(pre_order)?,
        pre_sale: share(pre_sale)?,
        unavailable: share(unavailable)?,
        reserved: share(reserved)?,
        out_of_stock: share(out_of_stock)?,
        sold_out: share(sold_out)?,
    })
}

/// The share of the measured listings that `value` counts; zero when none was measured.
fn share(
    field: &'static str,
    value: i64,
    listings: u64,
) -> Result<f64, AdminOverviewRowMappingError> {
    let value = count(field, value)?;
    if value > listings {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "counts more listings than were measured",
        });
    }
    if listings == 0 {
        return Ok(0.0);
    }
    // Listing counts stay far below 2^53, where `f64` represents every integer exactly.
    Ok(value as f64 / listings as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(listing_source_type: Option<&str>) -> ContentStatisticsRow {
        ContentStatisticsRow {
            listing_source_type: listing_source_type.map(str::to_owned),
            listings: 4,
            with_title: 4,
            title_length_mean: Some(42.5),
            title_length_percentiles: Some(vec![20.0, 40.0, 70.0]),
            with_description: 2,
            description_length_mean: Some(300.0),
            description_length_percentiles: Some(vec![120.0, 300.0, 480.0]),
            image_count_mean: Some(2.25),
            image_count_percentiles: Some(vec![0.3, 2.0, 4.7]),
            with_images: 3,
            with_availability: 1,
            availability_counts: vec![0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0],
            with_embedding: 4,
            monetary_price: 2,
            range_price: 1,
            on_request_price: 0,
            without_price: 1,
        }
    }

    fn empty_group() -> ContentStatisticsRow {
        ContentStatisticsRow {
            listing_source_type: None,
            listings: 0,
            with_title: 0,
            title_length_mean: None,
            title_length_percentiles: None,
            with_description: 0,
            description_length_mean: None,
            description_length_percentiles: None,
            image_count_mean: None,
            image_count_percentiles: None,
            with_images: 0,
            with_availability: 0,
            availability_counts: vec![0; 11],
            with_embedding: 0,
            monetary_price: 0,
            range_price: 0,
            on_request_price: 0,
            without_price: 0,
        }
    }

    #[test]
    fn should_measure_exactly_below_the_limit_and_before_the_first_analysis() {
        for estimated_listings in [-1.0, 0.0, 99_999.0, f64::NAN] {
            assert_eq!(
                (AdminProductListingMeasurement::Exact, 100.0),
                measurement(estimated_listings),
                "{estimated_listings}"
            );
        }
    }

    #[test]
    fn should_size_the_sample_to_the_target_from_the_limit_on() {
        assert_eq!(
            (AdminProductListingMeasurement::Sample, 10.0),
            measurement(100_000.0)
        );
        assert_eq!(
            (AdminProductListingMeasurement::Sample, 0.5),
            measurement(2_000_000.0)
        );
    }

    #[test]
    fn should_map_measured_groups_into_distributions_and_shares() {
        let counts = AdminOverviewProductListings {
            total: 6,
            ..Default::default()
        };
        let overview = overview(
            counts.clone(),
            AdminProductListingMeasurement::Sample,
            vec![group(None), group(Some("DEALER"))],
        )
        .unwrap_or_else(|error| panic!("overview mapping failed: {error}"));

        assert_eq!(counts, overview.counts);
        assert_eq!(overview.all, overview.by_type.dealer);
        assert_eq!(
            AdminProductListingContentStatistics::default(),
            overview.by_type.auction_house
        );
        let all = overview.all;
        assert_eq!(4, all.listings);
        assert_eq!(
            AdminValueDistribution {
                mean: 300.0,
                p10: 120.0,
                median: 300.0,
                p90: 480.0,
            },
            all.description_length
        );
        assert_eq!(
            AdminProductListingCoverage {
                title: 1.0,
                description: 0.5,
                images: 0.75,
                availability: 0.25,
                by_availability: AdminAvailabilityShares {
                    reserved: 0.25,
                    ..Default::default()
                },
                embedding: 1.0,
                price: AdminPriceKindShares {
                    monetary: 0.5,
                    range: 0.25,
                    on_request: 0.0,
                    none: 0.25,
                },
            },
            all.coverage
        );
    }

    #[test]
    fn should_read_a_catalogue_without_active_listings_as_zero() {
        let overview = overview(
            AdminOverviewProductListings::default(),
            AdminProductListingMeasurement::Exact,
            vec![empty_group()],
        )
        .unwrap_or_else(|error| panic!("overview mapping failed: {error}"));

        assert_eq!(
            AdminProductListingContentStatistics::default(),
            overview.all
        );
    }

    #[test]
    fn should_reject_statistics_that_no_measurement_yields() {
        for rows in [
            vec![],
            vec![ContentStatisticsRow {
                with_images: 5,
                ..group(None)
            }],
            vec![ContentStatisticsRow {
                title_length_percentiles: None,
                ..group(None)
            }],
            vec![ContentStatisticsRow {
                image_count_mean: Some(-1.0),
                ..group(None)
            }],
            vec![group(None), group(Some("SELLER"))],
            vec![ContentStatisticsRow {
                availability_counts: vec![0; 11],
                ..group(None)
            }],
            vec![ContentStatisticsRow {
                availability_counts: vec![1],
                ..group(None)
            }],
        ] {
            assert!(
                overview(
                    AdminOverviewProductListings::default(),
                    AdminProductListingMeasurement::Sample,
                    rows
                )
                .is_err()
            );
        }
    }
}
