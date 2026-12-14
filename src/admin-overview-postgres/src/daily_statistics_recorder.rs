//! Records the figures of the UTC day that ended last, once, for the admin overviews' history.
//! Large tables are never scanned whole: ProductListing counts come from the live overview's
//! estimate and sample, and a day's ProductListings, matches and alerts are read along indexes
//! on their creation time.

use crate::{
    daily_statistics::DailyStatisticsRow,
    listing_sample::measurement_code,
    product_listing_counts::read_product_listing_counts,
    product_listing_overview_reader::{content_statistics, read_content_statistics},
    stored_calculation::begin_serialized,
};
use admin_overview_service::{
    AdminDailyStatistics, AdminHistoryDay,
    ports::{
        AdminDailyStatisticsRecordError, AdminDailyStatisticsRecorder,
        AdminDailyStatisticsRecorderFactory, AdminOverviewReadError,
    },
    use_cases::record_admin_daily_statistics::AdminDailyStatisticsRecord,
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use time::Date;

/// Reads the saved-search matches of the last 30 days along their per-user index, so it is far
/// above the pool's statement default; the hourly `ops backend-cleanup` run allows for it.
const TIMEOUT: &str = "300s";

/// Serializes recorders without blocking readers: a recorder that waited for another one finds
/// its day recorded and stores nothing.
const SERIALIZE_RECORDERS_SQL: &str =
    "LOCK TABLE admin_daily_statistics IN SHARE ROW EXCLUSIVE MODE";

const PREVIOUS_DAY_SQL: &str = r#"
SELECT
    previous.day,
    EXISTS (SELECT 1 FROM admin_daily_statistics recorded WHERE recorded.day = previous.day) AS recorded
FROM (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date - 1 AS day) previous
"#;

// One statement, so the figures it counts come from one snapshot, and the stored row is mapped
// back like a read one. `$1` is the day; the day ends at the next UTC midnight and is read at
// `as_of`, after it ended. Levels count the rows at `as_of`; flows count the rows created within
// the day that still exist. A user is active in a run of days ending with the day when their
// last active day falls into it or later, so activity after midnight before `as_of` counts as
// well. Matches and watchlist alerts are counted per user along their `(user_id, created)`
// indexes, which PostgreSQL 16 cannot skip-scan; every match and alert has its user. `bounds`
// is inlined so the planner sees each bound as a constant and estimates one day of rows, not a
// third of the table; watched listings are looked up one by one, so their count, never the
// catalogue, sets the cost. `$2` to `$8` are the ProductListing counts and coverage measured
// before.
const RECORD_SQL: &str = r#"
WITH
bounds AS NOT MATERIALIZED (
    SELECT
        $1::date AS day,
        $1::date::timestamp AT TIME ZONE 'UTC' AS day_start,
        ($1::date + 1)::timestamp AT TIME ZONE 'UTC' AS day_end
),
user_counts AS (
    SELECT
        COUNT(*)::bigint AS users,
        COUNT(*) FILTER (WHERE account.tier = 'FREE')::bigint AS free_users,
        COUNT(*) FILTER (WHERE account.tier = 'PRO')::bigint AS pro_users,
        COUNT(*) FILTER (WHERE account.tier = 'ULTIMATE')::bigint AS ultimate_users,
        COUNT(*) FILTER (WHERE account.suspended)::bigint AS suspended_users,
        COUNT(*) FILTER (WHERE account.created >= bounds.day_start AND account.created < bounds.day_end)::bigint AS signups,
        COUNT(*) FILTER (WHERE account.last_active_on >= bounds.day)::bigint AS active_users_today,
        COUNT(*) FILTER (WHERE account.last_active_on >= bounds.day - 6)::bigint AS active_users_last_7_days,
        COUNT(*) FILTER (WHERE account.last_active_on >= bounds.day - 29)::bigint AS active_users_last_30_days,
        COUNT(*) FILTER (WHERE account.tier = 'FREE' AND account.last_active_on >= bounds.day)::bigint AS free_active_users_today,
        COUNT(*) FILTER (WHERE account.tier = 'FREE' AND account.last_active_on >= bounds.day - 6)::bigint AS free_active_users_last_7_days,
        COUNT(*) FILTER (WHERE account.tier = 'FREE' AND account.last_active_on >= bounds.day - 29)::bigint AS free_active_users_last_30_days,
        COUNT(*) FILTER (WHERE account.tier = 'PRO' AND account.last_active_on >= bounds.day)::bigint AS pro_active_users_today,
        COUNT(*) FILTER (WHERE account.tier = 'PRO' AND account.last_active_on >= bounds.day - 6)::bigint AS pro_active_users_last_7_days,
        COUNT(*) FILTER (WHERE account.tier = 'PRO' AND account.last_active_on >= bounds.day - 29)::bigint AS pro_active_users_last_30_days,
        COUNT(*) FILTER (WHERE account.tier = 'ULTIMATE' AND account.last_active_on >= bounds.day)::bigint AS ultimate_active_users_today,
        COUNT(*) FILTER (WHERE account.tier = 'ULTIMATE' AND account.last_active_on >= bounds.day - 6)::bigint AS ultimate_active_users_last_7_days,
        COUNT(*) FILTER (WHERE account.tier = 'ULTIMATE' AND account.last_active_on >= bounds.day - 29)::bigint AS ultimate_active_users_last_30_days,
        COUNT(*) FILTER (WHERE account.marketing_email_consent)::bigint AS users_with_marketing_consent,
        COUNT(*) FILTER (
            WHERE account.marketing_email_consent
              AND account.marketing_email_consent_changed_at >= bounds.day_start
              AND account.marketing_email_consent_changed_at < bounds.day_end
        )::bigint AS marketing_consent_granted,
        COUNT(*) FILTER (
            WHERE NOT account.marketing_email_consent
              AND account.marketing_email_consent_changed_at >= bounds.day_start
              AND account.marketing_email_consent_changed_at < bounds.day_end
        )::bigint AS marketing_consent_withdrawn,
        COUNT(*) FILTER (
            WHERE EXISTS (
                SELECT 1 FROM search_filters saved_search
                WHERE saved_search.user_id = account.user_id AND saved_search.state = 'ACTIVE'
            )
        )::bigint AS users_with_active_search_filter,
        COUNT(*) FILTER (
            WHERE EXISTS (
                SELECT 1 FROM product_listing_watchlist entry
                WHERE entry.user_id = account.user_id AND entry.state = 'ACTIVE'
            )
        )::bigint AS users_with_active_watchlist,
        COUNT(*) FILTER (
            WHERE EXISTS (
                SELECT 1 FROM oauth_connections connection
                WHERE connection.user_id = account.user_id
            )
        )::bigint AS users_with_integration,
        COUNT(*) FILTER (
            WHERE EXISTS (
                SELECT 1 FROM oauth_connections connection
                WHERE connection.user_id = account.user_id
                  AND connection.last_used >= bounds.day_end - interval '168 hours'
            )
        )::bigint AS users_with_integration_used_last_7_days
    FROM users account
    CROSS JOIN bounds
),
deletion_counts AS (
    SELECT COUNT(*)::bigint AS account_deletions
    FROM user_identity_deletions deletion
    CROSS JOIN bounds
    WHERE deletion.created >= bounds.day_start AND deletion.created < bounds.day_end
),
search_filter_counts AS (
    SELECT
        COUNT(*)::bigint AS search_filters,
        COUNT(*) FILTER (WHERE state = 'ACTIVE')::bigint AS active_search_filters,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_USER')::bigint AS inactive_by_user_search_filters,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_RESTRICTED_PLAN')::bigint AS inactive_by_restricted_plan_search_filters,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND notifications)::bigint AS active_search_filters_with_notifications,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'TEXT_ONLY')::bigint AS active_text_only_search_filters,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'TEXT_AND_ONE_IMAGE')::bigint AS active_text_and_one_image_search_filters,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'ENHANCED_TEXT_AND_FOUR_IMAGES')::bigint AS active_enhanced_text_and_four_images_search_filters,
        COUNT(*) FILTER (WHERE created >= bounds.day_start AND created < bounds.day_end)::bigint AS search_filters_created
    FROM search_filters
    CROSS JOIN bounds
),
match_counts AS (
    SELECT
        COALESCE(SUM(recent.created_within_day), 0)::bigint AS search_filter_matches_created,
        COALESCE(SUM(recent.positive), 0)::bigint AS positive_match_feedback_last_30_days,
        COALESCE(SUM(recent.negative), 0)::bigint AS negative_match_feedback_last_30_days,
        COALESCE(SUM(recent.without_feedback), 0)::bigint AS matches_without_feedback_last_30_days
    FROM users account
    CROSS JOIN bounds
    CROSS JOIN LATERAL (
        SELECT
            COUNT(*) FILTER (WHERE matched.created >= bounds.day_start) AS created_within_day,
            COUNT(*) FILTER (WHERE matched.feedback) AS positive,
            COUNT(*) FILTER (WHERE NOT matched.feedback) AS negative,
            COUNT(*) FILTER (WHERE matched.feedback IS NULL) AS without_feedback
        FROM search_filter_matches matched
        WHERE matched.user_id = account.user_id
          AND matched.created >= bounds.day_end - interval '720 hours'
          AND matched.created < bounds.day_end
    ) recent
),
matching_run AS (
    SELECT run.window_end, run.status
    FROM search_filter_matching_runs run
    CROSS JOIN bounds
    WHERE run.window_end >= bounds.day_start AND run.window_end < bounds.day_end
    ORDER BY run.window_end DESC
    LIMIT 1
),
matching_run_counts AS (
    SELECT
        (SELECT window_end FROM matching_run) AS matching_run_window_end,
        (SELECT status FROM matching_run) AS matching_run_status,
        COUNT(*)::bigint AS matching_run_filters,
        COUNT(*) FILTER (WHERE run_filter.failed_attempts > 0)::bigint AS matching_run_failed_filters
    FROM search_filter_matching_run_filters run_filter
    WHERE run_filter.window_end = (SELECT window_end FROM matching_run)
),
watchlist_counts AS (
    SELECT
        COUNT(*)::bigint AS watchlist_entries,
        COUNT(*) FILTER (WHERE state = 'ACTIVE')::bigint AS active_watchlist_entries,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_USER')::bigint AS inactive_by_user_watchlist_entries,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_RESTRICTED_PLAN')::bigint AS inactive_by_restricted_plan_watchlist_entries,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND notifications)::bigint AS active_watchlist_entries_with_notifications,
        COUNT(*) FILTER (WHERE created >= bounds.day_start AND created < bounds.day_end)::bigint AS watchlist_entries_created
    FROM product_listing_watchlist
    CROSS JOIN bounds
),
watched_counts AS (
    SELECT
        COUNT(*)::bigint AS watched_listings,
        COUNT(*) FILTER (
            WHERE listing.lifecycle = 'ACTIVE'
              AND listing.availability IN ('SOLD_OUT', 'UNAVAILABLE', 'OUT_OF_STOCK')
        )::bigint AS watched_active_listings_sold_or_unavailable
    FROM (
        SELECT DISTINCT product_listing_id FROM product_listing_watchlist WHERE state = 'ACTIVE'
    ) watched
    CROSS JOIN LATERAL (
        SELECT candidate.lifecycle, candidate.availability
        FROM product_listings candidate
        WHERE candidate.product_listing_id = watched.product_listing_id
        LIMIT 1
    ) listing
),
alert_counts AS (
    SELECT
        COALESCE(SUM(alerts.price_changed), 0)::bigint AS watchlist_price_changed_alerts,
        COALESCE(SUM(alerts.availability_changed), 0)::bigint AS watchlist_availability_changed_alerts
    FROM users account
    CROSS JOIN bounds
    CROSS JOIN LATERAL (
        SELECT
            COUNT(*) FILTER (WHERE notification.kind = 'WATCHLIST_PRICE_CHANGED') AS price_changed,
            COUNT(*) FILTER (WHERE notification.kind = 'WATCHLIST_AVAILABILITY_CHANGED') AS availability_changed
        FROM notifications notification
        WHERE notification.user_id = account.user_id
          AND notification.created >= bounds.day_start
          AND notification.created < bounds.day_end
    ) alerts
),
listing_source_counts AS (
    SELECT
        COUNT(*)::bigint AS listing_sources,
        COUNT(*) FILTER (WHERE listing_source_type = 'DEALER')::bigint AS dealer_listing_sources,
        COUNT(*) FILTER (WHERE listing_source_type = 'AUCTION_HOUSE')::bigint AS auction_house_listing_sources,
        COUNT(*) FILTER (WHERE listing_source_type = 'MARKETPLACE')::bigint AS marketplace_listing_sources,
        COUNT(*) FILTER (WHERE listing_source_type = 'AUCTION_PLATFORM')::bigint AS auction_platform_listing_sources
    FROM listing_sources
),
new_listing_counts AS (
    SELECT
        COUNT(*)::bigint AS product_listings_created,
        COUNT(DISTINCT listing.listing_source_id)::bigint AS listing_sources_with_new_listings
    FROM product_listings listing
    CROSS JOIN bounds
    WHERE listing.created >= bounds.day_start AND listing.created < bounds.day_end
)
INSERT INTO admin_daily_statistics (
    day, as_of,
    users, free_users, pro_users, ultimate_users, suspended_users, signups, account_deletions,
    active_users_today, active_users_last_7_days, active_users_last_30_days,
    free_active_users_today, free_active_users_last_7_days, free_active_users_last_30_days,
    pro_active_users_today, pro_active_users_last_7_days, pro_active_users_last_30_days,
    ultimate_active_users_today, ultimate_active_users_last_7_days,
    ultimate_active_users_last_30_days,
    users_with_marketing_consent, marketing_consent_granted, marketing_consent_withdrawn,
    users_with_active_search_filter, users_with_active_watchlist, users_with_integration,
    users_with_integration_used_last_7_days,
    search_filters, active_search_filters, inactive_by_user_search_filters,
    inactive_by_restricted_plan_search_filters, active_search_filters_with_notifications,
    active_text_only_search_filters, active_text_and_one_image_search_filters,
    active_enhanced_text_and_four_images_search_filters, search_filters_created,
    search_filter_matches_created, positive_match_feedback_last_30_days,
    negative_match_feedback_last_30_days, matches_without_feedback_last_30_days,
    matching_run_window_end, matching_run_status, matching_run_filters,
    matching_run_failed_filters,
    watchlist_entries, active_watchlist_entries, inactive_by_user_watchlist_entries,
    inactive_by_restricted_plan_watchlist_entries, active_watchlist_entries_with_notifications,
    watchlist_entries_created, watched_listings, watched_active_listings_sold_or_unavailable,
    watchlist_price_changed_alerts, watchlist_availability_changed_alerts,
    listing_sources, dealer_listing_sources, auction_house_listing_sources,
    marketplace_listing_sources, auction_platform_listing_sources,
    listing_sources_with_new_listings,
    product_listings, active_product_listings, withdrawn_product_listings,
    product_listings_created, product_listing_measurement, active_listings_with_images,
    active_listings_with_availability, active_listings_with_embedding
)
SELECT
    bounds.day, statement_timestamp(),
    users, free_users, pro_users, ultimate_users, suspended_users, signups, account_deletions,
    active_users_today, active_users_last_7_days, active_users_last_30_days,
    free_active_users_today, free_active_users_last_7_days, free_active_users_last_30_days,
    pro_active_users_today, pro_active_users_last_7_days, pro_active_users_last_30_days,
    ultimate_active_users_today, ultimate_active_users_last_7_days,
    ultimate_active_users_last_30_days,
    users_with_marketing_consent, marketing_consent_granted, marketing_consent_withdrawn,
    users_with_active_search_filter, users_with_active_watchlist, users_with_integration,
    users_with_integration_used_last_7_days,
    search_filters, active_search_filters, inactive_by_user_search_filters,
    inactive_by_restricted_plan_search_filters, active_search_filters_with_notifications,
    active_text_only_search_filters, active_text_and_one_image_search_filters,
    active_enhanced_text_and_four_images_search_filters, search_filters_created,
    search_filter_matches_created, positive_match_feedback_last_30_days,
    negative_match_feedback_last_30_days, matches_without_feedback_last_30_days,
    matching_run_window_end, matching_run_status, matching_run_filters,
    matching_run_failed_filters,
    watchlist_entries, active_watchlist_entries, inactive_by_user_watchlist_entries,
    inactive_by_restricted_plan_watchlist_entries, active_watchlist_entries_with_notifications,
    watchlist_entries_created, watched_listings, watched_active_listings_sold_or_unavailable,
    watchlist_price_changed_alerts, watchlist_availability_changed_alerts,
    listing_sources, dealer_listing_sources, auction_house_listing_sources,
    marketplace_listing_sources, auction_platform_listing_sources,
    listing_sources_with_new_listings,
    $2::bigint, $3::bigint, $4::bigint,
    product_listings_created, $5::text, $6::float8,
    $7::float8, $8::float8
FROM bounds
CROSS JOIN user_counts
CROSS JOIN deletion_counts
CROSS JOIN search_filter_counts
CROSS JOIN match_counts
CROSS JOIN matching_run_counts
CROSS JOIN watchlist_counts
CROSS JOIN watched_counts
CROSS JOIN alert_counts
CROSS JOIN listing_source_counts
CROSS JOIN new_listing_counts
RETURNING *
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminDailyStatisticsRecorderFactory;

impl SqlxAdminDailyStatisticsRecorderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminDailyStatisticsRecorderFactory<SqlxTransaction>
    for SqlxAdminDailyStatisticsRecorderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminDailyStatisticsRecorder + 'tx {
        SqlxAdminDailyStatisticsRecorder {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminDailyStatisticsRecorder<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminDailyStatisticsRecorder for SqlxAdminDailyStatisticsRecorder<'_> {
    async fn record_previous_day(
        &mut self,
    ) -> Result<Option<AdminDailyStatisticsRecord>, AdminDailyStatisticsRecordError> {
        begin_serialized(self.connection, TIMEOUT, SERIALIZE_RECORDERS_SQL)
            .await
            .map_err(temporary)?;
        let (day, recorded): (Date, bool) = sqlx::query_as(PREVIOUS_DAY_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        if recorded {
            return Ok(None);
        }

        let counts = read_product_listing_counts(self.connection)
            .await
            .map_err(read_failure)?;
        let (measurement, rows) = read_content_statistics(self.connection)
            .await
            .map_err(read_failure)?;
        let coverage = content_statistics(rows).map_err(invalid)?.all.coverage;
        let row = sqlx::query_as::<_, DailyStatisticsRow>(RECORD_SQL)
            .bind(day)
            .bind(bigint("product_listings", counts.total)?)
            .bind(bigint(
                "active_product_listings",
                counts.by_lifecycle.active,
            )?)
            .bind(bigint(
                "withdrawn_product_listings",
                counts.by_lifecycle.withdrawn,
            )?)
            .bind(measurement_code(measurement))
            .bind(coverage.images)
            .bind(coverage.availability)
            .bind(coverage.embedding)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(store_failure)?;
        let recorded = AdminHistoryDay::<AdminDailyStatistics>::try_from(row).map_err(invalid)?;
        Ok(Some(AdminDailyStatisticsRecord {
            day: recorded.day,
            as_of: recorded.as_of,
        }))
    }
}

fn bigint(field: &'static str, value: u64) -> Result<i64, AdminDailyStatisticsRecordError> {
    i64::try_from(value).map_err(|source| AdminDailyStatisticsRecordError::InvalidReadModel {
        source: box_error(BigintOverflow { field, source }),
    })
}

#[derive(Debug, thiserror::Error)]
#[error("{field} exceeds a PostgreSQL bigint")]
struct BigintOverflow {
    field: &'static str,
    #[source]
    source: std::num::TryFromIntError,
}

/// Only an outage is temporary; an internal read failure would repeat on every retry.
fn read_failure(source: AdminOverviewReadError) -> AdminDailyStatisticsRecordError {
    match source {
        AdminOverviewReadError::TemporarilyUnavailable { source } => {
            AdminDailyStatisticsRecordError::TemporarilyUnavailable { source }
        }
        AdminOverviewReadError::InvalidReadModel { source }
        | AdminOverviewReadError::Internal { source } => {
            AdminDailyStatisticsRecordError::InvalidReadModel { source }
        }
    }
}

/// A constraint rejecting the record is invalid state, not an outage.
fn store_failure(source: sqlx::Error) -> AdminDailyStatisticsRecordError {
    let check_violation = source
        .as_database_error()
        .is_some_and(|error| error.code().as_deref() == Some("23514"));
    if check_violation {
        invalid(source)
    } else {
        temporary(source)
    }
}

fn invalid(
    source: impl std::error::Error + Send + Sync + 'static,
) -> AdminDailyStatisticsRecordError {
    AdminDailyStatisticsRecordError::InvalidReadModel {
        source: box_error(source),
    }
}

fn temporary(source: sqlx::Error) -> AdminDailyStatisticsRecordError {
    AdminDailyStatisticsRecordError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::error::static_error;

    #[test]
    fn should_retry_only_an_outage_of_the_reads_before_the_record() {
        assert!(matches!(
            read_failure(AdminOverviewReadError::TemporarilyUnavailable {
                source: static_error("outage"),
            }),
            AdminDailyStatisticsRecordError::TemporarilyUnavailable { .. }
        ));
        for source in [
            AdminOverviewReadError::InvalidReadModel {
                source: static_error("invalid"),
            },
            AdminOverviewReadError::Internal {
                source: static_error("internal"),
            },
        ] {
            assert!(matches!(
                read_failure(source),
                AdminDailyStatisticsRecordError::InvalidReadModel { .. }
            ));
        }
    }

    #[test]
    fn should_reject_a_count_beyond_a_postgres_bigint() {
        assert_eq!(
            Ok(i64::MAX),
            bigint("total", i64::MAX.unsigned_abs()).map_err(|_| ())
        );
        assert!(matches!(
            bigint("total", u64::MAX),
            Err(AdminDailyStatisticsRecordError::InvalidReadModel { .. })
        ));
    }
}
