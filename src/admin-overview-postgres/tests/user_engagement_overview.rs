use admin_overview_postgres::{
    SqlxAdminSearchFilterOverviewReaderFactory, SqlxAdminUserEngagementStatisticsRefresherFactory,
    SqlxAdminWatchlistOverviewReaderFactory,
};
use admin_overview_service::{
    AdminCountDistribution, AdminTierQuotas, AdminWindowCounts, ByListingSourceType,
    ports::{
        AdminSearchFilterOverviewReader, AdminSearchFilterOverviewReaderFactory,
        AdminUserEngagementStatisticsRefresher, AdminUserEngagementStatisticsRefresherFactory,
        AdminWatchlistOverviewReader, AdminWatchlistOverviewReaderFactory,
    },
    use_cases::{
        get_admin_overview::{
            AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
        },
        get_admin_search_filter_overview::{
            AdminIntentTranslationCounts, AdminMatchFeedback, AdminSearchFilterComposition,
            AdminSearchFilterMatchingRunStatus, AdminSearchFilterOverview,
            AdminSearchFilterStateCounts, ByMatchingEvidencePolicy,
        },
        get_admin_watchlist_overview::{
            AdminWatchedListings, AdminWatchlistOverview, AdminWatchlistStateCounts,
        },
        refresh_admin_user_engagement_statistics::AdminUserEngagementStatisticsRefresh,
    },
};
use application::transaction::{Transaction, UnitOfWork};
use serde_json::json;
use std::time::Duration;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use uuid::Uuid;

mod support;

use support::{
    IntentPreparationSeed, ListingSeed, SearchFilterSeed, SourceSeed, UserSeed, WatchlistSeed,
    search_document, seed_listing_source, seed_party, seed_product_listing, seed_search_filter,
    seed_search_filter_match, seed_user, seed_watchlist_entry, seed_watchlist_notification,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

fn unit_of_work(pool: sqlx::PgPool) -> platform_postgres::SqlxUnitOfWork {
    platform_postgres::SqlxUnitOfWork::new(pool)
}

async fn read_search_filter_overview() -> AdminSearchFilterOverview {
    let unit_of_work = unit_of_work(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin overview transaction: {error}"));
    let overview = SqlxAdminSearchFilterOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_search_filter_overview(AdminTierQuotas::active_search_filters())
        .await
        .unwrap_or_else(|error| panic!("failed to read search filter overview: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit overview transaction: {error}"));
    overview
}

async fn read_watchlist_overview() -> AdminWatchlistOverview {
    let unit_of_work = unit_of_work(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin overview transaction: {error}"));
    let overview = SqlxAdminWatchlistOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_watchlist_overview(AdminTierQuotas::active_watchlist_entries())
        .await
        .unwrap_or_else(|error| panic!("failed to read watchlist overview: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit overview transaction: {error}"));
    overview
}

async fn refresh(max_age: Duration) -> Option<AdminUserEngagementStatisticsRefresh> {
    let unit_of_work = unit_of_work(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin refresh transaction: {error}"));
    let refresh = SqlxAdminUserEngagementStatisticsRefresherFactory::new()
        .in_transaction(&mut tx)
        .refresh_if_older_than(max_age)
        .await
        .unwrap_or_else(|error| panic!("failed to refresh engagement statistics: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit refresh transaction: {error}"));
    refresh
}

async fn seed_matching_run(
    pool: &sqlx::PgPool,
    window_end_hours_ago: i32,
    status: &str,
    filters: &[(Uuid, Uuid, i32)],
) {
    let window_end = sqlx::query_scalar::<_, time::OffsetDateTime>(
        "INSERT INTO search_filter_matching_runs (window_end, status) VALUES (date_trunc('hour', now()) - make_interval(hours => $1), $2) RETURNING window_end",
    )
    .bind(window_end_hours_ago)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("failed to seed matching run: {error}"));
    for &(user_id, user_search_filter_id, failed_attempts) in filters {
        sqlx::query(
            "INSERT INTO search_filter_matching_run_filters (window_end, user_id, user_search_filter_id, snapshot, failed_attempts) VALUES ($1, $2, $3, '{}'::jsonb, $4)",
        )
        .bind(window_end)
        .bind(user_id)
        .bind(user_search_filter_id)
        .bind(failed_attempts)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("failed to seed matching run filter: {error}"));
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_saved_searches_live_before_the_first_calculation() {
    let pool = get_postgres_client().await;
    let free_user = seed_user(&pool, UserSeed::FREE).await;
    let pro_user = seed_user(
        &pool,
        UserSeed {
            tier: "PRO",
            ..UserSeed::FREE
        },
    )
    .await;
    let priced = seed_search_filter(
        &pool,
        free_user,
        SearchFilterSeed {
            search: search_document(json!({
                "price_query": { "max": 50_000 },
                "listing_source_id_query": [Uuid::now_v7()],
                "created_query": { "min": null, "max": null },
            })),
            created_hours_ago: 2,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    let located = seed_search_filter(
        &pool,
        free_user,
        SearchFilterSeed {
            search: search_document(json!({
                "geography": { "type": "COUNTRY", "country": "DE" },
                "lot_scheduled_closes_query": { "min": "2026-12-01T00:00:00Z", "max": null },
                "price_query": {},
            })),
            notifications: false,
            language: "en",
            intent_preparation: IntentPreparationSeed::Legacy,
            intent_translation_attempted: true,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter(
        &pool,
        free_user,
        SearchFilterSeed {
            search: search_document(json!({ "product_listing_query": [" "] })),
            matching_evidence_policy: "ENHANCED_TEXT_AND_FOUR_IMAGES",
            enhanced_description: Some("A Biedermeier chest of drawers"),
            intent_preparation: IntentPreparationSeed::Missing,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter(
        &pool,
        pro_user,
        SearchFilterSeed {
            search: search_document(json!({ "product_listing_query": [] })),
            matching_evidence_policy: "TEXT_AND_ONE_IMAGE",
            intent_preparation: IntentPreparationSeed::Missing,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter(
        &pool,
        pro_user,
        SearchFilterSeed {
            state: "INACTIVE_BY_RESTRICTED_PLAN",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    let edited = seed_search_filter(
        &pool,
        pro_user,
        SearchFilterSeed {
            state: "INACTIVE_BY_USER",
            intent_preparation: IntentPreparationSeed::Missing,
            intent_translation_attempted: true,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    // Reactivated after its attempt failed: pending, but not failed since its update.
    if let Err(error) = sqlx::query(
        "UPDATE search_filters SET state = 'ACTIVE', updated = now() + interval '1 hour' WHERE user_search_filter_id = $1",
    )
    .bind(edited)
    .execute(&pool)
    .await
    {
        panic!("failed to update search filter: {error}");
    }
    seed_matching_run(&pool, 48, "COMPLETED", &[(free_user, priced, 0)]).await;
    seed_matching_run(&pool, 30, "INTERRUPTED", &[]).await;
    seed_matching_run(
        &pool,
        6,
        "RUNNING",
        &[(free_user, priced, 0), (free_user, located, 2)],
    )
    .await;

    let overview = read_search_filter_overview().await;

    let filters = overview.filters;
    assert_eq!(6, filters.total);
    assert_eq!(
        AdminSearchFilterStateCounts {
            active: 5,
            inactive_by_user: 0,
            inactive_by_restricted_plan: 1,
        },
        filters.by_state
    );
    assert_eq!(4, filters.active_with_notifications);
    assert_eq!(
        ByMatchingEvidencePolicy {
            text_only: 3,
            text_and_one_image: 1,
            enhanced_text_and_four_images: 1,
        },
        filters.active_by_matching_evidence_policy
    );
    let languages: Vec<(&str, u64)> = filters
        .active_by_language
        .iter()
        .map(|entry| (entry.language.as_str(), entry.filters))
        .collect();
    assert_eq!(vec![("de", 4), ("en", 1)], languages);
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 1,
            last_30_days: 1,
        },
        filters.created
    );
    // The located search has text and a preparation from before requirements, and its last
    // attempt to prepare it again failed; the enhanced one is pending
    // through its description; the edited one failed only before its update; the pro user's
    // empty search has nothing to translate.
    assert_eq!(
        AdminIntentTranslationCounts {
            pending: 3,
            failed: 1,
        },
        filters.intent_translation
    );
    assert_eq!(
        AdminSearchFilterComposition {
            text: 3,
            enhanced_description: 1,
            price: 1,
            geography: 1,
            listing_sources: 1,
            lot_dates: 1,
            ..Default::default()
        },
        overview.composition
    );
    assert_eq!(
        AdminCountDistribution {
            mean: 2.5,
            median: 2.5,
            p90: 2.9,
            max: 3,
        },
        overview.per_user.active_filters_per_user
    );
    assert_eq!(
        AdminOverviewUserTierCounts {
            free: 1,
            ..Default::default()
        },
        overview.per_user.users_at_quota
    );
    let latest_run = overview
        .matching
        .latest_run
        .unwrap_or_else(|| panic!("the latest run is missing"));
    assert_eq!(
        (AdminSearchFilterMatchingRunStatus::Running, 2, 1),
        (
            latest_run.status,
            latest_run.filters,
            latest_run.failed_filters
        )
    );
    assert!(overview.matching.last_completed_run_window_end.is_some());
    assert_eq!(1, overview.matching.interrupted_runs_last_30_days);
    assert_eq!(None, overview.match_statistics);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_store_match_and_alert_statistics_and_skip_a_current_calculation() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, UserSeed::FREE).await;
    let party_id = seed_party(&pool).await;
    let source = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let mut listings = Vec::new();
    for _ in 0..5 {
        listings.push(seed_product_listing(&pool, source, ListingSeed::ACTIVE).await);
    }
    let busy = seed_search_filter(&pool, user, SearchFilterSeed::active()).await;
    let idle = seed_search_filter(
        &pool,
        user,
        SearchFilterSeed {
            matching_evidence_policy: "TEXT_AND_ONE_IMAGE",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    let paused = seed_search_filter(
        &pool,
        user,
        SearchFilterSeed {
            state: "INACTIVE_BY_USER",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter_match(&pool, user, busy, listings[0], Some(true), 2).await;
    seed_search_filter_match(&pool, user, busy, listings[1], Some(false), 50).await;
    seed_search_filter_match(&pool, user, busy, listings[2], None, 100).await;
    seed_search_filter_match(&pool, user, paused, listings[3], Some(true), 300).await;
    seed_search_filter_match(&pool, user, idle, listings[4], None, 1_000).await;
    seed_watchlist_notification(&pool, user, listings[0], "WATCHLIST_PRICE_CHANGED", 1).await;
    seed_watchlist_notification(&pool, user, listings[1], "WATCHLIST_PRICE_CHANGED", 400).await;
    seed_watchlist_notification(
        &pool,
        user,
        listings[0],
        "WATCHLIST_AVAILABILITY_CHANGED",
        100,
    )
    .await;
    seed_watchlist_notification(
        &pool,
        user,
        listings[2],
        "WATCHLIST_AVAILABILITY_CHANGED",
        1_000,
    )
    .await;

    let stored = refresh(Duration::from_secs(3600))
        .await
        .unwrap_or_else(|| panic!("the first refresh stored nothing"));
    let current = refresh(Duration::from_secs(3600)).await;

    assert_eq!(
        (5, 2),
        (stored.search_filter_matches, stored.active_search_filters)
    );
    assert_eq!(None, current);
    let statistics = read_search_filter_overview()
        .await
        .match_statistics
        .unwrap_or_else(|| panic!("the stored match statistics are missing"));
    assert_eq!(stored.as_of, statistics.as_of);
    assert_eq!(5, statistics.total);
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 3,
            last_30_days: 4,
        },
        statistics.created
    );
    // The busy search has three matches in 7 days, the idle one none in 30 days.
    assert_eq!(
        AdminCountDistribution {
            mean: 1.5,
            median: 1.5,
            p90: 2.7,
            max: 3,
        },
        statistics.per_active_filter_last_7_days
    );
    assert_eq!(1, statistics.active_filters_without_matches_last_30_days);
    assert_eq!(
        AdminMatchFeedback {
            positive: 2,
            negative: 1,
            none: 1,
        },
        statistics.feedback_last_30_days.all
    );
    assert_eq!(
        AdminMatchFeedback::default(),
        statistics
            .feedback_last_30_days
            .by_matching_evidence_policy
            .text_and_one_image
    );
    let alerts = read_watchlist_overview()
        .await
        .alerts
        .unwrap_or_else(|| panic!("the stored watchlist alerts are missing"));
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 1,
            last_30_days: 2,
        },
        alerts.price_changed
    );
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 0,
            last_7_days: 1,
            last_30_days: 1,
        },
        alerts.availability_changed
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_watchlist_entries_and_watched_listings_live() {
    let pool = get_postgres_client().await;
    let free_user = seed_user(&pool, UserSeed::FREE).await;
    let ultimate_user = seed_user(
        &pool,
        UserSeed {
            tier: "ULTIMATE",
            ..UserSeed::FREE
        },
    )
    .await;
    let party_id = seed_party(&pool).await;
    let dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let auction_house = seed_listing_source(
        &pool,
        party_id,
        SourceSeed {
            listing_source_type: "AUCTION_HOUSE",
            platform_technology: None,
        },
    )
    .await;
    let popular = seed_product_listing(&pool, dealer, ListingSeed::ACTIVE).await;
    let sold = seed_product_listing(
        &pool,
        dealer,
        ListingSeed {
            availability: Some("SOLD_OUT"),
            ..ListingSeed::ACTIVE
        },
    )
    .await;
    let withdrawn = seed_product_listing(&pool, auction_house, ListingSeed::WITHDRAWN).await;
    let unwatched = seed_product_listing(&pool, dealer, ListingSeed::ACTIVE).await;
    seed_watchlist_entry(
        &pool,
        free_user,
        popular,
        WatchlistSeed {
            created_hours_ago: 3,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_entry(&pool, ultimate_user, popular, WatchlistSeed::ACTIVE).await;
    seed_watchlist_entry(
        &pool,
        ultimate_user,
        sold,
        WatchlistSeed {
            notifications: false,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_entry(&pool, ultimate_user, withdrawn, WatchlistSeed::ACTIVE).await;
    seed_watchlist_entry(
        &pool,
        free_user,
        unwatched,
        WatchlistSeed {
            state: "INACTIVE_BY_USER",
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;

    let overview = read_watchlist_overview().await;

    let entries = overview.entries;
    assert_eq!(5, entries.total);
    assert_eq!(
        AdminWatchlistStateCounts {
            active: 4,
            inactive_by_user: 1,
            inactive_by_restricted_plan: 0,
        },
        entries.by_state
    );
    assert_eq!(3, entries.active_with_notifications);
    assert_eq!(1, entries.created.last_24_hours);
    assert_eq!(
        AdminCountDistribution {
            mean: 2.0,
            median: 2.0,
            p90: 2.8,
            max: 3,
        },
        overview.per_user.active_entries_per_user
    );
    assert_eq!(
        AdminOverviewUserTierCounts::default(),
        overview.per_user.users_at_quota
    );
    assert_eq!(
        AdminWatchedListings {
            total: 3,
            by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                active: 2,
                withdrawn: 1,
            },
            active_sold_or_unavailable: 1,
            by_source_type: ByListingSourceType {
                dealer: 2,
                auction_house: 1,
                ..Default::default()
            },
            with_multiple_watchers: 1,
            max_watchers: 2,
        },
        overview.watched_listings
    );
    assert_eq!(None, overview.alerts);
}
