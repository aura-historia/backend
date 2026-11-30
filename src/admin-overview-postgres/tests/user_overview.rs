use admin_overview_postgres::SqlxAdminUserOverviewReaderFactory;
use admin_overview_service::{
    AdminWindowCounts,
    ports::{AdminUserOverviewReader, AdminUserOverviewReaderFactory},
    use_cases::{
        get_admin_overview::{AdminOverviewUserRoleCounts, AdminOverviewUserTierCounts},
        get_admin_user_overview::{
            AdminActiveUsers, AdminActiveUsersByTier, AdminCountryCount, AdminIntegrationUsers,
            AdminLanguageCount, AdminMeasurementUnitCounts, AdminUserActivity, AdminUserEngagement,
            AdminUserIntegrations, AdminUserOverview,
        },
    },
};
use application::transaction::{Transaction, UnitOfWork};
use geo::CountryCode;
use localization::Language;
use serde_json::json;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use uuid::Uuid;

mod support;

use support::{
    ListingSeed, SearchFilterSeed, SourceSeed, UserSeed, WatchlistSeed, seed_listing_source,
    seed_party, seed_product_listing, seed_search_filter, seed_user, seed_watchlist_entry,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

async fn read_overview() -> AdminUserOverview {
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin overview transaction: {error}"));
    let overview = SqlxAdminUserOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_user_overview()
        .await
        .unwrap_or_else(|error| panic!("failed to read user overview: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit overview transaction: {error}"));
    overview
}

async fn execute(
    pool: &sqlx::PgPool,
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
) {
    if let Err(error) = query.execute(pool).await {
        panic!("failed to seed user data: {error}");
    }
}

async fn seed_personal_access_token(pool: &sqlx::PgPool, user_id: Uuid, expires_in_hours: i32) {
    let access_token_id = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO access_tokens (access_token_id, user_id, token_short, token_hash, name, origin, expires_at) VALUES ($1, $2, $3, 'hash', 'Script', 'USER', now() + make_interval(hours => $4))",
        )
        .bind(access_token_id)
        .bind(user_id)
        .bind(access_token_id.simple().to_string())
        .bind(expires_in_hours),
    )
    .await;
}

/// A connection to the metadata document client `client_id`, made `minutes_after_signup`
/// after the user's account was created.
async fn seed_connected_app(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    (client_id, client_name): (&str, &str),
    minutes_after_signup: i32,
    last_used_hours_ago: i32,
) {
    execute(
        pool,
        sqlx::query(
            "INSERT INTO oauth_connections (connection_id, user_id, client_id, client_name, scopes, created, last_used) SELECT $1, $2, $3, $4, ARRAY['watchlist:read'], created + make_interval(mins => $5), now() - make_interval(hours => $6) FROM users WHERE user_id = $2",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(client_id)
        .bind(client_name)
        .bind(minutes_after_signup)
        .bind(last_used_hours_ago),
    )
    .await;
}

const CHATGPT: (&str, &str) = ("https://chatgpt.com/connector/oauth/client.json", "ChatGPT");
const CLAUDE: (&str, &str) = (
    "https://claude.ai/oauth/mcp-oauth-client-metadata",
    "Claude",
);
const CLAUDE_CODE: (&str, &str) = (
    "https://claude.ai/oauth/claude-code-client-metadata",
    "Claude Code",
);

async fn browse_from_country(pool: &sqlx::PgPool, user_id: Uuid, country: &str) {
    execute(
        pool,
        sqlx::query("INSERT INTO user_browsing_destinations (user_id, country) VALUES ($1, $2)")
            .bind(user_id)
            .bind(country),
    )
    .await;
}

async fn browse_from_address(pool: &sqlx::PgPool, user_id: Uuid) {
    let address_id = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO user_addresses (address_id, user_id, label, geography) VALUES ($1, $2, 'Home', $3)",
        )
        .bind(address_id)
        .bind(user_id)
        .bind(json!({ "country": "DE" })),
    )
    .await;
    execute(
        pool,
        sqlx::query("INSERT INTO user_browsing_destinations (user_id, address_id) VALUES ($1, $2)")
            .bind(user_id)
            .bind(address_id),
    )
    .await;
}

async fn seed_account_deletion(pool: &sqlx::PgPool, created_hours_ago: i32, completed: bool) {
    let user_id = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO user_identity_deletions (user_id, issuer, subject, username, created, completed_at) VALUES ($1, 'https://issuer.example.test', $2, CASE WHEN $4 THEN 'deleted-user' END, now() - make_interval(hours => $3), CASE WHEN $4 THEN now() END)",
        )
        .bind(user_id)
        .bind(user_id.to_string())
        .bind(created_hours_ago)
        .bind(completed),
    )
    .await;
}

/// A user of `tier` last active `days_ago` UTC days before today; `None` when never recorded.
async fn seed_active_user(pool: &sqlx::PgPool, tier: &'static str, days_ago: Option<i32>) {
    let user_id = seed_user(
        pool,
        UserSeed {
            tier,
            ..UserSeed::FREE
        },
    )
    .await;
    execute(
        pool,
        sqlx::query(
            "UPDATE users SET last_active_on = (now() AT TIME ZONE 'UTC')::date - $2 WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(days_ago),
    )
    .await;
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_users_active_in_runs_of_utc_days_overall_and_by_tier() {
    let pool = get_postgres_client().await;
    for (tier, days_ago) in [
        ("FREE", Some(0)),
        ("FREE", Some(6)),
        ("FREE", Some(30)),
        ("FREE", None),
        ("PRO", Some(7)),
        ("PRO", None),
        ("ULTIMATE", Some(0)),
        ("ULTIMATE", Some(29)),
    ] {
        seed_active_user(&pool, tier, days_ago).await;
    }

    let overview = read_overview().await;

    let active = |today, last_7_days, last_30_days| AdminActiveUsers {
        today,
        last_7_days,
        last_30_days,
    };
    assert_eq!(
        AdminUserActivity {
            active: active(2, 3, 5),
            active_by_tier: AdminActiveUsersByTier {
                free: active(1, 2, 2),
                pro: active(0, 0, 1),
                ultimate: active(1, 1, 2),
            },
        },
        overview.activity
    );
    assert_eq!(8, overview.accounts.total);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_return_empty_user_overview() {
    assert_eq!(AdminUserOverview::default(), read_overview().await);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_users_by_account_consent_engagement_preference_and_deletion() {
    let pool = get_postgres_client().await;
    let new_subscriber = seed_user(
        &pool,
        UserSeed {
            marketing_email_consent: true,
            consent_changed_hours_ago: Some(2),
            created_hours_ago: 2,
            language: Some("de"),
            currency: Some("EUR"),
            measurement_unit: Some("METRIC"),
            shows_sensitive_content: true,
            ..UserSeed::FREE
        },
    )
    .await;
    let pro_admin = seed_user(
        &pool,
        UserSeed {
            tier: "PRO",
            role: "ADMIN",
            stripe_customer: true,
            consent_changed_hours_ago: Some(30),
            created_hours_ago: 400,
            language: Some("en"),
            ..UserSeed::FREE
        },
    )
    .await;
    let lapsed = seed_user(
        &pool,
        UserSeed {
            stripe_customer: true,
            suspended: true,
            language: Some("en"),
            measurement_unit: Some("IMPERIAL"),
            ..UserSeed::FREE
        },
    )
    .await;
    let party_id = seed_party(&pool).await;
    let source = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let listing = seed_product_listing(&pool, source, ListingSeed::ACTIVE).await;
    seed_watchlist_entry(&pool, new_subscriber, listing, WatchlistSeed::ACTIVE).await;
    seed_watchlist_entry(
        &pool,
        lapsed,
        listing,
        WatchlistSeed {
            state: "INACTIVE_BY_USER",
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;
    seed_search_filter(&pool, new_subscriber, SearchFilterSeed::active()).await;
    seed_search_filter(&pool, pro_admin, SearchFilterSeed::active()).await;
    seed_personal_access_token(&pool, new_subscriber, 24).await;
    seed_personal_access_token(&pool, lapsed, -1).await;
    // The pro admin signed up through ChatGPT and later added Claude; the lapsed user connected
    // two Claude clients, which count as one integration.
    seed_connected_app(&pool, pro_admin, CHATGPT, 5, 1).await;
    seed_connected_app(&pool, pro_admin, CLAUDE, 600, 200).await;
    seed_connected_app(&pool, lapsed, CLAUDE, 5_000, 300).await;
    seed_connected_app(&pool, lapsed, CLAUDE_CODE, 6_000, 250).await;
    browse_from_country(&pool, new_subscriber, "DE").await;
    browse_from_address(&pool, pro_admin).await;
    seed_account_deletion(&pool, 3, true).await;
    seed_account_deletion(&pool, 200, false).await;

    let overview = read_overview().await;

    let accounts = overview.accounts;
    assert_eq!(3, accounts.total);
    assert_eq!(
        AdminOverviewUserTierCounts {
            free: 2,
            pro: 1,
            ultimate: 0,
        },
        accounts.by_tier
    );
    assert_eq!(
        AdminOverviewUserRoleCounts { user: 2, admin: 1 },
        accounts.by_role
    );
    assert_eq!(
        (1, 1, 1),
        (
            accounts.suspended,
            accounts.paying,
            accounts.stripe_customers_on_free
        )
    );
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 1,
            last_30_days: 2,
        },
        accounts.signups
    );
    let consent = overview.marketing_consent;
    assert_eq!((1, 2), (consent.with_consent, consent.without_consent));
    assert_eq!(
        AdminOverviewUserTierCounts {
            free: 1,
            ..Default::default()
        },
        consent.with_consent_by_tier
    );
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 1,
            last_30_days: 1,
        },
        consent.granted
    );
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 0,
            last_7_days: 1,
            last_30_days: 1,
        },
        consent.withdrawn
    );
    assert_eq!(
        AdminUserEngagement {
            with_active_watchlist: 1,
            with_active_search_filter: 2,
            with_both: 1,
            with_neither: 1,
            with_personal_access_token: 1,
        },
        overview.engagement
    );
    assert_eq!(
        AdminUserIntegrations {
            with_integration: 2,
            with_integration_used_last_7_days: 1,
            with_multiple_integrations: 1,
            without_integration: 1,
            by_integration: vec![
                AdminIntegrationUsers {
                    host: "claude.ai".to_owned(),
                    name: "Claude".to_owned(),
                    users: 2,
                    used_last_7_days: 0,
                    signed_up_through: 0,
                },
                AdminIntegrationUsers {
                    host: "chatgpt.com".to_owned(),
                    name: "ChatGPT".to_owned(),
                    users: 1,
                    used_last_7_days: 1,
                    signed_up_through: 1,
                },
            ],
            unlisted_integrations: 0,
        },
        overview.integrations
    );
    let preferences = overview.preferences;
    assert_eq!(
        vec![
            AdminLanguageCount {
                language: Language::En,
                users: 2,
            },
            AdminLanguageCount {
                language: Language::De,
                users: 1,
            },
        ],
        preferences.by_language
    );
    assert_eq!(0, preferences.without_language);
    assert_eq!(1, preferences.by_currency.len());
    assert_eq!(2, preferences.without_currency);
    assert_eq!(
        AdminMeasurementUnitCounts {
            metric: 1,
            imperial: 1,
        },
        preferences.by_measurement_unit
    );
    assert_eq!(1, preferences.without_measurement_unit);
    assert_eq!(
        vec![AdminCountryCount {
            country: CountryCode::DEU,
            users: 1,
        }],
        preferences.browsing_destination.by_country
    );
    assert_eq!(
        (1, 1),
        (
            preferences.browsing_destination.address,
            preferences.browsing_destination.none
        )
    );
    assert_eq!(1, preferences.showing_sensitive_content);
    assert_eq!(
        AdminWindowCounts {
            last_24_hours: 1,
            last_7_days: 1,
            last_30_days: 2,
        },
        overview.deletions.deleted
    );
    assert_eq!(1, overview.deletions.provider_deletion_pending);
}
