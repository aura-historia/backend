use super::{
    AdminOverviewUserRoleCountsData, AdminOverviewUserTierCountsData, WindowCountsData,
    WithHistoryData, authenticate, requested_history_days, respond,
};
use crate::state::AdminOverviewState;
use admin_overview_service::AdminDailyUserStatistics;
use admin_overview_service::use_cases::get_admin_user_overview::{
    AdminActiveUsers, AdminActiveUsersByTier, AdminBrowsingDestinationCounts, AdminCountryCount,
    AdminCurrencyCount, AdminIntegrationUsers, AdminLanguageCount, AdminMeasurementUnitCounts,
    AdminUserAccounts, AdminUserActivity, AdminUserDeletions, AdminUserEngagement,
    AdminUserIntegrations, AdminUserMarketingConsent, AdminUserOverview, AdminUserPreferences,
};
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;

const ADMIN_USER_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserOverviewData {
    schema_version: u8,
    accounts: AdminUserAccountsData,
    activity: AdminUserActivityData,
    marketing_consent: AdminUserMarketingConsentData,
    engagement: AdminUserEngagementData,
    integrations: AdminUserIntegrationsData,
    preferences: AdminUserPreferencesData,
    deletions: AdminUserDeletionsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserAccountsData {
    total: u64,
    by_tier: AdminOverviewUserTierCountsData,
    by_role: AdminOverviewUserRoleCountsData,
    suspended: u64,
    paying: u64,
    stripe_customers_on_free: u64,
    signups: WindowCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserActivityData {
    active: AdminActiveUsersData,
    active_by_tier: AdminActiveUsersByTierData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminActiveUsersData {
    today: u64,
    last_7_days: u64,
    last_30_days: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminActiveUsersByTierData {
    free: AdminActiveUsersData,
    pro: AdminActiveUsersData,
    ultimate: AdminActiveUsersData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserMarketingConsentData {
    with_consent: u64,
    without_consent: u64,
    with_consent_by_tier: AdminOverviewUserTierCountsData,
    granted: WindowCountsData,
    withdrawn: WindowCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserEngagementData {
    with_active_watchlist: u64,
    with_active_search_filter: u64,
    with_both: u64,
    with_neither: u64,
    with_personal_access_token: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserIntegrationsData {
    with_integration: u64,
    with_integration_used_last_7_days: u64,
    with_multiple_integrations: u64,
    without_integration: u64,
    by_integration: Vec<AdminIntegrationUsersData>,
    unlisted_integrations: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminIntegrationUsersData {
    host: String,
    name: String,
    users: u64,
    used_last_7_days: u64,
    signed_up_through: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserPreferencesData {
    by_language: Vec<AdminLanguageCountData>,
    without_language: u64,
    by_currency: Vec<AdminCurrencyCountData>,
    without_currency: u64,
    by_measurement_unit: AdminMeasurementUnitCountsData,
    without_measurement_unit: u64,
    browsing_destination: AdminBrowsingDestinationCountsData,
    showing_sensitive_content: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminLanguageCountData {
    language: &'static str,
    users: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminCurrencyCountData {
    currency: &'static str,
    users: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminMeasurementUnitCountsData {
    metric: u64,
    imperial: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminBrowsingDestinationCountsData {
    address: u64,
    by_country: Vec<AdminCountryCountData>,
    none: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminCountryCountData {
    country: &'static str,
    users: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminUserDeletionsData {
    deleted: WindowCountsData,
    provider_deletion_pending: u64,
}

impl From<AdminUserOverview> for AdminUserOverviewData {
    fn from(value: AdminUserOverview) -> Self {
        Self {
            schema_version: ADMIN_USER_OVERVIEW_SCHEMA_VERSION,
            accounts: value.accounts.into(),
            activity: value.activity.into(),
            marketing_consent: value.marketing_consent.into(),
            engagement: value.engagement.into(),
            integrations: value.integrations.into(),
            preferences: value.preferences.into(),
            deletions: value.deletions.into(),
        }
    }
}

impl From<AdminUserAccounts> for AdminUserAccountsData {
    fn from(value: AdminUserAccounts) -> Self {
        Self {
            total: value.total,
            by_tier: value.by_tier.into(),
            by_role: value.by_role.into(),
            suspended: value.suspended,
            paying: value.paying,
            stripe_customers_on_free: value.stripe_customers_on_free,
            signups: value.signups.into(),
        }
    }
}

impl From<AdminUserActivity> for AdminUserActivityData {
    fn from(value: AdminUserActivity) -> Self {
        Self {
            active: value.active.into(),
            active_by_tier: value.active_by_tier.into(),
        }
    }
}

impl From<AdminActiveUsers> for AdminActiveUsersData {
    fn from(value: AdminActiveUsers) -> Self {
        Self {
            today: value.today,
            last_7_days: value.last_7_days,
            last_30_days: value.last_30_days,
        }
    }
}

impl From<AdminActiveUsersByTier> for AdminActiveUsersByTierData {
    fn from(value: AdminActiveUsersByTier) -> Self {
        Self {
            free: value.free.into(),
            pro: value.pro.into(),
            ultimate: value.ultimate.into(),
        }
    }
}

impl From<AdminUserMarketingConsent> for AdminUserMarketingConsentData {
    fn from(value: AdminUserMarketingConsent) -> Self {
        Self {
            with_consent: value.with_consent,
            without_consent: value.without_consent,
            with_consent_by_tier: value.with_consent_by_tier.into(),
            granted: value.granted.into(),
            withdrawn: value.withdrawn.into(),
        }
    }
}

impl From<AdminUserEngagement> for AdminUserEngagementData {
    fn from(value: AdminUserEngagement) -> Self {
        Self {
            with_active_watchlist: value.with_active_watchlist,
            with_active_search_filter: value.with_active_search_filter,
            with_both: value.with_both,
            with_neither: value.with_neither,
            with_personal_access_token: value.with_personal_access_token,
        }
    }
}

impl From<AdminUserIntegrations> for AdminUserIntegrationsData {
    fn from(value: AdminUserIntegrations) -> Self {
        Self {
            with_integration: value.with_integration,
            with_integration_used_last_7_days: value.with_integration_used_last_7_days,
            with_multiple_integrations: value.with_multiple_integrations,
            without_integration: value.without_integration,
            by_integration: value.by_integration.into_iter().map(Into::into).collect(),
            unlisted_integrations: value.unlisted_integrations,
        }
    }
}

impl From<AdminIntegrationUsers> for AdminIntegrationUsersData {
    fn from(value: AdminIntegrationUsers) -> Self {
        Self {
            host: value.host,
            name: value.name,
            users: value.users,
            used_last_7_days: value.used_last_7_days,
            signed_up_through: value.signed_up_through,
        }
    }
}

impl From<AdminUserPreferences> for AdminUserPreferencesData {
    fn from(value: AdminUserPreferences) -> Self {
        Self {
            by_language: value.by_language.into_iter().map(Into::into).collect(),
            without_language: value.without_language,
            by_currency: value.by_currency.into_iter().map(Into::into).collect(),
            without_currency: value.without_currency,
            by_measurement_unit: value.by_measurement_unit.into(),
            without_measurement_unit: value.without_measurement_unit,
            browsing_destination: value.browsing_destination.into(),
            showing_sensitive_content: value.showing_sensitive_content,
        }
    }
}

impl From<AdminLanguageCount> for AdminLanguageCountData {
    fn from(value: AdminLanguageCount) -> Self {
        Self {
            language: value.language.as_str(),
            users: value.users,
        }
    }
}

impl From<AdminCurrencyCount> for AdminCurrencyCountData {
    fn from(value: AdminCurrencyCount) -> Self {
        Self {
            currency: value.currency.as_str(),
            users: value.users,
        }
    }
}

impl From<AdminMeasurementUnitCounts> for AdminMeasurementUnitCountsData {
    fn from(value: AdminMeasurementUnitCounts) -> Self {
        Self {
            metric: value.metric,
            imperial: value.imperial,
        }
    }
}

impl From<AdminBrowsingDestinationCounts> for AdminBrowsingDestinationCountsData {
    fn from(value: AdminBrowsingDestinationCounts) -> Self {
        Self {
            address: value.address,
            by_country: value.by_country.into_iter().map(Into::into).collect(),
            none: value.none,
        }
    }
}

impl From<AdminCountryCount> for AdminCountryCountData {
    fn from(value: AdminCountryCount) -> Self {
        Self {
            country: value.country.alpha2(),
            users: value.users,
        }
    }
}

impl From<AdminUserDeletions> for AdminUserDeletionsData {
    fn from(value: AdminUserDeletions) -> Self {
        Self {
            deleted: value.deleted.into(),
            provider_deletion_pending: value.provider_deletion_pending,
        }
    }
}

/// A recorded day's user figures, as the user overview's history reports them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyUserStatisticsData {
    total: u64,
    by_tier: AdminOverviewUserTierCountsData,
    suspended: u64,
    signups: u64,
    deletions: u64,
    active: AdminActiveUsersData,
    active_by_tier: AdminActiveUsersByTierData,
    with_marketing_consent: u64,
    marketing_consent_granted: u64,
    marketing_consent_withdrawn: u64,
    with_active_search_filter: u64,
    with_active_watchlist: u64,
    with_integration: u64,
    with_integration_used_last_7_days: u64,
}

impl From<AdminDailyUserStatistics> for AdminDailyUserStatisticsData {
    fn from(value: AdminDailyUserStatistics) -> Self {
        Self {
            total: value.total,
            by_tier: value.by_tier.into(),
            suspended: value.suspended,
            signups: value.signups,
            deletions: value.deletions,
            active: value.active.into(),
            active_by_tier: value.active_by_tier.into(),
            with_marketing_consent: value.with_marketing_consent,
            marketing_consent_granted: value.marketing_consent_granted,
            marketing_consent_withdrawn: value.marketing_consent_withdrawn,
            with_active_search_filter: value.with_active_search_filter,
            with_active_watchlist: value.with_active_watchlist,
            with_integration: value.with_integration,
            with_integration_used_last_7_days: value.with_integration_used_last_7_days,
        }
    }
}

pub(crate) async fn get_admin_user_overview(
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
    respond::<WithHistoryData<AdminUserOverviewData, AdminDailyUserStatisticsData>, _>(
        state
            .use_cases
            .get_user_overview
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
        GetAdminUserOverviewUseCase,
        use_cases::{
            get_admin_overview::AdminOverviewUserTierCounts,
            get_admin_user_overview::AdminUserOverviewWithHistory,
        },
    };
    use application::operation_context::OperationContext;
    use axum::http::StatusCode;
    use geo::CountryCode;
    use localization::Language;
    use money::Currency;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// Returns its overview with [`history`] of [`day`], recording the history days it was asked
    /// for.
    struct Fixed(AdminUserOverview, Arc<Mutex<Vec<u16>>>);

    impl Fixed {
        fn new(overview: AdminUserOverview) -> Self {
            Self(overview, Arc::default())
        }
    }

    #[async_trait::async_trait]
    impl GetAdminUserOverviewUseCase for Fixed {
        async fn execute(
            &self,
            _: &OperationContext,
            history_days: AdminHistoryDays,
        ) -> Result<AdminUserOverviewWithHistory, AdminOverviewQueryError> {
            self.1
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(history_days.get());
            Ok(AdminOverviewWithHistory {
                overview: self.0.clone(),
                history: history(day()),
            })
        }
    }

    fn day() -> AdminDailyUserStatistics {
        AdminDailyUserStatistics {
            total: 11,
            by_tier: AdminOverviewUserTierCounts {
                free: 8,
                pro: 2,
                ultimate: 1,
            },
            suspended: 1,
            signups: 2,
            deletions: 1,
            active: AdminActiveUsers {
                today: 3,
                last_7_days: 5,
                last_30_days: 9,
            },
            active_by_tier: AdminActiveUsersByTier {
                pro: AdminActiveUsers {
                    today: 1,
                    last_7_days: 1,
                    last_30_days: 2,
                },
                ..Default::default()
            },
            with_marketing_consent: 4,
            marketing_consent_granted: 1,
            marketing_consent_withdrawn: 2,
            with_active_search_filter: 6,
            with_active_watchlist: 5,
            with_integration: 3,
            with_integration_used_last_7_days: 2,
        }
    }

    async fn requested_history_days(query: &str) -> (StatusCode, serde_json::Value, Vec<u16>) {
        let use_case = Fixed::new(AdminUserOverview::default());
        let requested = Arc::clone(&use_case.1);
        let router = test_router(AdminOverviewUseCases {
            get_user_overview: Arc::new(use_case),
            ..unused_use_cases()
        });

        let (status, body) = get(router, &format!("/v1/admin/users/overview{query}")).await;

        let requested = requested
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        (status, body, requested)
    }

    #[tokio::test]
    async fn should_read_the_requested_history_days_or_thirty_by_default() {
        for (query, days) in [("", 30), ("?historyDays=1", 1), ("?historyDays=365", 365)] {
            let (status, _, requested) = requested_history_days(query).await;

            assert_eq!(StatusCode::OK, status, "{query}");
            assert_eq!(vec![days], requested, "{query}");
        }
    }

    #[tokio::test]
    async fn should_reject_history_days_outside_one_to_a_year_without_reading() {
        for query in [
            "?historyDays=0",
            "?historyDays=366",
            "?historyDays=-1",
            "?historyDays=week",
        ] {
            let (status, body, requested) = requested_history_days(query).await;

            assert_eq!(StatusCode::BAD_REQUEST, status, "{query}");
            assert_eq!(json!("BAD_QUERY_PARAMETER_VALUE"), body["error"], "{query}");
            assert_eq!(json!("historyDays"), body["source"]["field"], "{query}");
            assert!(requested.is_empty(), "{query}");
        }
    }

    #[tokio::test]
    async fn should_return_versioned_user_counts() {
        let router = test_router(AdminOverviewUseCases {
            get_user_overview: Arc::new(Fixed::new(AdminUserOverview {
                accounts: AdminUserAccounts {
                    total: 4,
                    signups: AdminWindowCounts {
                        last_24_hours: 1,
                        last_7_days: 2,
                        last_30_days: 3,
                    },
                    ..Default::default()
                },
                activity: AdminUserActivity {
                    active: AdminActiveUsers {
                        today: 1,
                        last_7_days: 2,
                        last_30_days: 3,
                    },
                    active_by_tier: AdminActiveUsersByTier {
                        free: AdminActiveUsers {
                            today: 1,
                            last_7_days: 2,
                            last_30_days: 3,
                        },
                        ..Default::default()
                    },
                },
                marketing_consent: AdminUserMarketingConsent {
                    with_consent: 1,
                    without_consent: 3,
                    with_consent_by_tier: AdminOverviewUserTierCounts {
                        pro: 1,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                integrations: AdminUserIntegrations {
                    with_integration: 1,
                    without_integration: 3,
                    by_integration: vec![AdminIntegrationUsers {
                        host: "chatgpt.com".to_owned(),
                        name: "ChatGPT".to_owned(),
                        users: 1,
                        used_last_7_days: 1,
                        signed_up_through: 1,
                    }],
                    ..Default::default()
                },
                preferences: AdminUserPreferences {
                    by_language: vec![AdminLanguageCount {
                        language: Language::De,
                        users: 2,
                    }],
                    by_currency: vec![AdminCurrencyCount {
                        currency: Currency::Eur,
                        users: 1,
                    }],
                    browsing_destination: AdminBrowsingDestinationCounts {
                        address: 1,
                        by_country: vec![AdminCountryCount {
                            country: CountryCode::AUT,
                            users: 1,
                        }],
                        none: 2,
                    },
                    ..Default::default()
                },
                ..Default::default()
            })),
            ..unused_use_cases()
        });

        let (status, body) = get(router, "/v1/admin/users/overview").await;

        assert_eq!(StatusCode::OK, status);
        let zero_windows = json!({ "last24Hours": 0, "last7Days": 0, "last30Days": 0 });
        assert_eq!(
            json!({
                "schemaVersion": 1,
                "accounts": {
                    "total": 4,
                    "byTier": { "free": 0, "pro": 0, "ultimate": 0 },
                    "byRole": { "user": 0, "admin": 0 },
                    "suspended": 0,
                    "paying": 0,
                    "stripeCustomersOnFree": 0,
                    "signups": { "last24Hours": 1, "last7Days": 2, "last30Days": 3 }
                },
                "activity": {
                    "active": { "today": 1, "last7Days": 2, "last30Days": 3 },
                    "activeByTier": {
                        "free": { "today": 1, "last7Days": 2, "last30Days": 3 },
                        "pro": { "today": 0, "last7Days": 0, "last30Days": 0 },
                        "ultimate": { "today": 0, "last7Days": 0, "last30Days": 0 }
                    }
                },
                "marketingConsent": {
                    "withConsent": 1,
                    "withoutConsent": 3,
                    "withConsentByTier": { "free": 0, "pro": 1, "ultimate": 0 },
                    "granted": zero_windows,
                    "withdrawn": zero_windows
                },
                "engagement": {
                    "withActiveWatchlist": 0,
                    "withActiveSearchFilter": 0,
                    "withBoth": 0,
                    "withNeither": 0,
                    "withPersonalAccessToken": 0
                },
                "integrations": {
                    "withIntegration": 1,
                    "withIntegrationUsedLast7Days": 0,
                    "withMultipleIntegrations": 0,
                    "withoutIntegration": 3,
                    "byIntegration": [{
                        "host": "chatgpt.com",
                        "name": "ChatGPT",
                        "users": 1,
                        "usedLast7Days": 1,
                        "signedUpThrough": 1
                    }],
                    "unlistedIntegrations": 0
                },
                "preferences": {
                    "byLanguage": [{ "language": "de", "users": 2 }],
                    "withoutLanguage": 0,
                    "byCurrency": [{ "currency": "EUR", "users": 1 }],
                    "withoutCurrency": 0,
                    "byMeasurementUnit": { "metric": 0, "imperial": 0 },
                    "withoutMeasurementUnit": 0,
                    "browsingDestination": {
                        "address": 1,
                        "byCountry": [{ "country": "AT", "users": 1 }],
                        "none": 2
                    },
                    "showingSensitiveContent": 0
                },
                "deletions": { "deleted": zero_windows, "providerDeletionPending": 0 },
                "history": history_json(json!({
                    "total": 11,
                    "byTier": { "free": 8, "pro": 2, "ultimate": 1 },
                    "suspended": 1,
                    "signups": 2,
                    "deletions": 1,
                    "active": { "today": 3, "last7Days": 5, "last30Days": 9 },
                    "activeByTier": {
                        "free": { "today": 0, "last7Days": 0, "last30Days": 0 },
                        "pro": { "today": 1, "last7Days": 1, "last30Days": 2 },
                        "ultimate": { "today": 0, "last7Days": 0, "last30Days": 0 }
                    },
                    "withMarketingConsent": 4,
                    "marketingConsentGranted": 1,
                    "marketingConsentWithdrawn": 2,
                    "withActiveSearchFilter": 6,
                    "withActiveWatchlist": 5,
                    "withIntegration": 3,
                    "withIntegrationUsedLast7Days": 2
                }))
            }),
            body
        );
    }
}
