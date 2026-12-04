use admin_overview_postgres::{
    SqlxAdminDailyStatisticsReaderFactory, SqlxAdminDailyStatisticsRecorderFactory,
};
use admin_overview_service::{
    AdminDailyListingSourceStatistics, AdminDailyProductListingCoverage,
    AdminDailyProductListingStatistics, AdminDailySearchFilterStatistics, AdminDailyStatistics,
    AdminDailyUserStatistics, AdminDailyWatchlistStatistics, AdminHistory, AdminHistoryDays,
    ByListingSourceType,
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory,
        AdminDailyStatisticsRecorder, AdminDailyStatisticsRecorderFactory,
    },
    use_cases::{
        get_admin_overview::{
            AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
        },
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        get_admin_search_filter_overview::{
            AdminMatchFeedback, AdminSearchFilterMatchingRun, AdminSearchFilterMatchingRunStatus,
            AdminSearchFilterStateCounts, ByMatchingEvidencePolicy,
        },
        get_admin_user_overview::{AdminActiveUsers, AdminActiveUsersByTier},
        get_admin_watchlist_overview::AdminWatchlistStateCounts,
        record_admin_daily_statistics::AdminDailyStatisticsRecord,
    },
};
use application::transaction::{Transaction, UnitOfWork};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Date, Duration, OffsetDateTime};
use uuid::Uuid;

mod support;

use support::{
    ListingSeed, SearchFilterSeed, SourceSeed, UserSeed, WatchlistSeed, seed_listing_source,
    seed_party, seed_product_listing, seed_search_filter, seed_search_filter_match, seed_user,
    seed_watchlist_entry, seed_watchlist_notification,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

async fn unit_of_work() -> platform_postgres::SqlxUnitOfWork {
    platform_postgres::SqlxUnitOfWork::new(get_postgres_client().await)
}

async fn record() -> Option<AdminDailyStatisticsRecord> {
    let unit_of_work = unit_of_work().await;
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin record transaction: {error}"));
    let record = SqlxAdminDailyStatisticsRecorderFactory::new()
        .in_transaction(&mut tx)
        .record_previous_day()
        .await
        .unwrap_or_else(|error| panic!("failed to record daily statistics: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit record transaction: {error}"));
    record
}

async fn read_history(days: u16) -> AdminHistory<AdminDailyStatistics> {
    let days = AdminHistoryDays::try_from(days)
        .unwrap_or_else(|error| panic!("invalid history days: {error}"));
    let unit_of_work = unit_of_work().await;
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin history transaction: {error}"));
    let history = SqlxAdminDailyStatisticsReaderFactory::new()
        .in_transaction(&mut tx)
        .read_daily_statistics(days)
        .await
        .unwrap_or_else(|error| panic!("failed to read daily statistics: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit history transaction: {error}"));
    history
}

async fn execute(
    pool: &sqlx::PgPool,
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
) {
    if let Err(error) = query.execute(pool).await {
        panic!("failed to seed daily data: {error}");
    }
}

/// The UTC day before the database's current one, the day a record covers, and the whole hours
/// since it ended. A seed `hours + 12` hours ago lies within that day, `hours + 25` before it.
async fn previous_day(pool: &sqlx::PgPool) -> (Date, i32) {
    sqlx::query_as::<_, (Date, i32)>(
        "SELECT (now() AT TIME ZONE 'UTC')::date - 1, EXTRACT(HOUR FROM now() AT TIME ZONE 'UTC')::integer",
    )
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("failed to read the database day: {error}"))
}

/// A user last active `days_after` days after the recorded day; negative is before it.
async fn last_active(pool: &sqlx::PgPool, user_id: Uuid, days_after: i32) {
    execute(
        pool,
        sqlx::query(
            "UPDATE users SET last_active_on = (now() AT TIME ZONE 'UTC')::date - 1 + $2::integer WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(days_after),
    )
    .await;
}

async fn seed_account_deletion(pool: &sqlx::PgPool, created_hours_ago: i32) {
    let user_id = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO user_identity_deletions (user_id, issuer, subject, created) VALUES ($1, 'https://issuer.example.test', $2, now() - make_interval(hours => $3))",
        )
        .bind(user_id)
        .bind(user_id.to_string())
        .bind(created_hours_ago),
    )
    .await;
}

async fn seed_connected_app(pool: &sqlx::PgPool, user_id: Uuid, last_used_hours_ago: i32) {
    execute(
        pool,
        sqlx::query(
            "INSERT INTO oauth_connections (connection_id, user_id, client_id, client_name, scopes, created, last_used) SELECT $1, $2, 'https://app.example.test/client', 'App', ARRAY['watchlist:read'], created, now() - make_interval(hours => $3) FROM users WHERE user_id = $2",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(last_used_hours_ago),
    )
    .await;
}

/// A matching run whose window ended `window_end_hours_ago` full hours before the current hour.
async fn seed_matching_run(
    pool: &sqlx::PgPool,
    window_end_hours_ago: i32,
    status: &str,
    filters: &[(Uuid, Uuid, i32)],
) {
    let window_end = sqlx::query_scalar::<_, OffsetDateTime>(
        "INSERT INTO search_filter_matching_runs (window_end, status) VALUES (date_trunc('hour', now()) - make_interval(hours => $1), $2) RETURNING window_end",
    )
    .bind(window_end_hours_ago)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("failed to seed matching run: {error}"));
    for &(user_id, user_search_filter_id, failed_attempts) in filters {
        execute(
            pool,
            sqlx::query(
                "INSERT INTO search_filter_matching_run_filters (window_end, user_id, user_search_filter_id, snapshot, failed_attempts) VALUES ($1, $2, $3, '{}'::jsonb, $4)",
            )
            .bind(window_end)
            .bind(user_id)
            .bind(user_search_filter_id)
            .bind(failed_attempts),
        )
        .await;
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_the_previous_day_once_and_read_it_back() {
    let pool = get_postgres_client().await;
    let (day, hours) = previous_day(&pool).await;
    let (within_day, before_day, after_day) = (hours + 12, hours + 25, 0);
    let days_before = |days: i32| within_day + 24 * days;

    let party_id = seed_party(&pool).await;
    let dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let auction_house = seed_listing_source(
        &pool,
        party_id,
        SourceSeed {
            listing_source_type: "AUCTION_HOUSE",
            ..SourceSeed::DEALER
        },
    )
    .await;
    let new_listing = seed_product_listing(
        &pool,
        dealer,
        ListingSeed {
            availability: Some("AVAILABLE"),
            images: 1,
            embedded: true,
            created_hours_ago: within_day,
            ..ListingSeed::ACTIVE
        },
    )
    .await;
    let sold_listing = seed_product_listing(
        &pool,
        dealer,
        ListingSeed {
            availability: Some("SOLD_OUT"),
            created_hours_ago: within_day,
            ..ListingSeed::ACTIVE
        },
    )
    .await;
    let withdrawn_listing = seed_product_listing(
        &pool,
        auction_house,
        ListingSeed {
            created_hours_ago: before_day,
            ..ListingSeed::WITHDRAWN
        },
    )
    .await;
    let todays_listing = seed_product_listing(
        &pool,
        auction_house,
        ListingSeed {
            created_hours_ago: after_day,
            ..ListingSeed::ACTIVE
        },
    )
    .await;

    let signed_up = seed_user(
        &pool,
        UserSeed {
            marketing_email_consent: true,
            consent_changed_hours_ago: Some(within_day),
            created_hours_ago: within_day,
            ..UserSeed::FREE
        },
    )
    .await;
    last_active(&pool, signed_up, 0).await;
    let pro = seed_user(
        &pool,
        UserSeed {
            tier: "PRO",
            consent_changed_hours_ago: Some(within_day),
            ..UserSeed::FREE
        },
    )
    .await;
    last_active(&pool, pro, -3).await;
    seed_connected_app(&pool, pro, within_day).await;
    let ultimate = seed_user(
        &pool,
        UserSeed {
            tier: "ULTIMATE",
            suspended: true,
            marketing_email_consent: true,
            consent_changed_hours_ago: Some(days_before(20)),
            ..UserSeed::FREE
        },
    )
    .await;
    last_active(&pool, ultimate, -20).await;
    seed_connected_app(&pool, ultimate, days_before(10)).await;
    let active_after_midnight = seed_user(&pool, UserSeed::FREE).await;
    last_active(&pool, active_after_midnight, 1).await;
    seed_account_deletion(&pool, within_day).await;
    seed_account_deletion(&pool, before_day).await;

    let new_filter = seed_search_filter(
        &pool,
        signed_up,
        SearchFilterSeed {
            created_hours_ago: within_day,
            ..SearchFilterSeed::active()
        },
    )
    .await;
    let quiet_filter = seed_search_filter(
        &pool,
        pro,
        SearchFilterSeed {
            notifications: false,
            matching_evidence_policy: "TEXT_AND_ONE_IMAGE",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter(
        &pool,
        pro,
        SearchFilterSeed {
            state: "INACTIVE_BY_USER",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_search_filter_match(&pool, signed_up, new_filter, new_listing, None, within_day).await;
    seed_search_filter_match(
        &pool,
        signed_up,
        new_filter,
        todays_listing,
        None,
        after_day,
    )
    .await;
    let ten_days_before = days_before(10);
    seed_search_filter_match(
        &pool,
        pro,
        quiet_filter,
        withdrawn_listing,
        Some(true),
        ten_days_before,
    )
    .await;
    seed_search_filter_match(
        &pool,
        pro,
        quiet_filter,
        sold_listing,
        Some(false),
        days_before(40),
    )
    .await;
    seed_matching_run(
        &pool,
        hours + 21,
        "COMPLETED",
        &[(signed_up, new_filter, 1), (pro, quiet_filter, 0)],
    )
    .await;
    seed_matching_run(&pool, hours + 45, "INTERRUPTED", &[]).await;

    seed_watchlist_entry(
        &pool,
        signed_up,
        new_listing,
        WatchlistSeed {
            created_hours_ago: within_day,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_entry(
        &pool,
        pro,
        sold_listing,
        WatchlistSeed {
            notifications: false,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_entry(
        &pool,
        active_after_midnight,
        sold_listing,
        WatchlistSeed {
            notifications: false,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_entry(
        &pool,
        ultimate,
        withdrawn_listing,
        WatchlistSeed {
            state: "INACTIVE_BY_USER",
            notifications: false,
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_watchlist_notification(
        &pool,
        signed_up,
        new_listing,
        "WATCHLIST_PRICE_CHANGED",
        within_day,
    )
    .await;
    seed_watchlist_notification(
        &pool,
        active_after_midnight,
        sold_listing,
        "WATCHLIST_AVAILABILITY_CHANGED",
        within_day,
    )
    .await;
    seed_watchlist_notification(
        &pool,
        pro,
        sold_listing,
        "WATCHLIST_AVAILABILITY_CHANGED",
        before_day,
    )
    .await;

    let before_record = read_history(2).await;
    let recorded = record().await;
    let repeated = record().await;
    let history = read_history(2).await;

    assert!(before_record.days.is_empty());
    let recorded =
        recorded.unwrap_or_else(|| panic!("the previous day was not recorded on the first run"));
    assert_eq!(day, recorded.day);
    assert_eq!(None, repeated);
    assert_eq!((day - Duration::days(1), day), (history.from, history.to));
    let [recorded_day] = history.days.as_slice() else {
        panic!("expected one recorded day, got {:?}", history.days);
    };
    assert_eq!(
        (day, recorded.as_of),
        (recorded_day.day, recorded_day.as_of)
    );
    let matching_run_window_end = recorded_day
        .statistics
        .search_filters
        .matching_run
        .map(|run| run.window_end);
    assert_eq!(
        Some(day.midnight().assume_utc() + Duration::hours(3)),
        matching_run_window_end
    );
    assert_eq!(
        AdminDailyStatistics {
            users: AdminDailyUserStatistics {
                total: 4,
                by_tier: AdminOverviewUserTierCounts {
                    free: 2,
                    pro: 1,
                    ultimate: 1,
                },
                suspended: 1,
                signups: 1,
                deletions: 1,
                active: AdminActiveUsers {
                    today: 2,
                    last_7_days: 3,
                    last_30_days: 4,
                },
                active_by_tier: AdminActiveUsersByTier {
                    free: AdminActiveUsers {
                        today: 2,
                        last_7_days: 2,
                        last_30_days: 2,
                    },
                    pro: AdminActiveUsers {
                        today: 0,
                        last_7_days: 1,
                        last_30_days: 1,
                    },
                    ultimate: AdminActiveUsers {
                        today: 0,
                        last_7_days: 0,
                        last_30_days: 1,
                    },
                },
                with_marketing_consent: 2,
                marketing_consent_granted: 1,
                marketing_consent_withdrawn: 1,
                with_active_search_filter: 2,
                with_active_watchlist: 3,
                with_integration: 2,
                with_integration_used_last_7_days: 1,
            },
            search_filters: AdminDailySearchFilterStatistics {
                total: 3,
                by_state: AdminSearchFilterStateCounts {
                    active: 2,
                    inactive_by_user: 1,
                    inactive_by_restricted_plan: 0,
                },
                active_with_notifications: 1,
                active_by_matching_evidence_policy: ByMatchingEvidencePolicy {
                    text_only: 1,
                    text_and_one_image: 1,
                    enhanced_text_and_four_images: 0,
                },
                created: 1,
                matches_created: 1,
                match_feedback_last_30_days: AdminMatchFeedback {
                    positive: 1,
                    negative: 0,
                    none: 1,
                },
                matching_run: matching_run_window_end.map(|window_end| {
                    AdminSearchFilterMatchingRun {
                        window_end,
                        status: AdminSearchFilterMatchingRunStatus::Completed,
                        filters: 2,
                        failed_filters: 1,
                    }
                }),
            },
            watchlist: AdminDailyWatchlistStatistics {
                total: 4,
                by_state: AdminWatchlistStateCounts {
                    active: 3,
                    inactive_by_user: 1,
                    inactive_by_restricted_plan: 0,
                },
                active_with_notifications: 1,
                created: 1,
                watched_listings: 2,
                watched_listings_active_sold_or_unavailable: 1,
                price_changed_alerts: 1,
                availability_changed_alerts: 1,
            },
            listing_sources: AdminDailyListingSourceStatistics {
                total: 2,
                by_type: ByListingSourceType {
                    dealer: 1,
                    auction_house: 1,
                    marketplace: 0,
                    auction_platform: 0,
                },
                with_new_listings: 1,
            },
            product_listings: AdminDailyProductListingStatistics {
                total: 4,
                by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                    active: 3,
                    withdrawn: 1,
                },
                created: 2,
                coverage: AdminDailyProductListingCoverage {
                    measurement: AdminProductListingMeasurement::Exact,
                    images: 1.0 / 3.0,
                    availability: 2.0 / 3.0,
                    embedding: 1.0 / 3.0,
                },
            },
        },
        recorded_day.statistics
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_read_the_recorded_days_of_the_requested_range_oldest_first() {
    let pool = get_postgres_client().await;
    let (day, _) = previous_day(&pool).await;
    let earlier = day - Duration::days(30);

    assert!(record().await.is_some());
    execute(
        &pool,
        sqlx::query(
            "UPDATE admin_daily_statistics SET day = day - 30, as_of = as_of - interval '30 days'",
        ),
    )
    .await;
    assert!(record().await.is_some());

    let month = read_history(30).await;
    let longer = read_history(31).await;

    assert_eq!((day - Duration::days(29), day), (month.from, month.to));
    assert_eq!(
        vec![day],
        month.days.iter().map(|day| day.day).collect::<Vec<_>>()
    );
    assert_eq!((earlier, day), (longer.from, longer.to));
    assert_eq!(
        vec![earlier, day],
        longer.days.iter().map(|day| day.day).collect::<Vec<_>>()
    );
    assert_eq!(
        AdminDailyProductListingCoverage {
            measurement: AdminProductListingMeasurement::Exact,
            images: 0.0,
            availability: 0.0,
            embedding: 0.0,
        },
        longer.days[0].statistics.product_listings.coverage
    );
}
