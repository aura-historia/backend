use admin_overview_postgres::{
    SqlxAdminListingSourceOverviewReaderFactory, SqlxAdminListingSourceStatisticsRefresherFactory,
};
use admin_overview_service::{
    AdminCountDistribution, ByListingSourceType,
    ports::{
        AdminListingSourceOverviewReader, AdminListingSourceOverviewReaderFactory,
        AdminListingSourceStatisticsRefresher, AdminListingSourceStatisticsRefresherFactory,
    },
    use_cases::{
        get_admin_listing_source_overview::{
            AdminListingSourceActivity, AdminListingSourceGroupStatistics,
            AdminListingSourceOverview, AdminListingSourcePresence,
        },
        get_admin_overview::AdminOverviewListingSourceMethodAssignmentCounts,
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        refresh_admin_listing_source_statistics::AdminListingSourceStatisticsRefresh,
    },
};
use application::transaction::{Transaction, UnitOfWork};
use std::time::Duration;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use uuid::Uuid;

mod support;

async fn execute_with(pool: &sqlx::PgPool, statement: &'static str, id: Uuid, value: &str) {
    if let Err(error) = sqlx::query(statement)
        .bind(id)
        .bind(value)
        .execute(pool)
        .await
    {
        panic!("failed to execute `{statement}`: {error}");
    }
}

use support::{
    ListingSeed, SourceSeed, locate_listing_source, seed_listing_source, seed_party,
    seed_product_listing,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

/// More than the 30 days after which a source with active listings counts as quiet.
const FORTY_DAYS_IN_HOURS: i32 = 40 * 24;

async fn read_overview() -> AdminListingSourceOverview {
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin overview transaction: {error}"));
    let overview = SqlxAdminListingSourceOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_listing_source_overview()
        .await
        .unwrap_or_else(|error| panic!("failed to read listing source overview: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit overview transaction: {error}"));
    overview
}

/// Takes the pool explicitly: a spawned task does not inherit the test's isolated database.
async fn refresh(
    pool: &sqlx::PgPool,
    max_age: Duration,
) -> Option<AdminListingSourceStatisticsRefresh> {
    refresh_with(
        pool,
        SqlxAdminListingSourceStatisticsRefresherFactory::new(),
        max_age,
    )
    .await
}

async fn refresh_with(
    pool: &sqlx::PgPool,
    refresher: SqlxAdminListingSourceStatisticsRefresherFactory,
    max_age: Duration,
) -> Option<AdminListingSourceStatisticsRefresh> {
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin refresh transaction: {error}"));
    let refresh = refresher
        .in_transaction(&mut tx)
        .refresh_if_older_than(max_age)
        .await
        .unwrap_or_else(|error| panic!("failed to refresh statistics: {error:?}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit refresh transaction: {error}"));
    refresh
}

async fn seed_listings(pool: &sqlx::PgPool, listing_source_id: Uuid, seeds: &[ListingSeed<'_>]) {
    for seed in seeds {
        seed_product_listing(pool, listing_source_id, *seed).await;
    }
}

fn assert_distribution(expected: (f64, f64, f64, u64), actual: AdminCountDistribution, name: &str) {
    let (mean, median, p90, max) = expected;
    let close = |expected: f64, actual: f64| (expected - actual).abs() < 1e-9;
    assert!(
        close(mean, actual.mean)
            && close(median, actual.median)
            && close(p90, actual.p90)
            && max == actual.max,
        "{name}: expected {expected:?}, got {actual:?}"
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_current_sources_live_before_the_first_calculation() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let shopify_dealer = seed_listing_source(
        &pool,
        party_id,
        SourceSeed {
            listing_source_type: "DEALER",
            platform_technology: Some("SHOPIFY"),
        },
    )
    .await;
    let german_auction_house = seed_listing_source(
        &pool,
        party_id,
        SourceSeed {
            listing_source_type: "AUCTION_HOUSE",
            platform_technology: Some("SHOPIFY"),
        },
    )
    .await;
    seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    locate_listing_source(&pool, shopify_dealer, party_id, "FR").await;
    locate_listing_source(&pool, german_auction_house, party_id, "DE").await;
    seed_product_listing(&pool, shopify_dealer, ListingSeed::ACTIVE).await;
    for method in ["SHOPIFY", "PARTNER_API"] {
        execute_with(
            &pool,
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
            shopify_dealer,
            method,
        )
        .await;
    }

    let overview = read_overview().await;

    let sources = overview.sources;
    assert_eq!(3, sources.total);
    assert_eq!(
        ByListingSourceType {
            dealer: 2,
            auction_house: 1,
            marketplace: 0,
            auction_platform: 0,
        },
        sources.by_type
    );
    let countries: Vec<(&str, u64)> = sources
        .by_country
        .iter()
        .map(|entry| (entry.country.alpha2(), entry.sources))
        .collect();
    assert_eq!(vec![("DE", 1), ("FR", 1)], countries);
    assert_eq!(1, sources.without_country);
    let platforms: Vec<(&str, u64)> = sources
        .by_platform_technology
        .iter()
        .map(|entry| (entry.platform_technology.as_ref(), entry.sources))
        .collect();
    assert_eq!(vec![("SHOPIFY", 2)], platforms);
    assert_eq!(1, sources.without_platform_technology);
    assert_eq!(2, sources.without_ingestion_method);
    assert_eq!(
        AdminOverviewListingSourceMethodAssignmentCounts {
            web_crawl: 0,
            shopify: 1,
            woocommerce: 0,
            partner_api: 1,
        },
        sources.method_assignments
    );
    assert_eq!(None, overview.listing_statistics);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_store_per_source_statistics_and_group_them_by_current_type() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let busy_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let withdrawn_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let empty_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let quiet_auction_house = seed_listing_source(
        &pool,
        party_id,
        SourceSeed {
            listing_source_type: "AUCTION_HOUSE",
            platform_technology: None,
        },
    )
    .await;
    let old = ListingSeed {
        created_hours_ago: FORTY_DAYS_IN_HOURS,
        ..ListingSeed::ACTIVE
    };
    seed_listings(
        &pool,
        busy_dealer,
        &[
            ListingSeed {
                availability: Some("SOLD_OUT"),
                ..ListingSeed::ACTIVE
            },
            ListingSeed {
                availability: Some("RESERVED"),
                ..ListingSeed::ACTIVE
            },
            ListingSeed {
                availability: Some("AVAILABLE"),
                ..ListingSeed::ACTIVE
            },
            ListingSeed::WITHDRAWN,
        ],
    )
    .await;
    seed_listings(
        &pool,
        withdrawn_dealer,
        &[ListingSeed {
            lifecycle: "WITHDRAWN",
            ..old
        }],
    )
    .await;
    seed_listings(&pool, quiet_auction_house, &[old, old]).await;

    let refreshed = refresh(&pool, Duration::ZERO)
        .await
        .unwrap_or_else(|| panic!("expected a due refresh"));
    let overview = read_overview().await;

    assert_eq!(
        (3, AdminProductListingMeasurement::Exact, 7),
        (
            refreshed.sources,
            refreshed.measurement,
            refreshed.measured_listings
        )
    );
    assert_eq!(None, refresh(&pool, Duration::from_secs(3600)).await);
    let Some(statistics) = overview.listing_statistics else {
        panic!("expected stored statistics");
    };
    assert_eq!(refreshed.as_of, statistics.as_of);
    assert_eq!(
        AdminProductListingMeasurement::Exact,
        statistics.listings_per_source_measurement
    );
    let all = statistics.all;
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 2,
            only_withdrawn_listings: 1,
            without_listings: 1,
        },
        all.presence
    );
    // Per source, in the order busy dealer, withdrawn dealer, quiet auction house.
    let per_source = all.listings_per_source;
    assert_distribution((7.0 / 3.0, 2.0, 3.6, 4), per_source.total, "total");
    assert_distribution((5.0 / 3.0, 2.0, 2.8, 3), per_source.active, "active");
    assert_distribution((2.0 / 3.0, 1.0, 1.0, 1), per_source.withdrawn, "withdrawn");
    assert_distribution(
        (1.0 / 3.0, 0.0, 0.8, 1),
        per_source.active_sold_or_unavailable,
        "active sold or unavailable",
    );
    assert_distribution(
        (4.0 / 3.0, 2.0, 2.0, 2),
        per_source.active_other,
        "active other",
    );
    assert_eq!(
        AdminListingSourceActivity {
            listings_created_last_7_days: 4,
            sources_with_new_listings_last_7_days: 1,
            quiet_sources: 1,
        },
        all.activity
    );
    let dealers = statistics.by_type.dealer;
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 1,
            only_withdrawn_listings: 1,
            without_listings: 1,
        },
        dealers.presence
    );
    assert_eq!(0, dealers.activity.quiet_sources);
    let auction_houses = statistics.by_type.auction_house;
    assert_eq!(1, auction_houses.presence.with_active_listings);
    assert_eq!(1, auction_houses.activity.quiet_sources);
    assert_distribution(
        (2.0, 2.0, 2.0, 2),
        auction_houses.listings_per_source.total,
        "auction house total",
    );

    // A recalculation replaces the stored rows: the empty dealer gains a listing and the
    // withdrawn dealer loses its only one.
    seed_product_listing(&pool, empty_dealer, ListingSeed::ACTIVE).await;
    sqlx::query("DELETE FROM product_listings WHERE listing_source_id = $1")
        .bind(withdrawn_dealer)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to delete listings: {error}"));
    let recalculated = refresh(&pool, Duration::ZERO)
        .await
        .unwrap_or_else(|| panic!("expected a due refresh"));
    let presence = read_overview()
        .await
        .listing_statistics
        .unwrap_or_else(|| panic!("expected stored statistics"))
        .by_type
        .dealer
        .presence;

    assert_eq!(
        (3, 7),
        (recalculated.sources, recalculated.measured_listings)
    );
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 2,
            only_withdrawn_listings: 0,
            without_listings: 1,
        },
        presence
    );

    // Groups follow a source's current type without a recalculation.
    sqlx::query("UPDATE listing_sources SET listing_source_type = 'MARKETPLACE' WHERE listing_source_id = $1")
        .bind(quiet_auction_house)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to change the source type: {error}"));
    let by_type = read_overview()
        .await
        .listing_statistics
        .unwrap_or_else(|| panic!("expected stored statistics"))
        .by_type;

    assert_eq!(1, by_type.marketplace.presence.with_active_listings);
    assert_eq!(1, by_type.marketplace.activity.quiet_sources);
    assert_eq!(
        AdminListingSourceGroupStatistics::default(),
        by_type.auction_house
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_scale_up_the_listings_a_sample_counts_per_source() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    for _ in 0..2 {
        let dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
        for _ in 0..150 {
            seed_product_listing(&pool, dealer, ListingSeed::ACTIVE).await;
        }
    }
    sqlx::query("ANALYZE product_listings")
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to analyze listings: {error}"));
    let estimated_listings: f64 = sqlx::query_scalar(
        "SELECT reltuples::float8 FROM pg_class WHERE oid = 'product_listings'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to read the estimate: {error}"));
    let target_listings = estimated_listings * 0.6;
    let percent = (target_listings / estimated_listings * 100.0) as f32;
    let scale = 100.0 / f64::from(percent);

    let refreshed = refresh_with(
        &pool,
        SqlxAdminListingSourceStatisticsRefresherFactory::with_sample_size(0.0, target_listings),
        Duration::ZERO,
    )
    .await
    .unwrap_or_else(|| panic!("expected a due refresh"));
    let estimates: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT estimated_listings, estimated_active_listings FROM admin_listing_source_listing_statistics",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to read the estimates: {error}"));
    let statistics = read_overview()
        .await
        .listing_statistics
        .unwrap_or_else(|| panic!("expected stored statistics"));

    assert_eq!(
        AdminProductListingMeasurement::Sample,
        refreshed.measurement
    );
    assert!(
        (1..=300).contains(&refreshed.measured_listings),
        "the sample read {} listings",
        refreshed.measured_listings
    );
    let mut sampled_listings = 0;
    for (listings, active) in estimates {
        let sampled = (listings as f64 / scale).round();
        assert_eq!(
            listings,
            (sampled * scale).round() as i64,
            "an estimate is not a sample count scaled by {scale}"
        );
        assert_eq!(listings, active);
        sampled_listings += sampled as u64;
    }
    assert_eq!(refreshed.measured_listings, sampled_listings);
    assert_eq!(
        AdminProductListingMeasurement::Sample,
        statistics.listings_per_source_measurement
    );
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 2,
            only_withdrawn_listings: 0,
            without_listings: 0,
        },
        statistics.all.presence
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_exact_presence_and_activity_for_sources_the_sample_misses() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let busy_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let withdrawn_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    for _ in 0..200 {
        seed_product_listing(&pool, busy_dealer, ListingSeed::ACTIVE).await;
    }
    seed_product_listing(&pool, withdrawn_dealer, ListingSeed::WITHDRAWN).await;
    sqlx::query("ANALYZE product_listings")
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to analyze listings: {error}"));

    // A sample of about a hundredth of a listing reads none of the table's few blocks.
    let refreshed = refresh_with(
        &pool,
        SqlxAdminListingSourceStatisticsRefresherFactory::with_sample_size(0.0, 0.01),
        Duration::ZERO,
    )
    .await
    .unwrap_or_else(|| panic!("expected a due refresh"));
    let statistics = read_overview()
        .await
        .listing_statistics
        .unwrap_or_else(|| panic!("expected stored statistics"));

    assert_eq!(
        (2, AdminProductListingMeasurement::Sample, 0),
        (
            refreshed.sources,
            refreshed.measurement,
            refreshed.measured_listings
        )
    );
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 1,
            only_withdrawn_listings: 1,
            without_listings: 0,
        },
        statistics.all.presence
    );
    assert_eq!(
        AdminListingSourceActivity {
            listings_created_last_7_days: 201,
            sources_with_new_listings_last_7_days: 2,
            quiet_sources: 0,
        },
        statistics.all.activity
    );
    assert_distribution(
        (0.0, 0.0, 0.0, 0),
        statistics.all.listings_per_source.total,
        "total",
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_read_presence_from_exact_flags_when_a_sample_estimated_the_counts() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let large_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let unsampled_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    let withdrawn_dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    sqlx::query(
        "INSERT INTO admin_listing_source_listing_statistics_calculation (as_of, listings_per_source_measurement) VALUES (now(), 'SAMPLE')",
    )
    .execute(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to store the calculation: {error}"));
    for (listing_source_id, has_active_listings, listings, active) in [
        (large_dealer, true, 450_i64, 250_i64),
        (unsampled_dealer, true, 0, 0),
        (withdrawn_dealer, false, 20, 0),
    ] {
        sqlx::query(
            "INSERT INTO admin_listing_source_listing_statistics (listing_source_id, has_active_listings, last_listing_created, listings_created_last_7_days, estimated_listings, estimated_active_listings, estimated_active_sold_or_unavailable_listings) VALUES ($1, $2, now(), 0, $3, $4, 0)",
        )
        .bind(listing_source_id)
        .bind(has_active_listings)
        .bind(listings)
        .bind(active)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to store source statistics: {error}"));
    }

    let statistics = read_overview()
        .await
        .listing_statistics
        .unwrap_or_else(|| panic!("expected stored statistics"));

    assert_eq!(
        AdminProductListingMeasurement::Sample,
        statistics.listings_per_source_measurement
    );
    assert_eq!(
        AdminListingSourcePresence {
            with_active_listings: 2,
            only_withdrawn_listings: 1,
            without_listings: 0,
        },
        statistics.all.presence
    );
    let per_source = statistics.all.listings_per_source;
    assert_distribution((470.0 / 3.0, 20.0, 364.0, 450), per_source.total, "total");
    assert_distribution((250.0 / 3.0, 0.0, 200.0, 250), per_source.active, "active");
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_store_nothing_after_waiting_for_a_concurrent_refresh() {
    let pool = get_postgres_client().await;
    let party_id = seed_party(&pool).await;
    let dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    seed_product_listing(&pool, dealer, ListingSeed::ACTIVE).await;
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
    let mut first = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin refresh transaction: {error}"));
    let first_refresh = SqlxAdminListingSourceStatisticsRefresherFactory::new()
        .in_transaction(&mut first)
        .refresh_if_older_than(Duration::ZERO)
        .await
        .unwrap_or_else(|error| panic!("failed to refresh statistics: {error:?}"));

    let waiting_pool = pool.clone();
    let second =
        tokio::spawn(async move { refresh(&waiting_pool, Duration::from_secs(3600)).await });
    wait_for_a_refresh_waiting_on_the_lock(&pool).await;
    first
        .commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit refresh transaction: {error}"));
    let second_refresh = second
        .await
        .unwrap_or_else(|error| panic!("the waiting refresh panicked: {error}"));

    assert!(first_refresh.is_some());
    assert_eq!(None, second_refresh);
}

async fn wait_for_a_refresh_waiting_on_the_lock(pool: &sqlx::PgPool) {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks WHERE NOT granted AND relation = 'admin_listing_source_listing_statistics_calculation'::regclass",
        )
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read locks: {error}"));
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the second refresh never waited for the first one's lock");
}
