use super::{
    AdminOverviewProductListingLifecycleCountsData, AdminOverviewUserTierCountsData,
    CountDistributionData, ListingSourceTypeData, WindowCountsData, WithHistoryData, authenticate,
    requested_history_days, respond,
};
use crate::state::AdminOverviewState;
use admin_overview_service::AdminDailyWatchlistStatistics;
use admin_overview_service::use_cases::get_admin_watchlist_overview::{
    AdminWatchedListings, AdminWatchlistAlerts, AdminWatchlistEntryCounts, AdminWatchlistOverview,
    AdminWatchlistPerUser, AdminWatchlistStateCounts,
};
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;
use time::OffsetDateTime;

const ADMIN_WATCHLIST_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchlistOverviewData {
    schema_version: u8,
    entries: AdminWatchlistEntryCountsData,
    per_user: AdminWatchlistPerUserData,
    watched_listings: AdminWatchedListingsData,
    /// Omitted until the first calculation is stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    alerts: Option<AdminWatchlistAlertsData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchlistEntryCountsData {
    total: u64,
    by_state: AdminWatchlistStateCountsData,
    active_with_notifications: u64,
    created: WindowCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchlistStateCountsData {
    active: u64,
    inactive_by_user: u64,
    inactive_by_restricted_plan: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchlistPerUserData {
    active_entries_per_user: CountDistributionData,
    users_at_quota: AdminOverviewUserTierCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchedListingsData {
    total: u64,
    by_lifecycle: AdminOverviewProductListingLifecycleCountsData,
    active_sold_or_unavailable: u64,
    by_source_type: ListingSourceTypeData<u64>,
    with_multiple_watchers: u64,
    max_watchers: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminWatchlistAlertsData {
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    price_changed: WindowCountsData,
    availability_changed: WindowCountsData,
}

impl From<AdminWatchlistOverview> for AdminWatchlistOverviewData {
    fn from(value: AdminWatchlistOverview) -> Self {
        Self {
            schema_version: ADMIN_WATCHLIST_OVERVIEW_SCHEMA_VERSION,
            entries: value.entries.into(),
            per_user: value.per_user.into(),
            watched_listings: value.watched_listings.into(),
            alerts: value.alerts.map(Into::into),
        }
    }
}

impl From<AdminWatchlistEntryCounts> for AdminWatchlistEntryCountsData {
    fn from(value: AdminWatchlistEntryCounts) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
            active_with_notifications: value.active_with_notifications,
            created: value.created.into(),
        }
    }
}

impl From<AdminWatchlistStateCounts> for AdminWatchlistStateCountsData {
    fn from(value: AdminWatchlistStateCounts) -> Self {
        Self {
            active: value.active,
            inactive_by_user: value.inactive_by_user,
            inactive_by_restricted_plan: value.inactive_by_restricted_plan,
        }
    }
}

impl From<AdminWatchlistPerUser> for AdminWatchlistPerUserData {
    fn from(value: AdminWatchlistPerUser) -> Self {
        Self {
            active_entries_per_user: value.active_entries_per_user.into(),
            users_at_quota: value.users_at_quota.into(),
        }
    }
}

impl From<AdminWatchedListings> for AdminWatchedListingsData {
    fn from(value: AdminWatchedListings) -> Self {
        Self {
            total: value.total,
            by_lifecycle: value.by_lifecycle.into(),
            active_sold_or_unavailable: value.active_sold_or_unavailable,
            by_source_type: value.by_source_type.into(),
            with_multiple_watchers: value.with_multiple_watchers,
            max_watchers: value.max_watchers,
        }
    }
}

impl From<AdminWatchlistAlerts> for AdminWatchlistAlertsData {
    fn from(value: AdminWatchlistAlerts) -> Self {
        Self {
            as_of: value.as_of,
            price_changed: value.price_changed.into(),
            availability_changed: value.availability_changed.into(),
        }
    }
}

/// A recorded day's watchlist figures, as the watchlist overview's history reports them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyWatchlistStatisticsData {
    total: u64,
    by_state: AdminWatchlistStateCountsData,
    active_with_notifications: u64,
    created: u64,
    watched_listings: u64,
    watched_listings_active_sold_or_unavailable: u64,
    price_changed_alerts: u64,
    availability_changed_alerts: u64,
}

impl From<AdminDailyWatchlistStatistics> for AdminDailyWatchlistStatisticsData {
    fn from(value: AdminDailyWatchlistStatistics) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
            active_with_notifications: value.active_with_notifications,
            created: value.created,
            watched_listings: value.watched_listings,
            watched_listings_active_sold_or_unavailable: value
                .watched_listings_active_sold_or_unavailable,
            price_changed_alerts: value.price_changed_alerts,
            availability_changed_alerts: value.availability_changed_alerts,
        }
    }
}

pub(crate) async fn get_admin_watchlist_overview(
    State(state): State<AdminOverviewState>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return *response,
    };
    let history_days = match requested_history_days(raw_query.as_deref()) {
        Ok(history_days) => history_days,
        Err(response) => return *response,
    };
    respond::<WithHistoryData<AdminWatchlistOverviewData, AdminDailyWatchlistStatisticsData>, _>(
        state
            .use_cases
            .get_watchlist_overview
            .execute(&context, history_days)
            .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_overview::test_support::{
        get, history, history_json, test_router, unused_use_cases,
    };
    use crate::state::AdminOverviewUseCases;
    use admin_overview_service::{
        AdminHistoryDays, AdminOverviewQueryError, AdminOverviewWithHistory, AdminWindowCounts,
        ByListingSourceType, GetAdminWatchlistOverviewUseCase,
        use_cases::get_admin_watchlist_overview::AdminWatchlistOverviewWithHistory,
    };
    use application::operation_context::OperationContext;
    use axum::http::StatusCode;
    use serde_json::json;
    use std::sync::Arc;
    use time::macros::datetime;

    struct Fixed(AdminWatchlistOverview);

    #[async_trait::async_trait]
    impl GetAdminWatchlistOverviewUseCase for Fixed {
        async fn execute(
            &self,
            _: &OperationContext,
            _: AdminHistoryDays,
        ) -> Result<AdminWatchlistOverviewWithHistory, AdminOverviewQueryError> {
            Ok(AdminOverviewWithHistory {
                overview: self.0.clone(),
                history: history(AdminDailyWatchlistStatistics {
                    total: 14,
                    by_state: AdminWatchlistStateCounts {
                        active: 11,
                        inactive_by_user: 2,
                        inactive_by_restricted_plan: 1,
                    },
                    active_with_notifications: 8,
                    created: 3,
                    watched_listings: 9,
                    watched_listings_active_sold_or_unavailable: 2,
                    price_changed_alerts: 4,
                    availability_changed_alerts: 1,
                }),
            })
        }
    }

    #[tokio::test]
    async fn should_return_watched_listings_and_stored_alerts() {
        let router = test_router(AdminOverviewUseCases {
            get_watchlist_overview: Arc::new(Fixed(AdminWatchlistOverview {
                watched_listings: AdminWatchedListings {
                    total: 3,
                    by_source_type: ByListingSourceType {
                        dealer: 2,
                        auction_house: 1,
                        ..Default::default()
                    },
                    with_multiple_watchers: 1,
                    max_watchers: 2,
                    ..Default::default()
                },
                alerts: Some(AdminWatchlistAlerts {
                    as_of: datetime!(2026-11-29 06:00 UTC),
                    price_changed: AdminWindowCounts {
                        last_24_hours: 1,
                        last_7_days: 2,
                        last_30_days: 5,
                    },
                    availability_changed: AdminWindowCounts::default(),
                }),
                ..Default::default()
            })),
            ..unused_use_cases()
        });

        let (status, body) = get(router, "/v1/admin/watchlist/overview").await;

        assert_eq!(StatusCode::OK, status);
        assert_eq!(json!(1), body["schemaVersion"]);
        assert_eq!(
            json!({
                "total": 3,
                "byLifecycle": { "active": 0, "withdrawn": 0 },
                "activeSoldOrUnavailable": 0,
                "bySourceType": {
                    "dealer": 2, "auctionHouse": 1, "marketplace": 0, "auctionPlatform": 0
                },
                "withMultipleWatchers": 1,
                "maxWatchers": 2
            }),
            body["watchedListings"]
        );
        assert_eq!(
            json!({
                "asOf": "2026-11-29T06:00:00Z",
                "priceChanged": { "last24Hours": 1, "last7Days": 2, "last30Days": 5 },
                "availabilityChanged": { "last24Hours": 0, "last7Days": 0, "last30Days": 0 }
            }),
            body["alerts"]
        );
        assert_eq!(
            json!({ "free": 0, "pro": 0, "ultimate": 0 }),
            body["perUser"]["usersAtQuota"]
        );
        assert_eq!(
            history_json(json!({
                "total": 14,
                "byState": { "active": 11, "inactiveByUser": 2, "inactiveByRestrictedPlan": 1 },
                "activeWithNotifications": 8,
                "created": 3,
                "watchedListings": 9,
                "watchedListingsActiveSoldOrUnavailable": 2,
                "priceChangedAlerts": 4,
                "availabilityChangedAlerts": 1
            })),
            body["history"]
        );
    }
}
