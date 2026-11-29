//! Saved-search counts for the admin saved-search overview, read live, and the match
//! statistics of the latest stored calculation.

use crate::{
    row_mapping::{AdminOverviewRowMappingError, count, group_count, group_measure, windows},
    user_engagement_statistics::read_engagement_statistics,
};
use admin_overview_service::{
    AdminCountDistribution, AdminTierQuotas,
    ports::{
        AdminOverviewReadError, AdminSearchFilterOverviewReader,
        AdminSearchFilterOverviewReaderFactory,
    },
    use_cases::{
        get_admin_overview::AdminOverviewUserTierCounts,
        get_admin_search_filter_overview::{
            AdminIntentTranslationCounts, AdminSearchFilterComposition, AdminSearchFilterCounts,
            AdminSearchFilterLanguageCount, AdminSearchFilterMatching,
            AdminSearchFilterMatchingRun, AdminSearchFilterMatchingRunStatus,
            AdminSearchFilterOverview, AdminSearchFilterStateCounts, AdminSearchFiltersPerUser,
            ByMatchingEvidencePolicy,
        },
    },
};
use application::error::box_error;
use localization::Language;
use platform_postgres::SqlxTransaction;
use std::cmp::Reverse;
use time::OffsetDateTime;

// One statement, so the counts come from one snapshot. The criteria read the persisted search
// document of `search-filter-postgres` (`ProductListingSearchJson`): an absent or `null`
// criterion is unused, and so is an empty list or a range without bounds. A saved search needs
// an English intent translation when it has a non-blank text query or an enhanced
// description, as the translation backfill selects them. A failed attempt is recorded only
// until the saved search changes: an update can clear the translation, and the attempt
// recorded before it was for other text. Quotas are `$1` to `$3` for the free,
// pro and ultimate tiers; NULL means unlimited, and nobody reaches it.
const LIVE_SQL: &str = r#"
WITH
criteria AS (
    SELECT
        state,
        notifications,
        matching_evidence_policy,
        created,
        intent_translation IS NULL AS untranslated,
        intent_translation_attempted >= updated AS translation_failed_since_update,
        enhanced_search_description IS NOT NULL AS enhanced_description,
        EXISTS (
            SELECT 1
            FROM jsonb_array_elements_text(
                CASE WHEN jsonb_typeof(search->'product_listing_query') = 'array'
                     THEN search->'product_listing_query' ELSE '[]'::jsonb END
            ) AS query(text)
            WHERE btrim(query.text) <> ''
        ) AS text,
        jsonb_typeof(search->'price_query') = 'object'
            AND jsonb_strip_nulls(search->'price_query') <> '{}'::jsonb AS price,
        jsonb_typeof(search->'availability_query') = 'object' AS availability,
        jsonb_typeof(search->'geography') = 'object' AS geography,
        jsonb_typeof(search->'shipping') = 'object' AS shipping,
        jsonb_typeof(search->'listing_source_id_query') = 'array'
            AND search->'listing_source_id_query' <> '[]'::jsonb AS listing_sources,
        jsonb_typeof(search->'exclude_listing_source_id_query') = 'array'
            AND search->'exclude_listing_source_id_query' <> '[]'::jsonb AS excluded_listing_sources,
        jsonb_typeof(search->'auction_id_query') = 'array'
            AND search->'auction_id_query' <> '[]'::jsonb AS auctions,
        (jsonb_typeof(search->'created_query') = 'object'
            AND jsonb_strip_nulls(search->'created_query') <> '{}'::jsonb)
         OR (jsonb_typeof(search->'updated_query') = 'object'
            AND jsonb_strip_nulls(search->'updated_query') <> '{}'::jsonb) AS listing_dates,
        (jsonb_typeof(search->'lot_bidding_opens_query') = 'object'
            AND jsonb_strip_nulls(search->'lot_bidding_opens_query') <> '{}'::jsonb)
         OR (jsonb_typeof(search->'lot_scheduled_closes_query') = 'object'
            AND jsonb_strip_nulls(search->'lot_scheduled_closes_query') <> '{}'::jsonb) AS lot_dates
    FROM search_filters
),
filter_counts AS (
    SELECT
        COUNT(*)::bigint AS total,
        COUNT(*) FILTER (WHERE state = 'ACTIVE')::bigint AS active,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_USER')::bigint AS inactive_by_user,
        COUNT(*) FILTER (WHERE state = 'INACTIVE_BY_RESTRICTED_PLAN')::bigint AS inactive_by_restricted_plan,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND notifications)::bigint AS active_with_notifications,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'TEXT_ONLY')::bigint AS active_text_only,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'TEXT_AND_ONE_IMAGE')::bigint AS active_text_and_one_image,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND matching_evidence_policy = 'ENHANCED_TEXT_AND_FOUR_IMAGES')::bigint AS active_enhanced_text_and_four_images,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '24 hours')::bigint AS created_last_24_hours,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours')::bigint AS created_last_7_days,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '720 hours')::bigint AS created_last_30_days,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND untranslated AND (text OR enhanced_description))::bigint AS intent_translation_pending,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND untranslated AND (text OR enhanced_description) AND translation_failed_since_update)::bigint AS intent_translation_failed,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND text)::bigint AS with_text,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND enhanced_description)::bigint AS with_enhanced_description,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND price)::bigint AS with_price,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND availability)::bigint AS with_availability,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND geography)::bigint AS with_geography,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND shipping)::bigint AS with_shipping,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND listing_sources)::bigint AS with_listing_sources,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND excluded_listing_sources)::bigint AS with_excluded_listing_sources,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND auctions)::bigint AS with_auctions,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND listing_dates)::bigint AS with_listing_dates,
        COUNT(*) FILTER (WHERE state = 'ACTIVE' AND lot_dates)::bigint AS with_lot_dates
    FROM criteria
),
active_per_user AS (
    SELECT account.tier, COUNT(*) AS active
    FROM search_filters saved_search
    JOIN users account ON account.user_id = saved_search.user_id
    WHERE saved_search.state = 'ACTIVE'
    GROUP BY saved_search.user_id, account.tier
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
language_counts AS (
    SELECT
        COALESCE(array_agg(language ORDER BY language), '{}') AS language_codes,
        COALESCE(array_agg(filters ORDER BY language), '{}') AS language_filters
    FROM (
        SELECT language, COUNT(*)::bigint AS filters
        FROM search_filters
        WHERE state = 'ACTIVE'
        GROUP BY language
    ) languages
),
latest_run AS (
    SELECT window_end, status
    FROM search_filter_matching_runs
    ORDER BY window_end DESC
    LIMIT 1
),
matching AS (
    SELECT
        (SELECT window_end FROM latest_run) AS latest_run_window_end,
        (SELECT status FROM latest_run) AS latest_run_status,
        (
            SELECT COUNT(*) FROM search_filter_matching_run_filters run_filter
            WHERE run_filter.window_end = (SELECT window_end FROM latest_run)
        )::bigint AS latest_run_filters,
        (
            SELECT COUNT(*) FROM search_filter_matching_run_filters run_filter
            WHERE run_filter.window_end = (SELECT window_end FROM latest_run)
              AND run_filter.failed_attempts > 0
        )::bigint AS latest_run_failed_filters,
        (
            SELECT MAX(window_end) FROM search_filter_matching_runs WHERE status = 'COMPLETED'
        ) AS last_completed_run_window_end,
        (
            SELECT COUNT(*) FROM search_filter_matching_runs
            WHERE status = 'INTERRUPTED'
              AND window_end > statement_timestamp() - interval '720 hours'
        )::bigint AS interrupted_runs_last_30_days
)
SELECT *
FROM filter_counts
CROSS JOIN per_user
CROSS JOIN language_counts
CROSS JOIN matching
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminSearchFilterOverviewReaderFactory;

impl SqlxAdminSearchFilterOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminSearchFilterOverviewReaderFactory<SqlxTransaction>
    for SqlxAdminSearchFilterOverviewReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminSearchFilterOverviewReader + 'tx {
        SqlxAdminSearchFilterOverviewReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminSearchFilterOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminSearchFilterOverviewReader for SqlxAdminSearchFilterOverviewReader<'_> {
    async fn read_search_filter_overview(
        &mut self,
        quotas: AdminTierQuotas,
    ) -> Result<AdminSearchFilterOverview, AdminOverviewReadError> {
        let row = sqlx::query_as::<_, SearchFilterRow>(LIVE_SQL)
            .bind(quotas.free.map(i32::from))
            .bind(quotas.pro.map(i32::from))
            .bind(quotas.ultimate.map(i32::from))
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let stored = read_engagement_statistics(self.connection)
            .await
            .map_err(temporary)?;
        let mut overview = AdminSearchFilterOverview::try_from(row).map_err(invalid)?;
        overview.match_statistics = stored
            .map(|row| row.match_statistics())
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
struct SearchFilterRow {
    total: i64,
    active: i64,
    inactive_by_user: i64,
    inactive_by_restricted_plan: i64,
    active_with_notifications: i64,
    active_text_only: i64,
    active_text_and_one_image: i64,
    active_enhanced_text_and_four_images: i64,
    created_last_24_hours: i64,
    created_last_7_days: i64,
    created_last_30_days: i64,
    intent_translation_pending: i64,
    intent_translation_failed: i64,
    with_text: i64,
    with_enhanced_description: i64,
    with_price: i64,
    with_availability: i64,
    with_geography: i64,
    with_shipping: i64,
    with_listing_sources: i64,
    with_excluded_listing_sources: i64,
    with_auctions: i64,
    with_listing_dates: i64,
    with_lot_dates: i64,
    users_with_active: i64,
    per_user_mean: Option<f64>,
    per_user_median: Option<f64>,
    per_user_p90: Option<f64>,
    per_user_max: Option<i64>,
    free_at_quota: i64,
    pro_at_quota: i64,
    ultimate_at_quota: i64,
    language_codes: Vec<String>,
    language_filters: Vec<i64>,
    latest_run_window_end: Option<OffsetDateTime>,
    latest_run_status: Option<String>,
    latest_run_filters: i64,
    latest_run_failed_filters: i64,
    last_completed_run_window_end: Option<OffsetDateTime>,
    interrupted_runs_last_30_days: i64,
}

impl TryFrom<SearchFilterRow> for AdminSearchFilterOverview {
    type Error = AdminOverviewRowMappingError;

    fn try_from(row: SearchFilterRow) -> Result<Self, Self::Error> {
        let users_with_active = count("users_with_active", row.users_with_active)?;
        Ok(Self {
            filters: AdminSearchFilterCounts {
                total: count("total", row.total)?,
                by_state: AdminSearchFilterStateCounts {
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
                active_by_matching_evidence_policy: ByMatchingEvidencePolicy {
                    text_only: count("active_text_only", row.active_text_only)?,
                    text_and_one_image: count(
                        "active_text_and_one_image",
                        row.active_text_and_one_image,
                    )?,
                    enhanced_text_and_four_images: count(
                        "active_enhanced_text_and_four_images",
                        row.active_enhanced_text_and_four_images,
                    )?,
                },
                active_by_language: language_counts(row.language_codes, row.language_filters)?,
                created: windows(
                    "created",
                    row.created_last_24_hours,
                    row.created_last_7_days,
                    row.created_last_30_days,
                )?,
                intent_translation: AdminIntentTranslationCounts {
                    pending: count("intent_translation_pending", row.intent_translation_pending)?,
                    failed: count("intent_translation_failed", row.intent_translation_failed)?,
                },
            },
            per_user: AdminSearchFiltersPerUser {
                active_filters_per_user: AdminCountDistribution {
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
            composition: AdminSearchFilterComposition {
                text: count("with_text", row.with_text)?,
                enhanced_description: count(
                    "with_enhanced_description",
                    row.with_enhanced_description,
                )?,
                price: count("with_price", row.with_price)?,
                availability: count("with_availability", row.with_availability)?,
                geography: count("with_geography", row.with_geography)?,
                shipping: count("with_shipping", row.with_shipping)?,
                listing_sources: count("with_listing_sources", row.with_listing_sources)?,
                excluded_listing_sources: count(
                    "with_excluded_listing_sources",
                    row.with_excluded_listing_sources,
                )?,
                auctions: count("with_auctions", row.with_auctions)?,
                listing_dates: count("with_listing_dates", row.with_listing_dates)?,
                lot_dates: count("with_lot_dates", row.with_lot_dates)?,
            },
            matching: AdminSearchFilterMatching {
                latest_run: latest_run(
                    row.latest_run_window_end,
                    row.latest_run_status.as_deref(),
                    row.latest_run_filters,
                    row.latest_run_failed_filters,
                )?,
                last_completed_run_window_end: row.last_completed_run_window_end,
                interrupted_runs_last_30_days: count(
                    "interrupted_runs_last_30_days",
                    row.interrupted_runs_last_30_days,
                )?,
            },
            match_statistics: None,
        })
    }
}

fn language_counts(
    codes: Vec<String>,
    filters: Vec<i64>,
) -> Result<Vec<AdminSearchFilterLanguageCount>, AdminOverviewRowMappingError> {
    if codes.len() != filters.len() {
        return Err(AdminOverviewRowMappingError::Measure {
            field: "language_codes",
            reason: "codes and counts differ in length",
        });
    }
    let mut counts = codes
        .iter()
        .zip(filters)
        .map(|(code, filters)| {
            Ok(AdminSearchFilterLanguageCount {
                language: Language::from_code(code).ok_or(
                    AdminOverviewRowMappingError::Measure {
                        field: "language_codes",
                        reason: "unknown persisted code",
                    },
                )?,
                filters: count("language_filters", filters)?,
            })
        })
        .collect::<Result<Vec<_>, AdminOverviewRowMappingError>>()?;
    counts.sort_by_key(|entry| Reverse(entry.filters));
    Ok(counts)
}

fn latest_run(
    window_end: Option<OffsetDateTime>,
    status: Option<&str>,
    filters: i64,
    failed_filters: i64,
) -> Result<Option<AdminSearchFilterMatchingRun>, AdminOverviewRowMappingError> {
    let (filters, failed_filters) = (
        count("latest_run_filters", filters)?,
        count("latest_run_failed_filters", failed_filters)?,
    );
    let (window_end, status) = match (window_end, status) {
        (None, None) if filters == 0 => return Ok(None),
        (Some(window_end), Some(status)) => (window_end, status),
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "latest_run",
                reason: "a run without its window or status",
            });
        }
    };
    let status = match status {
        "RUNNING" => AdminSearchFilterMatchingRunStatus::Running,
        "COMPLETED" => AdminSearchFilterMatchingRunStatus::Completed,
        "INTERRUPTED" => AdminSearchFilterMatchingRunStatus::Interrupted,
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "latest_run_status",
                reason: "unknown persisted status",
            });
        }
    };
    if failed_filters > filters {
        return Err(AdminOverviewRowMappingError::Measure {
            field: "latest_run_failed_filters",
            reason: "more than the run's saved searches",
        });
    }
    Ok(Some(AdminSearchFilterMatchingRun {
        window_end,
        status,
        filters,
        failed_filters,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn row() -> SearchFilterRow {
        SearchFilterRow {
            total: 3,
            active: 2,
            users_with_active: 1,
            per_user_mean: Some(2.0),
            per_user_median: Some(2.0),
            per_user_p90: Some(2.0),
            per_user_max: Some(2),
            language_codes: vec!["de".to_owned(), "en".to_owned()],
            language_filters: vec![1, 1],
            latest_run_window_end: Some(datetime!(2026-11-29 00:00 UTC)),
            latest_run_status: Some("COMPLETED".to_owned()),
            latest_run_filters: 2,
            latest_run_failed_filters: 1,
            ..Default::default()
        }
    }

    #[test]
    fn should_map_the_latest_run_and_languages_in_code_order_among_equal_counts() {
        let overview = AdminSearchFilterOverview::try_from(row())
            .unwrap_or_else(|error| panic!("search filter overview mapping failed: {error}"));

        assert_eq!(
            vec![Language::De, Language::En],
            overview
                .filters
                .active_by_language
                .iter()
                .map(|entry| entry.language)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            Some(AdminSearchFilterMatchingRun {
                window_end: datetime!(2026-11-29 00:00 UTC),
                status: AdminSearchFilterMatchingRunStatus::Completed,
                filters: 2,
                failed_filters: 1,
            }),
            overview.matching.latest_run
        );
        assert_eq!(2, overview.per_user.active_filters_per_user.max);
    }

    #[test]
    fn should_have_no_latest_run_before_the_first_run() {
        let overview = AdminSearchFilterOverview::try_from(SearchFilterRow {
            latest_run_window_end: None,
            latest_run_status: None,
            latest_run_filters: 0,
            latest_run_failed_filters: 0,
            ..row()
        })
        .unwrap_or_else(|error| panic!("search filter overview mapping failed: {error}"));

        assert_eq!(None, overview.matching.latest_run);
    }

    #[test]
    fn should_reject_counts_that_no_valid_state_yields() {
        for invalid in [
            SearchFilterRow {
                latest_run_status: Some("PAUSED".to_owned()),
                ..row()
            },
            SearchFilterRow {
                latest_run_status: None,
                ..row()
            },
            SearchFilterRow {
                latest_run_failed_filters: 3,
                ..row()
            },
            SearchFilterRow {
                language_codes: vec!["xx".to_owned(), "en".to_owned()],
                ..row()
            },
            SearchFilterRow {
                per_user_mean: None,
                ..row()
            },
            SearchFilterRow {
                created_last_24_hours: 1,
                ..row()
            },
        ] {
            assert!(AdminSearchFilterOverview::try_from(invalid).is_err());
        }
    }
}
