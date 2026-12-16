use admin_overview_postgres::SqlxAdminOverviewReaderFactory;
use admin_overview_service::{
    ports::{AdminOverviewReader, AdminOverviewReaderFactory},
    use_cases::get_admin_overview::{AdminOverview, AdminOverviewContentNoticeStateCounts},
};
use application::transaction::{Transaction, UnitOfWork};
use serde_json::json;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use uuid::Uuid;

mod support;

use support::{
    ListingSeed, SearchFilterSeed, SourceSeed, UserSeed, WatchlistSeed, execute,
    seed_listing_source, seed_party, seed_product_listing, seed_product_listings_in_bulk,
    seed_search_filter, seed_user, seed_watchlist_entry, wait_for_reported_inserts,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

async fn read_overview() -> AdminOverview {
    let pool = get_postgres_client().await;
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool);
    let mut tx = match unit_of_work.begin().await {
        Ok(transaction) => transaction,
        Err(error) => panic!("failed to begin overview transaction: {error}"),
    };
    let result = SqlxAdminOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_overview()
        .await;
    match result {
        Ok(overview) => match tx.commit().await {
            Ok(()) => overview,
            Err(error) => panic!("failed to commit overview transaction: {error}"),
        },
        Err(error) => panic!("failed to read overview: {error}"),
    }
}

async fn add_ingestion_method(pool: &sqlx::PgPool, listing_source_id: Uuid, method: &str) {
    let result = sqlx::query(
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
        )
        .bind(listing_source_id)
        .bind(method)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed ingestion method: {error}");
    }
}

async fn seed_partnership(pool: &sqlx::PgPool, party_id: Uuid) -> Uuid {
    let partnership_id = Uuid::now_v7();
    let result = sqlx::query("INSERT INTO partnerships (partnership_id, party_id) VALUES ($1, $2)")
        .bind(partnership_id)
        .bind(party_id)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed partnership: {error}");
    }
    partnership_id
}

async fn seed_application(
    pool: &sqlx::PgPool,
    applicant_user_id: Uuid,
    state: &str,
    listing_source_id: Uuid,
    approved_partnership_id: Option<Uuid>,
) {
    let result = sqlx::query(
            "INSERT INTO partnership_applications (partnership_application_id, applicant_user_id, business_state, proposal, approved_partnership_id, approved_listing_source_id) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(applicant_user_id)
        .bind(state)
        .bind(json!({ "type": "EXISTING_LISTING_SOURCE", "listing_source_id": listing_source_id.to_string() }))
        .bind(approved_partnership_id)
        .bind(approved_partnership_id.map(|_| listing_source_id))
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed partnership application: {error}");
    }
}

async fn seed_content_notice(pool: &sqlx::PgPool, listing_source_id: Uuid) -> Uuid {
    let content_notice_id = Uuid::now_v7();
    let result = sqlx::query(
            "INSERT INTO content_notices (content_notice_id, target_type, listing_source_id, listing_source_name, listing_source_partner, submitter_role, reason_category, submitter_name, submitter_email, submitter_language, good_faith_statement_version, submission_fingerprint, business_state) VALUES ($1, 'LISTING_SOURCE', $2, 'Admin overview source', false, 'PROVIDER', 'PROVIDER_OPT_OUT', 'Notifier', $3, 'en', 'GOOD_FAITH_V1', $4, 'SUBMITTED')",
        )
        .bind(content_notice_id)
        .bind(listing_source_id)
        .bind(format!("{content_notice_id}@admin-overview.test"))
        .bind(content_notice_id.as_bytes().repeat(2))
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed content notice: {error}");
    }
    content_notice_id
}

/// Records a decision on a seeded notice as the decision use case stores it.
async fn decide_content_notice(pool: &sqlx::PgPool, content_notice_id: Uuid, state: &str) {
    let result = sqlx::query(
        "UPDATE content_notices SET business_state = $2, decided_at = now(), decided_by = $3,
             decision_effect = CASE WHEN $2 = 'APPROVED' THEN 'REMOVED' END,
             rejection_reason = CASE WHEN $2 = 'REJECTED' THEN 'No infringement.' END
         WHERE content_notice_id = $1",
    )
    .bind(content_notice_id)
    .bind(state)
    .bind(Uuid::now_v7())
    .execute(pool)
    .await;
    if let Err(error) = result {
        panic!("failed to decide content notice: {error}");
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_return_empty_overview() {
    assert_eq!(AdminOverview::default(), read_overview().await);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_aggregate_representative_authoritative_data() {
    let pool = get_postgres_client().await;
    let free_user = seed_user(
        &pool,
        UserSeed {
            marketing_email_consent: true,
            created_hours_ago: 2,
            ..UserSeed::FREE
        },
    )
    .await;
    let pro_admin = seed_user(
        &pool,
        UserSeed {
            tier: "PRO",
            role: "ADMIN",
            ..UserSeed::FREE
        },
    )
    .await;
    let _ultimate_user = seed_user(
        &pool,
        UserSeed {
            tier: "ULTIMATE",
            ..UserSeed::FREE
        },
    )
    .await;
    let first_party = seed_party(&pool).await;
    let second_party = seed_party(&pool).await;
    let first_source = seed_listing_source(&pool, first_party, SourceSeed::DEALER).await;
    let second_source = seed_listing_source(&pool, second_party, SourceSeed::DEALER).await;
    add_ingestion_method(&pool, first_source, "WEB_CRAWL").await;
    add_ingestion_method(&pool, first_source, "SHOPIFY").await;
    let partnership_id = seed_partnership(&pool, first_party).await;
    seed_application(&pool, free_user, "SUBMITTED", first_source, None).await;
    seed_application(
        &pool,
        pro_admin,
        "APPROVED",
        first_source,
        Some(partnership_id),
    )
    .await;
    let available = seed_product_listing(
        &pool,
        first_source,
        ListingSeed {
            availability: Some("AVAILABLE"),
            ..ListingSeed::ACTIVE
        },
    )
    .await;
    seed_product_listing(&pool, first_source, ListingSeed::ACTIVE).await;
    let withdrawn = seed_product_listing(&pool, second_source, ListingSeed::WITHDRAWN).await;
    seed_search_filter(&pool, free_user, SearchFilterSeed::active()).await;
    seed_search_filter(
        &pool,
        free_user,
        SearchFilterSeed {
            state: "INACTIVE_BY_USER",
            ..SearchFilterSeed::active()
        },
    )
    .await;
    seed_watchlist_entry(&pool, free_user, available, WatchlistSeed::ACTIVE).await;
    seed_watchlist_entry(&pool, pro_admin, available, WatchlistSeed::ACTIVE).await;
    seed_watchlist_entry(
        &pool,
        pro_admin,
        withdrawn,
        WatchlistSeed {
            state: "INACTIVE_BY_RESTRICTED_PLAN",
            ..WatchlistSeed::ACTIVE
        },
    )
    .await;

    let overview = read_overview().await;

    assert_eq!(3, overview.users.total);
    assert_eq!(1, overview.users.by_tier.free);
    assert_eq!(1, overview.users.by_tier.pro);
    assert_eq!(1, overview.users.by_tier.ultimate);
    assert_eq!(2, overview.users.by_role.user);
    assert_eq!(1, overview.users.by_role.admin);
    assert_eq!(1, overview.users.with_marketing_consent);
    assert_eq!(1, overview.users.signups_last_7_days);
    assert_eq!(1, overview.search_filters.active);
    assert_eq!(2, overview.watchlist.active_entries);
    assert_eq!(2, overview.partnership_applications.total);
    assert_eq!(1, overview.partnership_applications.by_state.submitted);
    assert_eq!(1, overview.partnership_applications.by_state.approved);
    assert_eq!(2, overview.parties_total);
    assert_eq!(2, overview.listing_sources.total);
    assert_eq!(1, overview.listing_sources.without_ingestion_method);
    assert_eq!(1, overview.listing_sources.method_assignments.web_crawl);
    assert_eq!(1, overview.listing_sources.method_assignments.shopify);
    assert_eq!(0, overview.listing_sources.method_assignments.woocommerce);
    assert_eq!(0, overview.listing_sources.method_assignments.partner_api);
    assert_eq!(1, overview.partnerships_total);
    assert_eq!(3, overview.product_listings.total);
    assert_eq!(2, overview.product_listings.by_lifecycle.active);
    assert_eq!(1, overview.product_listings.by_lifecycle.withdrawn);
    assert_eq!(1, overview.product_listings.active_availability.available);
    assert_eq!(1, overview.product_listings.active_without_availability);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_open_content_notices_apart_from_decided_ones() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let listing_source_id = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    seed_content_notice(&pool, listing_source_id).await;
    let approved = seed_content_notice(&pool, listing_source_id).await;
    let rejected = seed_content_notice(&pool, Uuid::now_v7()).await;
    seed_content_notice(&pool, Uuid::now_v7()).await;
    decide_content_notice(&pool, approved, "APPROVED").await;
    decide_content_notice(&pool, rejected, "REJECTED").await;

    let overview = read_overview().await;

    assert_eq!(4, overview.content_notices.total);
    assert_eq!(
        AdminOverviewContentNoticeStateCounts {
            submitted: 2,
            approved: 1,
            rejected: 1,
        },
        overview.content_notices.by_state
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_estimate_product_listing_counts_from_planner_statistics_for_large_tables() {
    let pool = get_postgres_client().await;
    execute(
        &pool,
        "ALTER TABLE product_listings SET (autovacuum_enabled = false)",
    )
    .await;
    let party_id = seed_party(&pool).await;
    let source = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    seed_product_listings_in_bulk(&pool, source, (1, 66_000), "ACTIVE", Some("AVAILABLE")).await;
    seed_product_listings_in_bulk(&pool, source, (66_001, 88_000), "ACTIVE", Some("SOLD_OUT"))
        .await;
    seed_product_listings_in_bulk(&pool, source, (88_001, 99_000), "ACTIVE", None).await;
    seed_product_listings_in_bulk(&pool, source, (99_001, 110_000), "WITHDRAWN", None).await;
    wait_for_reported_inserts(&pool, 110_000).await;
    execute(&pool, "ANALYZE product_listings").await;
    // Sold after the analyze: an exact count would show 55,000 available and 33,000 sold out.
    execute(
        &pool,
        "UPDATE product_listings SET availability = 'SOLD_OUT' WHERE product_listing_id IN (SELECT product_listing_id FROM product_listings WHERE availability = 'AVAILABLE' LIMIT 11000)",
    )
    .await;

    let estimated = read_overview().await.product_listings;
    // A crash, failover or statistics reset zeroes the live counters until the next analyze.
    execute(
        &pool,
        "SELECT pg_stat_reset_single_table_counters('product_listings'::regclass)",
    )
    .await;
    let estimated_after_reset = read_overview().await.product_listings;

    for listings in [estimated, estimated_after_reset] {
        let within = |expected: u64, actual: u64| actual.abs_diff(expected) <= 2_000;
        assert!(within(110_000, listings.total), "{listings:?}");
        assert!(within(99_000, listings.by_lifecycle.active), "{listings:?}");
        assert!(
            within(66_000, listings.active_availability.available),
            "{listings:?}"
        );
        assert!(
            within(22_000, listings.active_availability.sold_out),
            "{listings:?}"
        );
        assert!(
            within(11_000, listings.active_without_availability),
            "{listings:?}"
        );
    }
}
