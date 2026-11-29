//! The stored saved-search match and watchlist alert statistics: one row, written by the
//! refresher and read by the saved-search and watchlist overviews. The calculation yields the
//! row's columns under the same names, so one row type and one mapping serve both.

use crate::row_mapping::{
    AdminOverviewRowMappingError, count, group_count, group_measure, windows,
};
use admin_overview_service::{
    AdminCountDistribution,
    use_cases::{
        get_admin_search_filter_overview::{
            AdminMatchFeedback, AdminMatchFeedbackStatistics, AdminSearchFilterMatchStatistics,
            ByMatchingEvidencePolicy,
        },
        get_admin_watchlist_overview::AdminWatchlistAlerts,
    },
};
use time::OffsetDateTime;

const READ_SQL: &str = "SELECT as_of, search_filter_matches, search_filter_matches_last_24_hours, search_filter_matches_last_7_days, search_filter_matches_last_30_days, active_search_filters, matches_per_active_search_filter_mean, matches_per_active_search_filter_median, matches_per_active_search_filter_p90, matches_per_active_search_filter_max, active_search_filters_without_matches_last_30_days, text_only_positive_feedback, text_only_negative_feedback, text_only_without_feedback, text_and_one_image_positive_feedback, text_and_one_image_negative_feedback, text_and_one_image_without_feedback, enhanced_text_and_four_images_positive_feedback, enhanced_text_and_four_images_negative_feedback, enhanced_text_and_four_images_without_feedback, watchlist_price_changed_last_24_hours, watchlist_price_changed_last_7_days, watchlist_price_changed_last_30_days, watchlist_availability_changed_last_24_hours, watchlist_availability_changed_last_7_days, watchlist_availability_changed_last_30_days FROM admin_user_engagement_statistics";

/// One calculation of the statistics, as stored and as calculated.
#[derive(Debug, Clone, Default, sqlx::FromRow)]
pub(crate) struct EngagementStatisticsRow {
    pub(crate) as_of: Option<OffsetDateTime>,
    pub(crate) search_filter_matches: i64,
    pub(crate) search_filter_matches_last_24_hours: i64,
    pub(crate) search_filter_matches_last_7_days: i64,
    pub(crate) search_filter_matches_last_30_days: i64,
    pub(crate) active_search_filters: i64,
    pub(crate) matches_per_active_search_filter_mean: Option<f64>,
    pub(crate) matches_per_active_search_filter_median: Option<f64>,
    pub(crate) matches_per_active_search_filter_p90: Option<f64>,
    pub(crate) matches_per_active_search_filter_max: Option<i64>,
    pub(crate) active_search_filters_without_matches_last_30_days: i64,
    pub(crate) text_only_positive_feedback: i64,
    pub(crate) text_only_negative_feedback: i64,
    pub(crate) text_only_without_feedback: i64,
    pub(crate) text_and_one_image_positive_feedback: i64,
    pub(crate) text_and_one_image_negative_feedback: i64,
    pub(crate) text_and_one_image_without_feedback: i64,
    pub(crate) enhanced_text_and_four_images_positive_feedback: i64,
    pub(crate) enhanced_text_and_four_images_negative_feedback: i64,
    pub(crate) enhanced_text_and_four_images_without_feedback: i64,
    pub(crate) watchlist_price_changed_last_24_hours: i64,
    pub(crate) watchlist_price_changed_last_7_days: i64,
    pub(crate) watchlist_price_changed_last_30_days: i64,
    pub(crate) watchlist_availability_changed_last_24_hours: i64,
    pub(crate) watchlist_availability_changed_last_7_days: i64,
    pub(crate) watchlist_availability_changed_last_30_days: i64,
}

/// The stored calculation, `None` until the first one committed.
pub(crate) async fn read_engagement_statistics(
    connection: &mut sqlx::PgConnection,
) -> Result<Option<EngagementStatisticsRow>, sqlx::Error> {
    sqlx::query_as::<_, EngagementStatisticsRow>(READ_SQL)
        .fetch_optional(&mut *connection)
        .await
}

impl EngagementStatisticsRow {
    fn as_of(&self) -> Result<OffsetDateTime, AdminOverviewRowMappingError> {
        self.as_of.ok_or(AdminOverviewRowMappingError::Measure {
            field: "as_of",
            reason: "missing calculation time",
        })
    }

    pub(crate) fn match_statistics(
        &self,
    ) -> Result<AdminSearchFilterMatchStatistics, AdminOverviewRowMappingError> {
        let active_filters = count("active_search_filters", self.active_search_filters)?;
        let created = windows(
            "search_filter_matches",
            self.search_filter_matches_last_24_hours,
            self.search_filter_matches_last_7_days,
            self.search_filter_matches_last_30_days,
        )?;
        let total = count("search_filter_matches", self.search_filter_matches)?;
        if created.last_30_days > total {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "search_filter_matches",
                reason: "a window counts more matches than are kept",
            });
        }
        let without_matches = count(
            "active_search_filters_without_matches_last_30_days",
            self.active_search_filters_without_matches_last_30_days,
        )?;
        if without_matches > active_filters {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "active_search_filters_without_matches_last_30_days",
                reason: "more than the active saved searches",
            });
        }
        let by_policy = ByMatchingEvidencePolicy {
            text_only: feedback(
                "text_only_feedback",
                self.text_only_positive_feedback,
                self.text_only_negative_feedback,
                self.text_only_without_feedback,
            )?,
            text_and_one_image: feedback(
                "text_and_one_image_feedback",
                self.text_and_one_image_positive_feedback,
                self.text_and_one_image_negative_feedback,
                self.text_and_one_image_without_feedback,
            )?,
            enhanced_text_and_four_images: feedback(
                "enhanced_text_and_four_images_feedback",
                self.enhanced_text_and_four_images_positive_feedback,
                self.enhanced_text_and_four_images_negative_feedback,
                self.enhanced_text_and_four_images_without_feedback,
            )?,
        };
        let all = [
            by_policy.text_only,
            by_policy.text_and_one_image,
            by_policy.enhanced_text_and_four_images,
        ]
        .into_iter()
        .fold(AdminMatchFeedback::default(), |all, policy| {
            AdminMatchFeedback {
                positive: all.positive + policy.positive,
                negative: all.negative + policy.negative,
                none: all.none + policy.none,
            }
        });
        if all.positive + all.negative + all.none != created.last_30_days {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "feedback",
                reason: "does not add up to the matches of the last 30 days",
            });
        }
        Ok(AdminSearchFilterMatchStatistics {
            as_of: self.as_of()?,
            total,
            created,
            per_active_filter_last_7_days: AdminCountDistribution {
                mean: group_measure(
                    "matches_per_active_search_filter_mean",
                    self.matches_per_active_search_filter_mean,
                    active_filters,
                )?,
                median: group_measure(
                    "matches_per_active_search_filter_median",
                    self.matches_per_active_search_filter_median,
                    active_filters,
                )?,
                p90: group_measure(
                    "matches_per_active_search_filter_p90",
                    self.matches_per_active_search_filter_p90,
                    active_filters,
                )?,
                max: group_count(
                    "matches_per_active_search_filter_max",
                    self.matches_per_active_search_filter_max,
                    active_filters,
                )?,
            },
            active_filters_without_matches_last_30_days: without_matches,
            feedback_last_30_days: AdminMatchFeedbackStatistics {
                all,
                by_matching_evidence_policy: by_policy,
            },
        })
    }

    pub(crate) fn watchlist_alerts(
        &self,
    ) -> Result<AdminWatchlistAlerts, AdminOverviewRowMappingError> {
        Ok(AdminWatchlistAlerts {
            as_of: self.as_of()?,
            price_changed: windows(
                "watchlist_price_changed",
                self.watchlist_price_changed_last_24_hours,
                self.watchlist_price_changed_last_7_days,
                self.watchlist_price_changed_last_30_days,
            )?,
            availability_changed: windows(
                "watchlist_availability_changed",
                self.watchlist_availability_changed_last_24_hours,
                self.watchlist_availability_changed_last_7_days,
                self.watchlist_availability_changed_last_30_days,
            )?,
        })
    }
}

fn feedback(
    field: &'static str,
    positive: i64,
    negative: i64,
    none: i64,
) -> Result<AdminMatchFeedback, AdminOverviewRowMappingError> {
    Ok(AdminMatchFeedback {
        positive: count(field, positive)?,
        negative: count(field, negative)?,
        none: count(field, none)?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use time::macros::datetime;

    pub(crate) fn calculation() -> EngagementStatisticsRow {
        EngagementStatisticsRow {
            as_of: Some(datetime!(2026-11-29 06:00 UTC)),
            search_filter_matches: 9,
            search_filter_matches_last_24_hours: 1,
            search_filter_matches_last_7_days: 3,
            search_filter_matches_last_30_days: 4,
            active_search_filters: 2,
            matches_per_active_search_filter_mean: Some(1.5),
            matches_per_active_search_filter_median: Some(1.5),
            matches_per_active_search_filter_p90: Some(2.7),
            matches_per_active_search_filter_max: Some(3),
            active_search_filters_without_matches_last_30_days: 1,
            text_only_positive_feedback: 2,
            text_only_negative_feedback: 1,
            enhanced_text_and_four_images_without_feedback: 1,
            watchlist_price_changed_last_24_hours: 1,
            watchlist_price_changed_last_7_days: 2,
            watchlist_price_changed_last_30_days: 2,
            ..Default::default()
        }
    }

    #[test]
    fn should_sum_feedback_over_policies() {
        let statistics = calculation()
            .match_statistics()
            .unwrap_or_else(|error| panic!("match statistics mapping failed: {error}"));

        assert_eq!(
            AdminMatchFeedback {
                positive: 2,
                negative: 1,
                none: 1,
            },
            statistics.feedback_last_30_days.all
        );
        assert_eq!(
            AdminMatchFeedback {
                none: 1,
                ..Default::default()
            },
            statistics
                .feedback_last_30_days
                .by_matching_evidence_policy
                .enhanced_text_and_four_images
        );
        assert_eq!(3, statistics.per_active_filter_last_7_days.max);
    }

    #[test]
    fn should_reject_statistics_that_no_calculation_yields() {
        for invalid in [
            EngagementStatisticsRow {
                as_of: None,
                ..calculation()
            },
            EngagementStatisticsRow {
                search_filter_matches: 3,
                ..calculation()
            },
            EngagementStatisticsRow {
                text_only_positive_feedback: 3,
                ..calculation()
            },
            EngagementStatisticsRow {
                active_search_filters_without_matches_last_30_days: 3,
                ..calculation()
            },
            EngagementStatisticsRow {
                matches_per_active_search_filter_mean: None,
                ..calculation()
            },
        ] {
            assert!(invalid.match_statistics().is_err());
        }
        assert!(
            EngagementStatisticsRow {
                watchlist_price_changed_last_24_hours: 3,
                ..calculation()
            }
            .watchlist_alerts()
            .is_err()
        );
    }
}
