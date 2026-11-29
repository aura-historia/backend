//! Watchlist counts for the admin watchlist overview, read live, and the watchlist alerts of
//! the latest stored calculation.

use crate::{
    row_mapping::{AdminOverviewRowMappingError, count, group_count, group_measure, windows},
    user_engagement_statistics::read_engagement_statistics,
};
use admin_overview_service::{
    AdminCountDistribution, AdminTierQuotas, ByListingSourceType,
    ports::{
        AdminOverviewReadError, AdminWatchlistOverviewReader, AdminWatchlistOverviewReaderFactory,
    },
    use_cases::{
        get_admin_overview::{
            AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
        },
        get_admin_watchlist_overview::{
            AdminWatchedListings, AdminWatchlistEntryCounts, AdminWatchlistOverview,
            AdminWatchlistPerUser, AdminWatchlistStateCounts,
        },
    },
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;

// One statement, so the counts come from one snapshot. A watched listing has at least one
// active entry; each is counted once, with its current lifecycle, availability and source type.
// Withdrawn listings never carry an availability. Quotas are `$1` to `$3` for the free, pro and
// ultimate tiers; NULL means unlimited, and nobody reaches it.
const LIVE_SQL: &str = r#"
WITH
entry_counts AS (
    SELECT
        COUNT(*)::bigint AS total,
        COUNT(*) FILTER (WHERE state = 'ACTIVE')::bigint AS active,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_USER')::bigint AS inactive_by_user,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_RESTRICTED_PLAN')::bigint AS inactive_by_restricted_plan,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND notifications)::bigint AS active_with_notifications,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '24 hours')::bigint AS created_last_24_hours,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours')::bigint AS created_last_7_days,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '720 hours')::bigint AS created_last_30_days
    FROM product_listing_watchlist
),
active_per_user AS (
    SELECT account.tier, COUNT(*) AS active
    FROM product_listing_watchlist entry
    JOIN users account ON account.user_id = entry.user_id
    WHERE entry.state = 'ACTIVE'
    GROUP BY entry.user_id, account.tier
),
per_user AS (
    SELECT
        COUNT(*)::bigint AS users_with_active,
        AVG(active)::float8 AS per_user_mean,
        percentile_cont(0.5) WITHIN GROUP (ORDER BY active::float8) AS per_user_median,
        percentile_cont(0.9) WITHIN GROUP (ORDER BY active::float8) AS per_user_p90,
        MAX(active)::bigint AS per_user_max,
        COUNT(*) FILTER (WHERE tier = 'FREE' AND active >= $1)::bigint AS free_at_quota,
        COUNT(*) FILTER (WHERE tier = 'PRO' AND active >= $2)::bigint AS pro_at_quota,
        COUNT(*) FILTER (WHERE tier = 'ULTIMATE' AND active >= $3)::bigint AS ultimate_at_quota
    FROM active_per_user
),
watched AS (
    SELECT listing.lifecycle, listing.availability, source.listing_source_type, COUNT(*) AS watchers
    FROM product_listing_watchlist entry
    JOIN product_listings listing ON listing.product_listing_id = entry.product_listing_id
    JOIN listing_sources source ON source.listing_source_id = listing.listing_source_id
    WHERE entry.state = 'ACTIVE'
    GROUP BY entry.product_listing_id, listing.lifecycle, listing.availability, source.listing_source_type
),
watched_counts AS (
    SELECT
        COUNT(*)::bigint AS watched_listings,
        COUNT(*) FILTER (WHERE lifecycle = 'ACTIVE')::bigint AS watched_active,
        COUNT(*) FILTER (WHERE lifecycle = 'WITHDRAWN')::bigint AS watched_withdrawn,
        COUNT(*) FILTER (
            WHERE lifecycle = 'ACTIVE' AND availability IN ('SOLD_OUT', 'UNAVAILABLE', 'OUT_OF_STOCK')
        )::bigint AS watched_active_sold_or_unavailable,
        COUNT(*) FILTER (WHERE listing_source_type = 'DEALER')::bigint AS watched_dealer,
        COUNT(*) FILTER (WHERE listing_source_type = 'AUCTION_HOUSE')::bigint AS watched_auction_house,
        COUNT(*) FILTER (WHERE listing_source_type = 'MARKETPLACE')::bigint AS watched_marketplace,
        COUNT(*) FILTER (WHERE listing_source_type = 'AUCTION_PLATFORM')::bigint AS watched_auction_platform,
        COUNT(*) FILTER (WHERE watchers > 1)::bigint AS with_multiple_watchers,
        MAX(watchers)::bigint AS max_watchers
    FROM watched
)
SELECT *
FROM entry_counts
CROSS JOIN per_user
CROSS JOIN watched_counts
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminWatchlistOverviewReaderFactory;

impl SqlxAdminWatchlistOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminWatchlistOverviewReaderFactory<SqlxTransaction>
    for SqlxAdminWatchlistOverviewReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminWatchlistOverviewReader + 'tx {
        SqlxAdminWatchlistOverviewReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminWatchlistOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminWatchlistOverviewReader for SqlxAdminWatchlistOverviewReader<'_> {
    async fn read_watchlist_overview(
        &mut self,
        quotas: AdminTierQuotas,
    ) -> Result<AdminWatchlistOverview, AdminOverviewReadError> {
        let row = sqlx::query_as::<_, WatchlistRow>(LIVE_SQL)
            .bind(quotas.free.map(i32::from))
            .bind(quotas.pro.map(i32::from))
            .bind(quotas.ultimate.map(i32::from))
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let stored = read_engagement_statistics(self.connection)
            .await
            .map_err(temporary)?;
        let mut overview = AdminWatchlistOverview::try_from(row).map_err(invalid)?;
        overview.alerts = stored
            .map(|row| row.watchlist_alerts())
            .transpose()
            .map_err(invalid)?;
        Ok(overview)
    }
}

fn temporary(source: sqlx::Error) -> AdminOverviewReadError {
    AdminOverviewReadError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

fn invalid(source: AdminOverviewRowMappingError) -> AdminOverviewReadError {
    AdminOverviewReadError::InvalidReadModel {
        source: box_error(source),
    }
}

#[derive(Debug, Default, sqlx::FromRow)]
struct WatchlistRow {
    total: i64,
    active: i64,
    inactive_by_user: i64,
    inactive_by_restricted_plan: i64,
    active_with_notifications: i64,
    created_last_24_hours: i64,
    created_last_7_days: i64,
    created_last_30_days: i64,
    users_with_active: i64,
    per_user_mean: Option<f64>,
    per_user_median: Option<f64>,
    per_user_p90: Option<f64>,
    per_user_max: Option<i64>,
    free_at_quota: i64,
    pro_at_quota: i64,
    ultimate_at_quota: i64,
    watched_listings: i64,
    watched_active: i64,
    watched_withdrawn: i64,
    watched_active_sold_or_unavailable: i64,
    watched_dealer: i64,
    watched_auction_house: i64,
    watched_marketplace: i64,
    watched_auction_platform: i64,
    with_multiple_watchers: i64,
    max_watchers: Option<i64>,
}

impl TryFrom<WatchlistRow> for AdminWatchlistOverview {
    type Error = AdminOverviewRowMappingError;

    fn try_from(row: WatchlistRow) -> Result<Self, Self::Error> {
        let users_with_active = count("users_with_active", row.users_with_active)?;
        let watched_listings = count("watched_listings", row.watched_listings)?;
        Ok(Self {
            entries: AdminWatchlistEntryCounts {
                total: count("total", row.total)?,
                by_state: AdminWatchlistStateCounts {
                    active: count("active", row.active)?,
                    inactive_by_user: count("inactive_by_user", row.inactive_by_user)?,
                    inactive_by_restricted_plan: count(
                        "inactive_by_restricted_plan",
                        row.inactive_by_restricted_plan,
                    )?,
                },
                active_with_notifications: count(
                    "active_with_notifications",
                    row.active_with_notifications,
                )?,
                created: windows(
                    "created",
                    row.created_last_24_hours,
                    row.created_last_7_days,
                    row.created_last_30_days,
                )?,
            },
            per_user: AdminWatchlistPerUser {
                active_entries_per_user: AdminCountDistribution {
                    mean: group_measure("per_user_mean", row.per_user_mean, users_with_active)?,
                    median: group_measure(
                        "per_user_median",
                        row.per_user_median,
                        users_with_active,
                    )?,
                    p90: group_measure("per_user_p90", row.per_user_p90, users_with_active)?,
                    max: group_count("per_user_max", row.per_user_max, users_with_active)?,
                },
                users_at_quota: AdminOverviewUserTierCounts {
                    free: count("free_at_quota", row.free_at_quota)?,
                    pro: count("pro_at_quota", row.pro_at_quota)?,
                    ultimate: count("ultimate_at_quota", row.ultimate_at_quota)?,
                },
            },
            watched_listings: AdminWatchedListings {
                total: watched_listings,
                by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                    active: count("watched_active", row.watched_active)?,
                    withdrawn: count("watched_withdrawn", row.watched_withdrawn)?,
                },
                active_sold_or_unavailable: count(
                    "watched_active_sold_or_unavailable",
                    row.watched_active_sold_or_unavailable,
                )?,
                by_source_type: ByListingSourceType {
                    dealer: count("watched_dealer", row.watched_dealer)?,
                    auction_house: count("watched_auction_house", row.watched_auction_house)?,
                    marketplace: count("watched_marketplace", row.watched_marketplace)?,
                    auction_platform: count(
                        "watched_auction_platform",
                        row.watched_auction_platform,
                    )?,
                },
                with_multiple_watchers: count(
                    "with_multiple_watchers",
                    row.with_multiple_watchers,
                )?,
                max_watchers: group_count("max_watchers", row.max_watchers, watched_listings)?,
            },
            alerts: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_an_empty_watchlist_as_zero() {
        let overview = AdminWatchlistOverview::try_from(WatchlistRow::default())
            .unwrap_or_else(|error| panic!("watchlist overview mapping failed: {error}"));

        assert_eq!(AdminWatchlistOverview::default(), overview);
    }

    #[test]
    fn should_reject_counts_that_no_valid_state_yields() {
        for invalid in [
            WatchlistRow {
                max_watchers: Some(1),
                ..WatchlistRow::default()
            },
            WatchlistRow {
                watched_listings: 1,
                ..WatchlistRow::default()
            },
            WatchlistRow {
                users_with_active: 1,
                ..WatchlistRow::default()
            },
            WatchlistRow {
                created_last_7_days: 2,
                created_last_30_days: 1,
                ..WatchlistRow::default()
            },
            WatchlistRow {
                pro_at_quota: -1,
                ..WatchlistRow::default()
            },
        ] {
            assert!(AdminWatchlistOverview::try_from(invalid).is_err());
        }
    }
}
