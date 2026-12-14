//! Per-ListingSource ProductListing statistics from the latest stored calculation, grouped by
//! the sources' current type. Reading them touches one small row per source.

use crate::{
    listing_sample::measurement_from_code,
    row_mapping::{
        AdminOverviewRowMappingError, count, group_count, group_measure, group_percentiles,
        listing_source_type,
    },
};
use admin_overview_service::{
    AdminCountDistribution, ByListingSourceType,
    ports::AdminOverviewReadError,
    use_cases::get_admin_listing_source_overview::{
        AdminListingSourceActivity, AdminListingSourceGroupStatistics,
        AdminListingSourceListingStatistics, AdminListingSourcePresence, AdminListingsPerSource,
    },
};
use application::error::box_error;
use time::OffsetDateTime;

// One statement reads `as_of`, the stored rows and the current sources from one snapshot, so
// the presence counts of a group add up to its sources. A source without a stored row had no
// listing at `as_of`, or was created since; its NULL counts stay out of the distributions.
// Stored rows without a calculation are kept, so that invalid state is detected. The grouping
// sets yield the row of all sources, without a type and also when there is none, and one row
// per type that has sources. A source is quiet when its newest listing was created more than
// 720 hours (30 days) before the calculation; hours keep the session time zone out of it.
// Presence follows the exact flag, not the estimated counts, which may be zero for a source
// with listings; the maximum of an estimate is rounded to a whole listing.
const LISTING_STATISTICS_SQL: &str = r#"
WITH sources AS (
    SELECT
        source.listing_source_type,
        statistics.listing_source_id IS NULL AS without_listings,
        statistics.has_active_listings,
        statistics.estimated_listings AS total,
        statistics.estimated_active_listings AS active,
        statistics.estimated_listings - statistics.estimated_active_listings AS withdrawn,
        statistics.estimated_active_sold_or_unavailable_listings AS active_sold_or_unavailable,
        statistics.estimated_active_listings
            - statistics.estimated_active_sold_or_unavailable_listings AS active_other,
        statistics.listings_created_last_7_days,
        statistics.last_listing_created < calculation.as_of - interval '720 hours' AS created_nothing_last_30_days
    FROM listing_sources source
    LEFT JOIN admin_listing_source_statistics statistics
      ON statistics.listing_source_id = source.listing_source_id
    LEFT JOIN admin_listing_source_statistics_calculation calculation ON true
)
SELECT
    (SELECT as_of FROM admin_listing_source_statistics_calculation) AS as_of,
    (SELECT listings_per_source_measurement FROM admin_listing_source_statistics_calculation)
        AS listings_per_source_measurement,
    listing_source_type,
    COUNT(*) FILTER (WHERE has_active_listings)::bigint AS with_active_listings,
    COUNT(*) FILTER (WHERE NOT has_active_listings)::bigint AS only_withdrawn_listings,
    COUNT(*) FILTER (WHERE without_listings)::bigint AS without_listings,
    AVG(total) AS total_mean,
    percentile_cont(ARRAY[0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY total) AS total_percentiles,
    round(MAX(total))::bigint AS total_max,
    AVG(active) AS active_mean,
    percentile_cont(ARRAY[0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY active) AS active_percentiles,
    round(MAX(active))::bigint AS active_max,
    AVG(withdrawn) AS withdrawn_mean,
    percentile_cont(ARRAY[0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY withdrawn) AS withdrawn_percentiles,
    round(MAX(withdrawn))::bigint AS withdrawn_max,
    AVG(active_sold_or_unavailable) AS active_sold_or_unavailable_mean,
    percentile_cont(ARRAY[0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY active_sold_or_unavailable) AS active_sold_or_unavailable_percentiles,
    round(MAX(active_sold_or_unavailable))::bigint AS active_sold_or_unavailable_max,
    AVG(active_other) AS active_other_mean,
    percentile_cont(ARRAY[0.5, 0.9]::float8[]) WITHIN GROUP (ORDER BY active_other) AS active_other_percentiles,
    round(MAX(active_other))::bigint AS active_other_max,
    COALESCE(SUM(listings_created_last_7_days), 0)::bigint AS listings_created_last_7_days,
    COUNT(*) FILTER (WHERE listings_created_last_7_days > 0)::bigint AS sources_with_new_listings_last_7_days,
    COUNT(*) FILTER (WHERE has_active_listings AND created_nothing_last_30_days)::bigint AS quiet_sources
FROM sources
GROUP BY GROUPING SETS ((), (listing_source_type))
"#;

#[derive(Debug, sqlx::FromRow)]
pub(super) struct GroupStatisticsRow {
    as_of: Option<OffsetDateTime>,
    listings_per_source_measurement: Option<String>,
    /// `None` in the row of all sources.
    listing_source_type: Option<String>,
    with_active_listings: i64,
    only_withdrawn_listings: i64,
    without_listings: i64,
    total_mean: Option<f64>,
    total_percentiles: Option<Vec<f64>>,
    total_max: Option<i64>,
    active_mean: Option<f64>,
    active_percentiles: Option<Vec<f64>>,
    active_max: Option<i64>,
    withdrawn_mean: Option<f64>,
    withdrawn_percentiles: Option<Vec<f64>>,
    withdrawn_max: Option<i64>,
    active_sold_or_unavailable_mean: Option<f64>,
    active_sold_or_unavailable_percentiles: Option<Vec<f64>>,
    active_sold_or_unavailable_max: Option<i64>,
    active_other_mean: Option<f64>,
    active_other_percentiles: Option<Vec<f64>>,
    active_other_max: Option<i64>,
    listings_created_last_7_days: i64,
    sources_with_new_listings_last_7_days: i64,
    quiet_sources: i64,
}

pub(super) async fn read_listing_statistics(
    connection: &mut sqlx::PgConnection,
) -> Result<Option<AdminListingSourceListingStatistics>, AdminOverviewReadError> {
    let rows = sqlx::query_as::<_, GroupStatisticsRow>(LISTING_STATISTICS_SQL)
        .fetch_all(&mut *connection)
        .await
        .map_err(|source| AdminOverviewReadError::TemporarilyUnavailable {
            source: box_error(source),
        })?;
    listing_statistics(rows).map_err(|source| AdminOverviewReadError::InvalidReadModel {
        source: box_error(source),
    })
}

fn listing_statistics(
    rows: Vec<GroupStatisticsRow>,
) -> Result<Option<AdminListingSourceListingStatistics>, AdminOverviewRowMappingError> {
    let mut calculation = (None, None);
    let mut all = None;
    let mut by_type = ByListingSourceType::<AdminListingSourceGroupStatistics>::default();
    for mut row in rows {
        calculation = (row.as_of, row.listings_per_source_measurement.take());
        let group = row.listing_source_type.as_deref().map(listing_source_type);
        let statistics = row.into_group_statistics()?;
        match group {
            None => all = Some(statistics),
            Some(listing_source_type) => *by_type.get_mut(listing_source_type?) = statistics,
        }
    }
    let all = all.ok_or(AdminOverviewRowMappingError::Measure {
        field: "listing_source_statistics",
        reason: "missing the row of all sources",
    })?;
    let (as_of, measurement) = match calculation {
        (Some(as_of), Some(measurement)) => (as_of, measurement),
        (None, None) if !has_sources_with_listings(&all) => return Ok(None),
        (None, None) => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "listing_source_statistics",
                reason: "statistics without a calculation",
            });
        }
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "listing_source_statistics",
                reason: "a calculation without its measurement",
            });
        }
    };

    Ok(Some(AdminListingSourceListingStatistics {
        as_of,
        listings_per_source_measurement: measurement_from_code(
            "listings_per_source_measurement",
            &measurement,
        )?,
        all,
        by_type,
    }))
}

fn has_sources_with_listings(statistics: &AdminListingSourceGroupStatistics) -> bool {
    statistics.presence.with_active_listings + statistics.presence.only_withdrawn_listings > 0
}

impl GroupStatisticsRow {
    fn into_group_statistics(
        self,
    ) -> Result<AdminListingSourceGroupStatistics, AdminOverviewRowMappingError> {
        let with_active_listings = count("with_active_listings", self.with_active_listings)?;
        let only_withdrawn_listings =
            count("only_withdrawn_listings", self.only_withdrawn_listings)?;
        let sources = with_active_listings + only_withdrawn_listings;
        Ok(AdminListingSourceGroupStatistics {
            presence: AdminListingSourcePresence {
                with_active_listings,
                only_withdrawn_listings,
                without_listings: count("without_listings", self.without_listings)?,
            },
            listings_per_source: AdminListingsPerSource {
                total: distribution(
                    "total",
                    sources,
                    self.total_mean,
                    self.total_percentiles,
                    self.total_max,
                )?,
                active: distribution(
                    "active",
                    sources,
                    self.active_mean,
                    self.active_percentiles,
                    self.active_max,
                )?,
                withdrawn: distribution(
                    "withdrawn",
                    sources,
                    self.withdrawn_mean,
                    self.withdrawn_percentiles,
                    self.withdrawn_max,
                )?,
                active_sold_or_unavailable: distribution(
                    "active_sold_or_unavailable",
                    sources,
                    self.active_sold_or_unavailable_mean,
                    self.active_sold_or_unavailable_percentiles,
                    self.active_sold_or_unavailable_max,
                )?,
                active_other: distribution(
                    "active_other",
                    sources,
                    self.active_other_mean,
                    self.active_other_percentiles,
                    self.active_other_max,
                )?,
            },
            activity: AdminListingSourceActivity {
                listings_created_last_7_days: count(
                    "listings_created_last_7_days",
                    self.listings_created_last_7_days,
                )?,
                sources_with_new_listings_last_7_days: count(
                    "sources_with_new_listings_last_7_days",
                    self.sources_with_new_listings_last_7_days,
                )?,
                quiet_sources: count("quiet_sources", self.quiet_sources)?,
            },
        })
    }
}

fn distribution(
    field: &'static str,
    sources: u64,
    mean: Option<f64>,
    percentiles: Option<Vec<f64>>,
    max: Option<i64>,
) -> Result<AdminCountDistribution, AdminOverviewRowMappingError> {
    let [median, p90] = group_percentiles(field, percentiles, sources)?;
    Ok(AdminCountDistribution {
        mean: group_measure(field, mean, sources)?,
        median,
        p90,
        max: group_count(field, max, sources)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use admin_overview_service::use_cases::get_admin_product_listing_overview::AdminProductListingMeasurement;
    use time::macros::datetime;

    fn empty_group(as_of: Option<OffsetDateTime>) -> GroupStatisticsRow {
        GroupStatisticsRow {
            as_of,
            listings_per_source_measurement: as_of.map(|_| "SAMPLE".to_owned()),
            listing_source_type: None,
            with_active_listings: 0,
            only_withdrawn_listings: 0,
            without_listings: 0,
            total_mean: None,
            total_percentiles: None,
            total_max: None,
            active_mean: None,
            active_percentiles: None,
            active_max: None,
            withdrawn_mean: None,
            withdrawn_percentiles: None,
            withdrawn_max: None,
            active_sold_or_unavailable_mean: None,
            active_sold_or_unavailable_percentiles: None,
            active_sold_or_unavailable_max: None,
            active_other_mean: None,
            active_other_percentiles: None,
            active_other_max: None,
            listings_created_last_7_days: 0,
            sources_with_new_listings_last_7_days: 0,
            quiet_sources: 0,
        }
    }

    fn dealer_group(as_of: OffsetDateTime, overall: bool) -> GroupStatisticsRow {
        GroupStatisticsRow {
            listing_source_type: (!overall).then(|| "DEALER".to_owned()),
            with_active_listings: 2,
            only_withdrawn_listings: 1,
            without_listings: 1,
            total_mean: Some(4.0),
            total_percentiles: Some(vec![3.0, 7.4]),
            total_max: Some(8),
            active_mean: Some(2.0),
            active_percentiles: Some(vec![2.0, 3.6]),
            active_max: Some(4),
            withdrawn_mean: Some(2.0),
            withdrawn_percentiles: Some(vec![1.0, 3.8]),
            withdrawn_max: Some(4),
            active_sold_or_unavailable_mean: Some(1.0),
            active_sold_or_unavailable_percentiles: Some(vec![1.0, 1.8]),
            active_sold_or_unavailable_max: Some(2),
            active_other_mean: Some(1.0),
            active_other_percentiles: Some(vec![1.0, 1.8]),
            active_other_max: Some(2),
            listings_created_last_7_days: 5,
            sources_with_new_listings_last_7_days: 2,
            quiet_sources: 1,
            ..empty_group(Some(as_of))
        }
    }

    #[test]
    fn should_have_no_statistics_before_the_first_calculation() {
        let statistics = listing_statistics(vec![GroupStatisticsRow {
            without_listings: 4,
            ..empty_group(None)
        }]);

        assert!(matches!(statistics, Ok(None)));
    }

    #[test]
    fn should_map_the_row_of_all_sources_and_each_type_row() {
        let as_of = datetime!(2026-11-29 06:00 UTC);
        let statistics = listing_statistics(vec![
            GroupStatisticsRow {
                without_listings: 3,
                ..dealer_group(as_of, true)
            },
            dealer_group(as_of, false),
            GroupStatisticsRow {
                listing_source_type: Some("AUCTION_HOUSE".to_owned()),
                without_listings: 2,
                ..empty_group(Some(as_of))
            },
        ])
        .unwrap_or_else(|error| panic!("statistics mapping failed: {error}"));

        let Some(statistics) = statistics else {
            panic!("expected statistics");
        };
        assert_eq!(as_of, statistics.as_of);
        assert_eq!(
            AdminProductListingMeasurement::Sample,
            statistics.listings_per_source_measurement
        );
        assert_eq!(
            AdminListingSourcePresence {
                with_active_listings: 2,
                only_withdrawn_listings: 1,
                without_listings: 3,
            },
            statistics.all.presence
        );
        assert_eq!(1, statistics.by_type.dealer.presence.without_listings);
        assert_eq!(
            AdminCountDistribution {
                mean: 4.0,
                median: 3.0,
                p90: 7.4,
                max: 8,
            },
            statistics.by_type.dealer.listings_per_source.total
        );
        assert_eq!(
            AdminListingSourceActivity {
                listings_created_last_7_days: 5,
                sources_with_new_listings_last_7_days: 2,
                quiet_sources: 1,
            },
            statistics.all.activity
        );
        assert_eq!(
            AdminListingSourceGroupStatistics {
                presence: AdminListingSourcePresence {
                    without_listings: 2,
                    ..Default::default()
                },
                ..Default::default()
            },
            statistics.by_type.auction_house
        );
        assert_eq!(
            AdminListingSourceGroupStatistics::default(),
            statistics.by_type.marketplace
        );
    }

    #[test]
    fn should_reject_statistics_that_no_calculation_yields() {
        let as_of = datetime!(2026-11-29 06:00 UTC);
        for rows in [
            vec![],
            vec![GroupStatisticsRow {
                as_of: None,
                ..dealer_group(as_of, true)
            }],
            vec![GroupStatisticsRow {
                total_mean: None,
                ..dealer_group(as_of, true)
            }],
            vec![GroupStatisticsRow {
                listings_per_source_measurement: None,
                ..dealer_group(as_of, true)
            }],
            vec![GroupStatisticsRow {
                listings_per_source_measurement: Some("ESTIMATE".to_owned()),
                ..dealer_group(as_of, true)
            }],
            vec![
                dealer_group(as_of, true),
                GroupStatisticsRow {
                    listing_source_type: Some("SELLER".to_owned()),
                    ..dealer_group(as_of, false)
                },
            ],
        ] {
            assert!(listing_statistics(rows).is_err());
        }
    }
}
