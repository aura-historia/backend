//! Recalculates the stored saved-search match and watchlist alert statistics that the admin
//! saved-search and watchlist overviews read, so a dashboard request never scans the matches
//! or notifications.

use crate::{
    row_mapping::count, stored_calculation::StoredCalculation,
    user_engagement_statistics::EngagementStatisticsRow,
};
use admin_overview_service::{
    ports::{
        AdminUserEngagementStatisticsRefreshError, AdminUserEngagementStatisticsRefresher,
        AdminUserEngagementStatisticsRefresherFactory,
    },
    use_cases::refresh_admin_user_engagement_statistics::AdminUserEngagementStatisticsRefresh,
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use std::time::Duration;

/// Scans every saved-search match and the watchlist notifications of the last 30 days, so it
/// is far above the pool's statement default; the hourly `ops backend-cleanup` run that
/// refreshes it allows for it.
const STORED_CALCULATION: StoredCalculation = StoredCalculation {
    timeout: "480s",
    // Readers of the table never wait for this lock.
    serialize_refreshes_sql: "LOCK TABLE admin_user_engagement_statistics IN SHARE ROW EXCLUSIVE MODE",
    current_sql: "SELECT EXISTS (SELECT 1 FROM admin_user_engagement_statistics WHERE as_of > clock_timestamp() - make_interval(secs => $1))",
};

// A read-only statement, so PostgreSQL may scan with parallel workers; a statement that also
// writes never runs in parallel. It fixes the snapshot and `as_of`, and yields the stored
// columns under their names. Windows count the 24, 168 and 720 hours before `as_of`, which keeps
// the session time zone out of them. A saved search active at `as_of` without recent matches
// counts as zero in the distribution; feedback groups by the policy its saved search has now.
const CALCULATE_SQL: &str = r#"
WITH
match_counts AS (
    SELECT
        COUNT(*)::bigint AS search_filter_matches,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '24 hours' AND created <= statement_timestamp())::bigint AS search_filter_matches_last_24_hours,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours' AND created <= statement_timestamp())::bigint AS search_filter_matches_last_7_days,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '720 hours' AND created <= statement_timestamp())::bigint AS search_filter_matches_last_30_days
    FROM search_filter_matches
),
recent_matches AS (
    SELECT matched.user_search_filter_id, matched.created, matched.feedback, saved_search.matching_evidence_policy
    FROM search_filter_matches matched
    JOIN search_filters saved_search ON saved_search.user_search_filter_id = matched.user_search_filter_id
    WHERE matched.created > statement_timestamp() - interval '720 hours'
      AND matched.created <= statement_timestamp()
),
recent_matches_per_filter AS (
    SELECT
        user_search_filter_id,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours') AS last_7_days,
        COUNT(*) AS last_30_days
    FROM recent_matches
    GROUP BY user_search_filter_id
),
per_active_filter AS (
    SELECT
        COALESCE(recent.last_7_days, 0) AS last_7_days,
        COALESCE(recent.last_30_days, 0) AS last_30_days
    FROM search_filters saved_search
    LEFT JOIN recent_matches_per_filter recent
      ON recent.user_search_filter_id = saved_search.user_search_filter_id
    WHERE saved_search.state = 'ACTIVE'
),
filter_statistics AS (
    SELECT
        COUNT(*)::bigint AS active_search_filters,
        AVG(last_7_days)::float8 AS matches_per_active_search_filter_mean,
        percentile_cont(0.5) WITHIN GROUP (ORDER BY last_7_days::float8) AS matches_per_active_search_filter_median,
        percentile_cont(0.9) WITHIN GROUP (ORDER BY last_7_days::float8) AS matches_per_active_search_filter_p90,
        MAX(last_7_days)::bigint AS matches_per_active_search_filter_max,
        COUNT(*) FILTER (WHERE last_30_days = 0)::bigint AS active_search_filters_without_matches_last_30_days
    FROM per_active_filter
),
feedback_counts AS (
    SELECT
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_ONLY' AND feedback)::bigint AS text_only_positive_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_ONLY' AND NOT feedback)::bigint AS text_only_negative_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_ONLY' AND feedback IS NULL)::bigint AS text_only_without_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_AND_ONE_IMAGE' AND feedback)::bigint AS text_and_one_image_positive_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_AND_ONE_IMAGE' AND NOT feedback)::bigint AS text_and_one_image_negative_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'TEXT_AND_ONE_IMAGE' AND feedback IS NULL)::bigint AS text_and_one_image_without_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'ENHANCED_TEXT_AND_FOUR_IMAGES' AND feedback)::bigint AS enhanced_text_and_four_images_positive_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'ENHANCED_TEXT_AND_FOUR_IMAGES' AND NOT feedback)::bigint AS enhanced_text_and_four_images_negative_feedback,
        COUNT(*) FILTER (WHERE matching_evidence_policy = 'ENHANCED_TEXT_AND_FOUR_IMAGES' AND feedback IS NULL)::bigint AS enhanced_text_and_four_images_without_feedback
    FROM recent_matches
),
alert_counts AS (
    SELECT
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_PRICE_CHANGED' AND created > statement_timestamp() - interval '24 hours')::bigint AS watchlist_price_changed_last_24_hours,
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_PRICE_CHANGED' AND created > statement_timestamp() - interval '168 hours')::bigint AS watchlist_price_changed_last_7_days,
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_PRICE_CHANGED')::bigint AS watchlist_price_changed_last_30_days,
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_AVAILABILITY_CHANGED' AND created > statement_timestamp() - interval '24 hours')::bigint AS watchlist_availability_changed_last_24_hours,
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_AVAILABILITY_CHANGED' AND created > statement_timestamp() - interval '168 hours')::bigint AS watchlist_availability_changed_last_7_days,
        COUNT(*) FILTER (WHERE kind = 'WATCHLIST_AVAILABILITY_CHANGED')::bigint AS watchlist_availability_changed_last_30_days
    FROM notifications
    WHERE kind IN ('WATCHLIST_PRICE_CHANGED', 'WATCHLIST_AVAILABILITY_CHANGED')
      AND created > statement_timestamp() - interval '720 hours'
      AND created <= statement_timestamp()
)
SELECT statement_timestamp() AS as_of, *
FROM match_counts
CROSS JOIN filter_statistics
CROSS JOIN feedback_counts
CROSS JOIN alert_counts
"#;

// The constraints reject a calculation whose parts disagree.
const STORE_SQL: &str = r#"
INSERT INTO admin_user_engagement_statistics (
    as_of, search_filter_matches, search_filter_matches_last_24_hours,
    search_filter_matches_last_7_days, search_filter_matches_last_30_days, active_search_filters,
    matches_per_active_search_filter_mean, matches_per_active_search_filter_median,
    matches_per_active_search_filter_p90, matches_per_active_search_filter_max,
    active_search_filters_without_matches_last_30_days,
    text_only_positive_feedback, text_only_negative_feedback, text_only_without_feedback,
    text_and_one_image_positive_feedback, text_and_one_image_negative_feedback,
    text_and_one_image_without_feedback, enhanced_text_and_four_images_positive_feedback,
    enhanced_text_and_four_images_negative_feedback, enhanced_text_and_four_images_without_feedback,
    watchlist_price_changed_last_24_hours, watchlist_price_changed_last_7_days,
    watchlist_price_changed_last_30_days, watchlist_availability_changed_last_24_hours,
    watchlist_availability_changed_last_7_days, watchlist_availability_changed_last_30_days
)
VALUES (
    $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20,
    $21, $22, $23, $24, $25, $26
)
ON CONFLICT (singleton) DO UPDATE SET
    as_of = EXCLUDED.as_of,
    search_filter_matches = EXCLUDED.search_filter_matches,
    search_filter_matches_last_24_hours = EXCLUDED.search_filter_matches_last_24_hours,
    search_filter_matches_last_7_days = EXCLUDED.search_filter_matches_last_7_days,
    search_filter_matches_last_30_days = EXCLUDED.search_filter_matches_last_30_days,
    active_search_filters = EXCLUDED.active_search_filters,
    matches_per_active_search_filter_mean = EXCLUDED.matches_per_active_search_filter_mean,
    matches_per_active_search_filter_median = EXCLUDED.matches_per_active_search_filter_median,
    matches_per_active_search_filter_p90 = EXCLUDED.matches_per_active_search_filter_p90,
    matches_per_active_search_filter_max = EXCLUDED.matches_per_active_search_filter_max,
    active_search_filters_without_matches_last_30_days = EXCLUDED.active_search_filters_without_matches_last_30_days,
    text_only_positive_feedback = EXCLUDED.text_only_positive_feedback,
    text_only_negative_feedback = EXCLUDED.text_only_negative_feedback,
    text_only_without_feedback = EXCLUDED.text_only_without_feedback,
    text_and_one_image_positive_feedback = EXCLUDED.text_and_one_image_positive_feedback,
    text_and_one_image_negative_feedback = EXCLUDED.text_and_one_image_negative_feedback,
    text_and_one_image_without_feedback = EXCLUDED.text_and_one_image_without_feedback,
    enhanced_text_and_four_images_positive_feedback = EXCLUDED.enhanced_text_and_four_images_positive_feedback,
    enhanced_text_and_four_images_negative_feedback = EXCLUDED.enhanced_text_and_four_images_negative_feedback,
    enhanced_text_and_four_images_without_feedback = EXCLUDED.enhanced_text_and_four_images_without_feedback,
    watchlist_price_changed_last_24_hours = EXCLUDED.watchlist_price_changed_last_24_hours,
    watchlist_price_changed_last_7_days = EXCLUDED.watchlist_price_changed_last_7_days,
    watchlist_price_changed_last_30_days = EXCLUDED.watchlist_price_changed_last_30_days,
    watchlist_availability_changed_last_24_hours = EXCLUDED.watchlist_availability_changed_last_24_hours,
    watchlist_availability_changed_last_7_days = EXCLUDED.watchlist_availability_changed_last_7_days,
    watchlist_availability_changed_last_30_days = EXCLUDED.watchlist_availability_changed_last_30_days
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminUserEngagementStatisticsRefresherFactory;

impl SqlxAdminUserEngagementStatisticsRefresherFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminUserEngagementStatisticsRefresherFactory<SqlxTransaction>
    for SqlxAdminUserEngagementStatisticsRefresherFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminUserEngagementStatisticsRefresher + 'tx {
        SqlxAdminUserEngagementStatisticsRefresher {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminUserEngagementStatisticsRefresher<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminUserEngagementStatisticsRefresher for SqlxAdminUserEngagementStatisticsRefresher<'_> {
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<
        Option<AdminUserEngagementStatisticsRefresh>,
        AdminUserEngagementStatisticsRefreshError,
    > {
        if STORED_CALCULATION
            .begin_refresh(self.connection, max_age)
            .await
            .map_err(temporary)?
        {
            return Ok(None);
        }

        let calculation = sqlx::query_as::<_, EngagementStatisticsRow>(CALCULATE_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let refresh = refresh(&calculation).map_err(|source| {
            AdminUserEngagementStatisticsRefreshError::InvalidReadModel { source }
        })?;
        store(self.connection, calculation)
            .await
            .map_err(store_failure)?;
        Ok(Some(refresh))
    }
}

/// What the calculation covers, once both overviews could read it.
fn refresh(
    calculation: &EngagementStatisticsRow,
) -> Result<AdminUserEngagementStatisticsRefresh, application::error::BoxError> {
    let matches = calculation.match_statistics().map_err(box_error)?;
    calculation.watchlist_alerts().map_err(box_error)?;
    Ok(AdminUserEngagementStatisticsRefresh {
        as_of: matches.as_of,
        search_filter_matches: matches.total,
        active_search_filters: count("active_search_filters", calculation.active_search_filters)
            .map_err(box_error)?,
    })
}

async fn store(
    connection: &mut sqlx::PgConnection,
    calculation: EngagementStatisticsRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(STORE_SQL)
        .bind(calculation.as_of)
        .bind(calculation.search_filter_matches)
        .bind(calculation.search_filter_matches_last_24_hours)
        .bind(calculation.search_filter_matches_last_7_days)
        .bind(calculation.search_filter_matches_last_30_days)
        .bind(calculation.active_search_filters)
        .bind(calculation.matches_per_active_search_filter_mean)
        .bind(calculation.matches_per_active_search_filter_median)
        .bind(calculation.matches_per_active_search_filter_p90)
        .bind(calculation.matches_per_active_search_filter_max)
        .bind(calculation.active_search_filters_without_matches_last_30_days)
        .bind(calculation.text_only_positive_feedback)
        .bind(calculation.text_only_negative_feedback)
        .bind(calculation.text_only_without_feedback)
        .bind(calculation.text_and_one_image_positive_feedback)
        .bind(calculation.text_and_one_image_negative_feedback)
        .bind(calculation.text_and_one_image_without_feedback)
        .bind(calculation.enhanced_text_and_four_images_positive_feedback)
        .bind(calculation.enhanced_text_and_four_images_negative_feedback)
        .bind(calculation.enhanced_text_and_four_images_without_feedback)
        .bind(calculation.watchlist_price_changed_last_24_hours)
        .bind(calculation.watchlist_price_changed_last_7_days)
        .bind(calculation.watchlist_price_changed_last_30_days)
        .bind(calculation.watchlist_availability_changed_last_24_hours)
        .bind(calculation.watchlist_availability_changed_last_7_days)
        .bind(calculation.watchlist_availability_changed_last_30_days)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// A constraint rejecting the calculation is invalid state, not an outage.
fn store_failure(source: sqlx::Error) -> AdminUserEngagementStatisticsRefreshError {
    let check_violation = source
        .as_database_error()
        .is_some_and(|error| error.code().as_deref() == Some("23514"));
    if check_violation {
        AdminUserEngagementStatisticsRefreshError::InvalidReadModel {
            source: box_error(source),
        }
    } else {
        temporary(source)
    }
}

fn temporary(source: sqlx::Error) -> AdminUserEngagementStatisticsRefreshError {
    AdminUserEngagementStatisticsRefreshError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_engagement_statistics::tests::calculation;

    #[test]
    fn should_report_what_a_calculation_covers() {
        let refresh = refresh(&calculation())
            .unwrap_or_else(|error| panic!("refresh mapping failed: {error}"));

        assert_eq!(
            (9, 2),
            (refresh.search_filter_matches, refresh.active_search_filters)
        );
    }

    #[test]
    fn should_reject_a_calculation_an_overview_could_not_read() {
        assert!(
            refresh(&EngagementStatisticsRow {
                watchlist_availability_changed_last_7_days: 1,
                ..calculation()
            })
            .is_err()
        );
    }
}
