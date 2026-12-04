use super::{
    AdminOverviewUserTierCountsData, CountDistributionData, WindowCountsData, WithHistoryData,
    authenticate, requested_history_days, respond,
};
use crate::state::AdminOverviewState;
use admin_overview_service::AdminDailySearchFilterStatistics;
use admin_overview_service::use_cases::get_admin_search_filter_overview::{
    AdminIntentTranslationCounts, AdminMatchFeedback, AdminMatchFeedbackStatistics,
    AdminSearchFilterComposition, AdminSearchFilterCounts, AdminSearchFilterLanguageCount,
    AdminSearchFilterMatchStatistics, AdminSearchFilterMatching, AdminSearchFilterMatchingRun,
    AdminSearchFilterMatchingRunStatus, AdminSearchFilterOverview, AdminSearchFilterStateCounts,
    AdminSearchFiltersPerUser, ByMatchingEvidencePolicy,
};
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;
use time::OffsetDateTime;

const ADMIN_SEARCH_FILTER_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterOverviewData {
    schema_version: u8,
    filters: AdminSearchFilterCountsData,
    per_user: AdminSearchFiltersPerUserData,
    composition: AdminSearchFilterCompositionData,
    matching: AdminSearchFilterMatchingData,
    /// Omitted until the first calculation is stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    match_statistics: Option<AdminSearchFilterMatchStatisticsData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MatchingEvidencePolicyData<T> {
    text_only: T,
    text_and_one_image: T,
    enhanced_text_and_four_images: T,
}

impl<T, U: Into<T>> From<ByMatchingEvidencePolicy<U>> for MatchingEvidencePolicyData<T> {
    fn from(value: ByMatchingEvidencePolicy<U>) -> Self {
        Self {
            text_only: value.text_only.into(),
            text_and_one_image: value.text_and_one_image.into(),
            enhanced_text_and_four_images: value.enhanced_text_and_four_images.into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterCountsData {
    total: u64,
    by_state: AdminSearchFilterStateCountsData,
    active_with_notifications: u64,
    active_by_matching_evidence_policy: MatchingEvidencePolicyData<u64>,
    active_by_language: Vec<AdminSearchFilterLanguageCountData>,
    created: WindowCountsData,
    intent_translation: AdminIntentTranslationCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterStateCountsData {
    active: u64,
    inactive_by_user: u64,
    inactive_by_restricted_plan: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterLanguageCountData {
    language: &'static str,
    filters: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminIntentTranslationCountsData {
    pending: u64,
    failed: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFiltersPerUserData {
    active_filters_per_user: CountDistributionData,
    users_at_quota: AdminOverviewUserTierCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterCompositionData {
    text: u64,
    enhanced_description: u64,
    price: u64,
    availability: u64,
    geography: u64,
    shipping: u64,
    listing_sources: u64,
    excluded_listing_sources: u64,
    auctions: u64,
    listing_dates: u64,
    lot_dates: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterMatchingData {
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_run: Option<AdminSearchFilterMatchingRunData>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    last_completed_run_window_end: Option<OffsetDateTime>,
    interrupted_runs_last_30_days: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterMatchingRunData {
    #[serde(with = "time::serde::rfc3339")]
    window_end: OffsetDateTime,
    status: AdminSearchFilterMatchingRunStatusData,
    filters: u64,
    failed_filters: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum AdminSearchFilterMatchingRunStatusData {
    Running,
    Completed,
    Interrupted,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminSearchFilterMatchStatisticsData {
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    total: u64,
    created: WindowCountsData,
    per_active_filter_last_7_days: CountDistributionData,
    active_filters_without_matches_last_30_days: u64,
    feedback_last_30_days: AdminMatchFeedbackStatisticsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminMatchFeedbackStatisticsData {
    all: AdminMatchFeedbackData,
    by_matching_evidence_policy: MatchingEvidencePolicyData<AdminMatchFeedbackData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminMatchFeedbackData {
    positive: u64,
    negative: u64,
    none: u64,
}

impl From<AdminSearchFilterOverview> for AdminSearchFilterOverviewData {
    fn from(value: AdminSearchFilterOverview) -> Self {
        Self {
            schema_version: ADMIN_SEARCH_FILTER_OVERVIEW_SCHEMA_VERSION,
            filters: value.filters.into(),
            per_user: value.per_user.into(),
            composition: value.composition.into(),
            matching: value.matching.into(),
            match_statistics: value.match_statistics.map(Into::into),
        }
    }
}

impl From<AdminSearchFilterCounts> for AdminSearchFilterCountsData {
    fn from(value: AdminSearchFilterCounts) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
            active_with_notifications: value.active_with_notifications,
            active_by_matching_evidence_policy: value.active_by_matching_evidence_policy.into(),
            active_by_language: value
                .active_by_language
                .into_iter()
                .map(Into::into)
                .collect(),
            created: value.created.into(),
            intent_translation: value.intent_translation.into(),
        }
    }
}

impl From<AdminSearchFilterStateCounts> for AdminSearchFilterStateCountsData {
    fn from(value: AdminSearchFilterStateCounts) -> Self {
        Self {
            active: value.active,
            inactive_by_user: value.inactive_by_user,
            inactive_by_restricted_plan: value.inactive_by_restricted_plan,
        }
    }
}

impl From<AdminSearchFilterLanguageCount> for AdminSearchFilterLanguageCountData {
    fn from(value: AdminSearchFilterLanguageCount) -> Self {
        Self {
            language: value.language.as_str(),
            filters: value.filters,
        }
    }
}

impl From<AdminIntentTranslationCounts> for AdminIntentTranslationCountsData {
    fn from(value: AdminIntentTranslationCounts) -> Self {
        Self {
            pending: value.pending,
            failed: value.failed,
        }
    }
}

impl From<AdminSearchFiltersPerUser> for AdminSearchFiltersPerUserData {
    fn from(value: AdminSearchFiltersPerUser) -> Self {
        Self {
            active_filters_per_user: value.active_filters_per_user.into(),
            users_at_quota: value.users_at_quota.into(),
        }
    }
}

impl From<AdminSearchFilterComposition> for AdminSearchFilterCompositionData {
    fn from(value: AdminSearchFilterComposition) -> Self {
        Self {
            text: value.text,
            enhanced_description: value.enhanced_description,
            price: value.price,
            availability: value.availability,
            geography: value.geography,
            shipping: value.shipping,
            listing_sources: value.listing_sources,
            excluded_listing_sources: value.excluded_listing_sources,
            auctions: value.auctions,
            listing_dates: value.listing_dates,
            lot_dates: value.lot_dates,
        }
    }
}

impl From<AdminSearchFilterMatching> for AdminSearchFilterMatchingData {
    fn from(value: AdminSearchFilterMatching) -> Self {
        Self {
            latest_run: value.latest_run.map(Into::into),
            last_completed_run_window_end: value.last_completed_run_window_end,
            interrupted_runs_last_30_days: value.interrupted_runs_last_30_days,
        }
    }
}

impl From<AdminSearchFilterMatchingRun> for AdminSearchFilterMatchingRunData {
    fn from(value: AdminSearchFilterMatchingRun) -> Self {
        Self {
            window_end: value.window_end,
            status: match value.status {
                AdminSearchFilterMatchingRunStatus::Running => {
                    AdminSearchFilterMatchingRunStatusData::Running
                }
                AdminSearchFilterMatchingRunStatus::Completed => {
                    AdminSearchFilterMatchingRunStatusData::Completed
                }
                AdminSearchFilterMatchingRunStatus::Interrupted => {
                    AdminSearchFilterMatchingRunStatusData::Interrupted
                }
            },
            filters: value.filters,
            failed_filters: value.failed_filters,
        }
    }
}

impl From<AdminSearchFilterMatchStatistics> for AdminSearchFilterMatchStatisticsData {
    fn from(value: AdminSearchFilterMatchStatistics) -> Self {
        Self {
            as_of: value.as_of,
            total: value.total,
            created: value.created.into(),
            per_active_filter_last_7_days: value.per_active_filter_last_7_days.into(),
            active_filters_without_matches_last_30_days: value
                .active_filters_without_matches_last_30_days,
            feedback_last_30_days: value.feedback_last_30_days.into(),
        }
    }
}

impl From<AdminMatchFeedbackStatistics> for AdminMatchFeedbackStatisticsData {
    fn from(value: AdminMatchFeedbackStatistics) -> Self {
        Self {
            all: value.all.into(),
            by_matching_evidence_policy: value.by_matching_evidence_policy.into(),
        }
    }
}

impl From<AdminMatchFeedback> for AdminMatchFeedbackData {
    fn from(value: AdminMatchFeedback) -> Self {
        Self {
            positive: value.positive,
            negative: value.negative,
            none: value.none,
        }
    }
}

/// A recorded day's saved-search figures, as the saved-search overview's history reports them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailySearchFilterStatisticsData {
    total: u64,
    by_state: AdminSearchFilterStateCountsData,
    active_with_notifications: u64,
    active_by_matching_evidence_policy: MatchingEvidencePolicyData<u64>,
    created: u64,
    matches_created: u64,
    match_feedback_last_30_days: AdminMatchFeedbackData,
    /// Omitted for a day without a matching run whose window ended within it.
    #[serde(skip_serializing_if = "Option::is_none")]
    matching_run: Option<AdminSearchFilterMatchingRunData>,
}

impl From<AdminDailySearchFilterStatistics> for AdminDailySearchFilterStatisticsData {
    fn from(value: AdminDailySearchFilterStatistics) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
            active_with_notifications: value.active_with_notifications,
            active_by_matching_evidence_policy: value.active_by_matching_evidence_policy.into(),
            created: value.created,
            matches_created: value.matches_created,
            match_feedback_last_30_days: value.match_feedback_last_30_days.into(),
            matching_run: value.matching_run.map(Into::into),
        }
    }
}

pub(crate) async fn get_admin_search_filter_overview(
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
    respond::<WithHistoryData<AdminSearchFilterOverviewData, AdminDailySearchFilterStatisticsData>, _>(
        state
            .use_cases
            .get_search_filter_overview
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
        AdminCountDistribution, AdminHistoryDays, AdminOverviewQueryError,
        AdminOverviewWithHistory, AdminWindowCounts, GetAdminSearchFilterOverviewUseCase,
        use_cases::get_admin_search_filter_overview::AdminSearchFilterOverviewWithHistory,
    };
    use application::operation_context::OperationContext;
    use axum::http::StatusCode;
    use localization::Language;
    use serde_json::json;
    use std::sync::Arc;
    use time::macros::datetime;

    struct Fixed(AdminSearchFilterOverview);

    #[async_trait::async_trait]
    impl GetAdminSearchFilterOverviewUseCase for Fixed {
        async fn execute(
            &self,
            _: &OperationContext,
            _: AdminHistoryDays,
        ) -> Result<AdminSearchFilterOverviewWithHistory, AdminOverviewQueryError> {
            Ok(AdminOverviewWithHistory {
                overview: self.0.clone(),
                history: history(AdminDailySearchFilterStatistics {
                    total: 9,
                    by_state: AdminSearchFilterStateCounts {
                        active: 6,
                        inactive_by_user: 2,
                        inactive_by_restricted_plan: 1,
                    },
                    active_with_notifications: 4,
                    active_by_matching_evidence_policy: ByMatchingEvidencePolicy {
                        text_only: 5,
                        text_and_one_image: 1,
                        enhanced_text_and_four_images: 0,
                    },
                    created: 2,
                    matches_created: 7,
                    match_feedback_last_30_days: AdminMatchFeedback {
                        positive: 3,
                        negative: 1,
                        none: 20,
                    },
                    matching_run: Some(AdminSearchFilterMatchingRun {
                        window_end: datetime!(2026-12-03 03:00 UTC),
                        status: AdminSearchFilterMatchingRunStatus::Completed,
                        filters: 6,
                        failed_filters: 1,
                    }),
                }),
            })
        }
    }

    async fn overview_body(overview: AdminSearchFilterOverview) -> serde_json::Value {
        let router = test_router(AdminOverviewUseCases {
            get_search_filter_overview: Arc::new(Fixed(overview)),
            ..unused_use_cases()
        });
        let (status, body) = get(router, "/v1/admin/search-filters/overview").await;
        assert_eq!(StatusCode::OK, status);
        body
    }

    #[tokio::test]
    async fn should_omit_match_statistics_and_runs_before_they_exist() {
        let body = overview_body(AdminSearchFilterOverview {
            filters: AdminSearchFilterCounts {
                total: 2,
                active_by_language: vec![AdminSearchFilterLanguageCount {
                    language: Language::De,
                    filters: 2,
                }],
                ..Default::default()
            },
            ..Default::default()
        })
        .await;

        assert_eq!(json!(1), body["schemaVersion"]);
        assert_eq!(json!(2), body["filters"]["total"]);
        assert_eq!(
            json!([{ "language": "de", "filters": 2 }]),
            body["filters"]["activeByLanguage"]
        );
        assert_eq!(
            json!({ "textOnly": 0, "textAndOneImage": 0, "enhancedTextAndFourImages": 0 }),
            body["filters"]["activeByMatchingEvidencePolicy"]
        );
        assert_eq!(json!({ "interruptedRunsLast30Days": 0 }), body["matching"]);
        assert_eq!(None, body.get("matchStatistics"));
    }

    #[tokio::test]
    async fn should_report_each_recorded_day_of_the_history() {
        let body = overview_body(AdminSearchFilterOverview::default()).await;

        assert_eq!(
            history_json(json!({
                "total": 9,
                "byState": { "active": 6, "inactiveByUser": 2, "inactiveByRestrictedPlan": 1 },
                "activeWithNotifications": 4,
                "activeByMatchingEvidencePolicy": {
                    "textOnly": 5, "textAndOneImage": 1, "enhancedTextAndFourImages": 0
                },
                "created": 2,
                "matchesCreated": 7,
                "matchFeedbackLast30Days": { "positive": 3, "negative": 1, "none": 20 },
                "matchingRun": {
                    "windowEnd": "2026-12-03T03:00:00Z",
                    "status": "COMPLETED",
                    "filters": 6,
                    "failedFilters": 1
                }
            })),
            body["history"]
        );
    }

    #[tokio::test]
    async fn should_return_the_latest_run_and_stored_match_statistics() {
        let feedback = AdminMatchFeedback {
            positive: 3,
            negative: 1,
            none: 2,
        };
        let body = overview_body(AdminSearchFilterOverview {
            matching: AdminSearchFilterMatching {
                latest_run: Some(AdminSearchFilterMatchingRun {
                    window_end: datetime!(2026-11-29 00:00 UTC),
                    status: AdminSearchFilterMatchingRunStatus::Interrupted,
                    filters: 4,
                    failed_filters: 1,
                }),
                last_completed_run_window_end: Some(datetime!(2026-11-28 00:00 UTC)),
                interrupted_runs_last_30_days: 1,
            },
            match_statistics: Some(AdminSearchFilterMatchStatistics {
                as_of: datetime!(2026-11-29 06:00 UTC),
                total: 9,
                created: AdminWindowCounts {
                    last_24_hours: 1,
                    last_7_days: 4,
                    last_30_days: 6,
                },
                per_active_filter_last_7_days: AdminCountDistribution {
                    mean: 2.0,
                    median: 1.5,
                    p90: 3.7,
                    max: 4,
                },
                active_filters_without_matches_last_30_days: 1,
                feedback_last_30_days: AdminMatchFeedbackStatistics {
                    all: feedback,
                    by_matching_evidence_policy: ByMatchingEvidencePolicy {
                        text_only: feedback,
                        ..Default::default()
                    },
                },
            }),
            ..Default::default()
        })
        .await;

        assert_eq!(
            json!({
                "latestRun": {
                    "windowEnd": "2026-11-29T00:00:00Z",
                    "status": "INTERRUPTED",
                    "filters": 4,
                    "failedFilters": 1
                },
                "lastCompletedRunWindowEnd": "2026-11-28T00:00:00Z",
                "interruptedRunsLast30Days": 1
            }),
            body["matching"]
        );
        let none = json!({ "positive": 0, "negative": 0, "none": 0 });
        assert_eq!(
            json!({
                "asOf": "2026-11-29T06:00:00Z",
                "total": 9,
                "created": { "last24Hours": 1, "last7Days": 4, "last30Days": 6 },
                "perActiveFilterLast7Days": { "mean": 2.0, "median": 1.5, "p90": 3.7, "max": 4 },
                "activeFiltersWithoutMatchesLast30Days": 1,
                "feedbackLast30Days": {
                    "all": { "positive": 3, "negative": 1, "none": 2 },
                    "byMatchingEvidencePolicy": {
                        "textOnly": { "positive": 3, "negative": 1, "none": 2 },
                        "textAndOneImage": none,
                        "enhancedTextAndFourImages": none
                    }
                }
            }),
            body["matchStatistics"]
        );
    }
}
