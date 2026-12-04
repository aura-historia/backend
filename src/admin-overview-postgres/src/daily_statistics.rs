//! The recorded figures of closed UTC days: one `admin_daily_statistics` row per day, written
//! by the recorder and read back for the overviews' history through the same mapping.

use crate::row_mapping::{AdminOverviewRowMappingError, count, matching_run, measure};
use admin_overview_service::{
    AdminDailyListingSourceStatistics, AdminDailyProductListingCoverage,
    AdminDailyProductListingStatistics, AdminDailySearchFilterStatistics, AdminDailyStatistics,
    AdminDailyUserStatistics, AdminDailyWatchlistStatistics, AdminHistory, AdminHistoryDay,
    AdminHistoryDays, ByListingSourceType,
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory, AdminOverviewReadError,
    },
    use_cases::{
        get_admin_overview::{
            AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
        },
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        get_admin_search_filter_overview::{
            AdminMatchFeedback, AdminSearchFilterStateCounts, ByMatchingEvidencePolicy,
        },
        get_admin_user_overview::{AdminActiveUsers, AdminActiveUsersByTier},
        get_admin_watchlist_overview::AdminWatchlistStateCounts,
    },
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use time::{Date, OffsetDateTime};

/// The closed UTC days a history of `$1` days covers, by the database clock that also records
/// them: the last one is the day before the statement's UTC day.
const HISTORY_RANGE_SQL: &str = r#"
SELECT
    (statement_timestamp() AT TIME ZONE 'UTC')::date - $1::integer AS from_day,
    (statement_timestamp() AT TIME ZONE 'UTC')::date - 1 AS to_day
"#;

const HISTORY_SQL: &str =
    "SELECT * FROM admin_daily_statistics WHERE day BETWEEN $1 AND $2 ORDER BY day";

/// The persisted value of each [`AdminProductListingMeasurement`].
pub(crate) fn measurement_code(measurement: AdminProductListingMeasurement) -> &'static str {
    match measurement {
        AdminProductListingMeasurement::Exact => "EXACT",
        AdminProductListingMeasurement::Sample => "SAMPLE",
    }
}

/// One `admin_daily_statistics` row, named like its columns.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct DailyStatisticsRow {
    pub(crate) day: Date,
    pub(crate) as_of: OffsetDateTime,
    pub(crate) users: i64,
    pub(crate) free_users: i64,
    pub(crate) pro_users: i64,
    pub(crate) ultimate_users: i64,
    pub(crate) suspended_users: i64,
    pub(crate) signups: i64,
    pub(crate) account_deletions: i64,
    pub(crate) active_users_today: i64,
    pub(crate) active_users_last_7_days: i64,
    pub(crate) active_users_last_30_days: i64,
    pub(crate) free_active_users_today: i64,
    pub(crate) free_active_users_last_7_days: i64,
    pub(crate) free_active_users_last_30_days: i64,
    pub(crate) pro_active_users_today: i64,
    pub(crate) pro_active_users_last_7_days: i64,
    pub(crate) pro_active_users_last_30_days: i64,
    pub(crate) ultimate_active_users_today: i64,
    pub(crate) ultimate_active_users_last_7_days: i64,
    pub(crate) ultimate_active_users_last_30_days: i64,
    pub(crate) users_with_marketing_consent: i64,
    pub(crate) marketing_consent_granted: i64,
    pub(crate) marketing_consent_withdrawn: i64,
    pub(crate) users_with_active_search_filter: i64,
    pub(crate) users_with_active_watchlist: i64,
    pub(crate) users_with_integration: i64,
    pub(crate) users_with_integration_used_last_7_days: i64,
    pub(crate) search_filters: i64,
    pub(crate) active_search_filters: i64,
    pub(crate) inactive_by_user_search_filters: i64,
    pub(crate) inactive_by_restricted_plan_search_filters: i64,
    pub(crate) active_search_filters_with_notifications: i64,
    pub(crate) active_text_only_search_filters: i64,
    pub(crate) active_text_and_one_image_search_filters: i64,
    pub(crate) active_enhanced_text_and_four_images_search_filters: i64,
    pub(crate) search_filters_created: i64,
    pub(crate) search_filter_matches_created: i64,
    pub(crate) positive_match_feedback_last_30_days: i64,
    pub(crate) negative_match_feedback_last_30_days: i64,
    pub(crate) matches_without_feedback_last_30_days: i64,
    pub(crate) matching_run_window_end: Option<OffsetDateTime>,
    pub(crate) matching_run_status: Option<String>,
    pub(crate) matching_run_filters: i64,
    pub(crate) matching_run_failed_filters: i64,
    pub(crate) watchlist_entries: i64,
    pub(crate) active_watchlist_entries: i64,
    pub(crate) inactive_by_user_watchlist_entries: i64,
    pub(crate) inactive_by_restricted_plan_watchlist_entries: i64,
    pub(crate) active_watchlist_entries_with_notifications: i64,
    pub(crate) watchlist_entries_created: i64,
    pub(crate) watched_listings: i64,
    pub(crate) watched_active_listings_sold_or_unavailable: i64,
    pub(crate) watchlist_price_changed_alerts: i64,
    pub(crate) watchlist_availability_changed_alerts: i64,
    pub(crate) listing_sources: i64,
    pub(crate) dealer_listing_sources: i64,
    pub(crate) auction_house_listing_sources: i64,
    pub(crate) marketplace_listing_sources: i64,
    pub(crate) auction_platform_listing_sources: i64,
    pub(crate) listing_sources_with_new_listings: i64,
    pub(crate) product_listings: i64,
    pub(crate) active_product_listings: i64,
    pub(crate) withdrawn_product_listings: i64,
    pub(crate) product_listings_created: i64,
    pub(crate) product_listing_measurement: String,
    pub(crate) active_listings_with_images: f64,
    pub(crate) active_listings_with_availability: f64,
    pub(crate) active_listings_with_embedding: f64,
}

impl TryFrom<DailyStatisticsRow> for AdminHistoryDay<AdminDailyStatistics> {
    type Error = AdminOverviewRowMappingError;

    fn try_from(row: DailyStatisticsRow) -> Result<Self, Self::Error> {
        Ok(Self {
            day: row.day,
            as_of: row.as_of,
            statistics: AdminDailyStatistics {
                users: users(&row)?,
                search_filters: search_filters(&row)?,
                watchlist: watchlist(&row)?,
                listing_sources: listing_sources(&row)?,
                product_listings: product_listings(&row)?,
            },
        })
    }
}

fn users(
    row: &DailyStatisticsRow,
) -> Result<AdminDailyUserStatistics, AdminOverviewRowMappingError> {
    Ok(AdminDailyUserStatistics {
        total: count("users", row.users)?,
        by_tier: AdminOverviewUserTierCounts {
            free: count("free_users", row.free_users)?,
            pro: count("pro_users", row.pro_users)?,
            ultimate: count("ultimate_users", row.ultimate_users)?,
        },
        suspended: count("suspended_users", row.suspended_users)?,
        signups: count("signups", row.signups)?,
        deletions: count("account_deletions", row.account_deletions)?,
        active: active_users(
            "active_users",
            row.active_users_today,
            row.active_users_last_7_days,
            row.active_users_last_30_days,
        )?,
        active_by_tier: AdminActiveUsersByTier {
            free: active_users(
                "free_active_users",
                row.free_active_users_today,
                row.free_active_users_last_7_days,
                row.free_active_users_last_30_days,
            )?,
            pro: active_users(
                "pro_active_users",
                row.pro_active_users_today,
                row.pro_active_users_last_7_days,
                row.pro_active_users_last_30_days,
            )?,
            ultimate: active_users(
                "ultimate_active_users",
                row.ultimate_active_users_today,
                row.ultimate_active_users_last_7_days,
                row.ultimate_active_users_last_30_days,
            )?,
        },
        with_marketing_consent: count(
            "users_with_marketing_consent",
            row.users_with_marketing_consent,
        )?,
        marketing_consent_granted: count(
            "marketing_consent_granted",
            row.marketing_consent_granted,
        )?,
        marketing_consent_withdrawn: count(
            "marketing_consent_withdrawn",
            row.marketing_consent_withdrawn,
        )?,
        with_active_search_filter: count(
            "users_with_active_search_filter",
            row.users_with_active_search_filter,
        )?,
        with_active_watchlist: count(
            "users_with_active_watchlist",
            row.users_with_active_watchlist,
        )?,
        with_integration: count("users_with_integration", row.users_with_integration)?,
        with_integration_used_last_7_days: count(
            "users_with_integration_used_last_7_days",
            row.users_with_integration_used_last_7_days,
        )?,
    })
}

/// Active users of each run of days, which must contain the shorter ones.
fn active_users(
    field: &'static str,
    today: i64,
    last_7_days: i64,
    last_30_days: i64,
) -> Result<AdminActiveUsers, AdminOverviewRowMappingError> {
    let active = AdminActiveUsers {
        today: count(field, today)?,
        last_7_days: count(field, last_7_days)?,
        last_30_days: count(field, last_30_days)?,
    };
    if active.today > active.last_7_days || active.last_7_days > active.last_30_days {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "a run of days counts more than a longer one",
        });
    }
    Ok(active)
}

fn search_filters(
    row: &DailyStatisticsRow,
) -> Result<AdminDailySearchFilterStatistics, AdminOverviewRowMappingError> {
    Ok(AdminDailySearchFilterStatistics {
        total: count("search_filters", row.search_filters)?,
        by_state: AdminSearchFilterStateCounts {
            active: count("active_search_filters", row.active_search_filters)?,
            inactive_by_user: count(
                "inactive_by_user_search_filters",
                row.inactive_by_user_search_filters,
            )?,
            inactive_by_restricted_plan: count(
                "inactive_by_restricted_plan_search_filters",
                row.inactive_by_restricted_plan_search_filters,
            )?,
        },
        active_with_notifications: count(
            "active_search_filters_with_notifications",
            row.active_search_filters_with_notifications,
        )?,
        active_by_matching_evidence_policy: ByMatchingEvidencePolicy {
            text_only: count(
                "active_text_only_search_filters",
                row.active_text_only_search_filters,
            )?,
            text_and_one_image: count(
                "active_text_and_one_image_search_filters",
                row.active_text_and_one_image_search_filters,
            )?,
            enhanced_text_and_four_images: count(
                "active_enhanced_text_and_four_images_search_filters",
                row.active_enhanced_text_and_four_images_search_filters,
            )?,
        },
        created: count("search_filters_created", row.search_filters_created)?,
        matches_created: count(
            "search_filter_matches_created",
            row.search_filter_matches_created,
        )?,
        match_feedback_last_30_days: AdminMatchFeedback {
            positive: count(
                "positive_match_feedback_last_30_days",
                row.positive_match_feedback_last_30_days,
            )?,
            negative: count(
                "negative_match_feedback_last_30_days",
                row.negative_match_feedback_last_30_days,
            )?,
            none: count(
                "matches_without_feedback_last_30_days",
                row.matches_without_feedback_last_30_days,
            )?,
        },
        matching_run: matching_run(
            row.matching_run_window_end,
            row.matching_run_status.as_deref(),
            row.matching_run_filters,
            row.matching_run_failed_filters,
        )?,
    })
}

fn watchlist(
    row: &DailyStatisticsRow,
) -> Result<AdminDailyWatchlistStatistics, AdminOverviewRowMappingError> {
    Ok(AdminDailyWatchlistStatistics {
        total: count("watchlist_entries", row.watchlist_entries)?,
        by_state: AdminWatchlistStateCounts {
            active: count("active_watchlist_entries", row.active_watchlist_entries)?,
            inactive_by_user: count(
                "inactive_by_user_watchlist_entries",
                row.inactive_by_user_watchlist_entries,
            )?,
            inactive_by_restricted_plan: count(
                "inactive_by_restricted_plan_watchlist_entries",
                row.inactive_by_restricted_plan_watchlist_entries,
            )?,
        },
        active_with_notifications: count(
            "active_watchlist_entries_with_notifications",
            row.active_watchlist_entries_with_notifications,
        )?,
        created: count("watchlist_entries_created", row.watchlist_entries_created)?,
        watched_listings: count("watched_listings", row.watched_listings)?,
        watched_listings_active_sold_or_unavailable: count(
            "watched_active_listings_sold_or_unavailable",
            row.watched_active_listings_sold_or_unavailable,
        )?,
        price_changed_alerts: count(
            "watchlist_price_changed_alerts",
            row.watchlist_price_changed_alerts,
        )?,
        availability_changed_alerts: count(
            "watchlist_availability_changed_alerts",
            row.watchlist_availability_changed_alerts,
        )?,
    })
}

fn listing_sources(
    row: &DailyStatisticsRow,
) -> Result<AdminDailyListingSourceStatistics, AdminOverviewRowMappingError> {
    Ok(AdminDailyListingSourceStatistics {
        total: count("listing_sources", row.listing_sources)?,
        by_type: ByListingSourceType {
            dealer: count("dealer_listing_sources", row.dealer_listing_sources)?,
            auction_house: count(
                "auction_house_listing_sources",
                row.auction_house_listing_sources,
            )?,
            marketplace: count(
                "marketplace_listing_sources",
                row.marketplace_listing_sources,
            )?,
            auction_platform: count(
                "auction_platform_listing_sources",
                row.auction_platform_listing_sources,
            )?,
        },
        with_new_listings: count(
            "listing_sources_with_new_listings",
            row.listing_sources_with_new_listings,
        )?,
    })
}

fn product_listings(
    row: &DailyStatisticsRow,
) -> Result<AdminDailyProductListingStatistics, AdminOverviewRowMappingError> {
    let measurement = match row.product_listing_measurement.as_str() {
        "EXACT" => AdminProductListingMeasurement::Exact,
        "SAMPLE" => AdminProductListingMeasurement::Sample,
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "product_listing_measurement",
                reason: "unknown persisted measurement",
            });
        }
    };
    Ok(AdminDailyProductListingStatistics {
        total: count("product_listings", row.product_listings)?,
        by_lifecycle: AdminOverviewProductListingLifecycleCounts {
            active: count("active_product_listings", row.active_product_listings)?,
            withdrawn: count("withdrawn_product_listings", row.withdrawn_product_listings)?,
        },
        created: count("product_listings_created", row.product_listings_created)?,
        coverage: AdminDailyProductListingCoverage {
            measurement,
            images: share(
                "active_listings_with_images",
                row.active_listings_with_images,
            )?,
            availability: share(
                "active_listings_with_availability",
                row.active_listings_with_availability,
            )?,
            embedding: share(
                "active_listings_with_embedding",
                row.active_listings_with_embedding,
            )?,
        },
    })
}

/// A share from 0 to 1.
fn share(field: &'static str, value: f64) -> Result<f64, AdminOverviewRowMappingError> {
    if measure(field, value)? > 1.0 {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "a share above one",
        });
    }
    Ok(value)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminDailyStatisticsReaderFactory;

impl SqlxAdminDailyStatisticsReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminDailyStatisticsReaderFactory<SqlxTransaction> for SqlxAdminDailyStatisticsReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminDailyStatisticsReader + 'tx {
        SqlxAdminDailyStatisticsReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminDailyStatisticsReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminDailyStatisticsReader for SqlxAdminDailyStatisticsReader<'_> {
    async fn read_daily_statistics(
        &mut self,
        days: AdminHistoryDays,
    ) -> Result<AdminHistory<AdminDailyStatistics>, AdminOverviewReadError> {
        let (from, to): (Date, Date) = sqlx::query_as(HISTORY_RANGE_SQL)
            .bind(i32::from(days.get()))
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let rows = sqlx::query_as::<_, DailyStatisticsRow>(HISTORY_SQL)
            .bind(from)
            .bind(to)
            .fetch_all(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let days = rows
            .into_iter()
            .map(AdminHistoryDay::try_from)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| AdminOverviewReadError::InvalidReadModel {
                source: box_error(source),
            })?;
        Ok(AdminHistory { from, to, days })
    }
}

fn temporary(source: sqlx::Error) -> AdminOverviewReadError {
    AdminOverviewReadError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use time::macros::{date, datetime};

    /// A row whose parts agree, with distinct figures.
    pub(crate) fn row() -> DailyStatisticsRow {
        DailyStatisticsRow {
            day: date!(2026 - 12 - 03),
            as_of: datetime!(2026-12-04 00:00:02 UTC),
            users: 10,
            free_users: 7,
            pro_users: 2,
            ultimate_users: 1,
            suspended_users: 1,
            signups: 2,
            account_deletions: 1,
            active_users_today: 3,
            active_users_last_7_days: 5,
            active_users_last_30_days: 8,
            free_active_users_today: 2,
            free_active_users_last_7_days: 3,
            free_active_users_last_30_days: 5,
            pro_active_users_today: 1,
            pro_active_users_last_7_days: 1,
            pro_active_users_last_30_days: 2,
            ultimate_active_users_today: 0,
            ultimate_active_users_last_7_days: 1,
            ultimate_active_users_last_30_days: 1,
            users_with_marketing_consent: 4,
            marketing_consent_granted: 1,
            marketing_consent_withdrawn: 2,
            users_with_active_search_filter: 6,
            users_with_active_watchlist: 5,
            users_with_integration: 3,
            users_with_integration_used_last_7_days: 2,
            search_filters: 9,
            active_search_filters: 6,
            inactive_by_user_search_filters: 2,
            inactive_by_restricted_plan_search_filters: 1,
            active_search_filters_with_notifications: 4,
            active_text_only_search_filters: 3,
            active_text_and_one_image_search_filters: 2,
            active_enhanced_text_and_four_images_search_filters: 1,
            search_filters_created: 2,
            search_filter_matches_created: 4,
            positive_match_feedback_last_30_days: 5,
            negative_match_feedback_last_30_days: 3,
            matches_without_feedback_last_30_days: 12,
            matching_run_window_end: Some(datetime!(2026-12-03 03:00:00 UTC)),
            matching_run_status: Some("COMPLETED".to_owned()),
            matching_run_filters: 6,
            matching_run_failed_filters: 1,
            watchlist_entries: 14,
            active_watchlist_entries: 11,
            inactive_by_user_watchlist_entries: 2,
            inactive_by_restricted_plan_watchlist_entries: 1,
            active_watchlist_entries_with_notifications: 8,
            watchlist_entries_created: 3,
            watched_listings: 9,
            watched_active_listings_sold_or_unavailable: 2,
            watchlist_price_changed_alerts: 4,
            watchlist_availability_changed_alerts: 1,
            listing_sources: 6,
            dealer_listing_sources: 3,
            auction_house_listing_sources: 1,
            marketplace_listing_sources: 1,
            auction_platform_listing_sources: 1,
            listing_sources_with_new_listings: 2,
            product_listings: 120,
            active_product_listings: 100,
            withdrawn_product_listings: 20,
            product_listings_created: 15,
            product_listing_measurement: "SAMPLE".to_owned(),
            active_listings_with_images: 0.75,
            active_listings_with_availability: 0.5,
            active_listings_with_embedding: 0.25,
        }
    }

    fn map(row: DailyStatisticsRow) -> Result<AdminHistoryDay<AdminDailyStatistics>, String> {
        AdminHistoryDay::try_from(row).map_err(|error| error.to_string())
    }

    #[test]
    fn should_map_every_part_of_a_recorded_day() {
        let day = map(row()).unwrap_or_else(|error| panic!("mapping failed: {error}"));
        let statistics = &day.statistics;

        assert_eq!(date!(2026 - 12 - 03), day.day);
        assert_eq!(datetime!(2026-12-04 00:00:02 UTC), day.as_of);
        assert_eq!(
            (10, 7, 3, 5, 8, 2),
            (
                statistics.users.total,
                statistics.users.by_tier.free,
                statistics.users.active.today,
                statistics.users.active.last_7_days,
                statistics.users.active.last_30_days,
                statistics.users.with_integration_used_last_7_days,
            )
        );
        assert_eq!(
            AdminActiveUsers {
                today: 0,
                last_7_days: 1,
                last_30_days: 1
            },
            statistics.users.active_by_tier.ultimate
        );
        assert_eq!(
            (6, 1, 4, 12),
            (
                statistics.search_filters.by_state.active,
                statistics
                    .search_filters
                    .active_by_matching_evidence_policy
                    .enhanced_text_and_four_images,
                statistics.search_filters.matches_created,
                statistics.search_filters.match_feedback_last_30_days.none,
            )
        );
        assert_eq!(
            Some((6, 1)),
            statistics
                .search_filters
                .matching_run
                .map(|run| (run.filters, run.failed_filters))
        );
        assert_eq!(
            (11, 9, 2, 1),
            (
                statistics.watchlist.by_state.active,
                statistics.watchlist.watched_listings,
                statistics
                    .watchlist
                    .watched_listings_active_sold_or_unavailable,
                statistics.watchlist.availability_changed_alerts,
            )
        );
        assert_eq!(
            (6, 3, 2),
            (
                statistics.listing_sources.total,
                statistics.listing_sources.by_type.dealer,
                statistics.listing_sources.with_new_listings,
            )
        );
        assert_eq!(
            AdminDailyProductListingStatistics {
                total: 120,
                by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                    active: 100,
                    withdrawn: 20,
                },
                created: 15,
                coverage: AdminDailyProductListingCoverage {
                    measurement: AdminProductListingMeasurement::Sample,
                    images: 0.75,
                    availability: 0.5,
                    embedding: 0.25,
                },
            },
            statistics.product_listings
        );
    }

    #[test]
    fn should_map_a_day_without_matching_run() {
        let day = map(DailyStatisticsRow {
            matching_run_window_end: None,
            matching_run_status: None,
            matching_run_filters: 0,
            matching_run_failed_filters: 0,
            ..row()
        })
        .unwrap_or_else(|error| panic!("mapping failed: {error}"));

        assert_eq!(None, day.statistics.search_filters.matching_run);
    }

    #[test]
    fn should_reject_rows_that_no_valid_record_yields() {
        for invalid in [
            DailyStatisticsRow {
                signups: -1,
                ..row()
            },
            DailyStatisticsRow {
                active_users_today: 6,
                ..row()
            },
            DailyStatisticsRow {
                pro_active_users_last_7_days: 3,
                ..row()
            },
            DailyStatisticsRow {
                matching_run_status: Some("UNKNOWN".to_owned()),
                ..row()
            },
            DailyStatisticsRow {
                matching_run_window_end: None,
                ..row()
            },
            DailyStatisticsRow {
                product_listing_measurement: "ESTIMATE".to_owned(),
                ..row()
            },
            DailyStatisticsRow {
                active_listings_with_images: 1.5,
                ..row()
            },
            DailyStatisticsRow {
                active_listings_with_embedding: f64::NAN,
                ..row()
            },
        ] {
            assert!(map(invalid.clone()).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn should_persist_each_measurement_under_the_code_the_mapping_reads() {
        for measurement in [
            AdminProductListingMeasurement::Exact,
            AdminProductListingMeasurement::Sample,
        ] {
            let day = map(DailyStatisticsRow {
                product_listing_measurement: measurement_code(measurement).to_owned(),
                ..row()
            })
            .unwrap_or_else(|error| panic!("mapping failed: {error}"));

            assert_eq!(
                measurement,
                day.statistics.product_listings.coverage.measurement
            );
        }
    }
}
