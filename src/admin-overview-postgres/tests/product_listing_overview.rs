use admin_overview_postgres::SqlxAdminProductListingOverviewReaderFactory;
use admin_overview_service::{
    ports::{AdminProductListingOverviewReader, AdminProductListingOverviewReaderFactory},
    use_cases::{
        get_admin_overview::{
            AdminOverviewActiveListingAvailabilityCounts,
            AdminOverviewProductListingLifecycleCounts, AdminOverviewProductListings,
        },
        get_admin_product_listing_overview::{
            AdminAvailabilityShares, AdminPriceKindShares, AdminProductListingContentStatistics,
            AdminProductListingCoverage, AdminProductListingMeasurement,
            AdminProductListingOverview, AdminValueDistribution,
        },
    },
};
use application::transaction::{Transaction, UnitOfWork};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

mod support;

use support::{
    ListingSeed, SourceSeed, execute, seed_listing_source, seed_party, seed_product_listing,
    seed_product_listings_in_bulk, wait_for_reported_inserts,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

async fn read_overview() -> AdminProductListingOverview {
    let unit_of_work = platform_postgres::SqlxUnitOfWork::new(get_postgres_client().await);
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin overview transaction: {error}"));
    let overview = SqlxAdminProductListingOverviewReaderFactory::new()
        .in_transaction(&mut tx)
        .read_product_listing_overview()
        .await
        .unwrap_or_else(|error| panic!("failed to read product listing overview: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit overview transaction: {error}"));
    overview
}

fn assert_distribution(expected: [f64; 4], actual: AdminValueDistribution, name: &str) {
    let [mean, p10, median, p90] = expected;
    let close = |expected: f64, actual: f64| (expected - actual).abs() < 1e-9;
    assert!(
        close(mean, actual.mean)
            && close(p10, actual.p10)
            && close(median, actual.median)
            && close(p90, actual.p90),
        "{name}: expected {expected:?}, got {actual:?}"
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_measure_every_active_listing_of_a_small_catalogue_in_characters() {
    let pool = get_postgres_client().await;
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
    for seed in [
        ListingSeed {
            availability: Some("AVAILABLE"),
            title: Some("Vase"),
            description: Some("Schöne Vase"),
            images: 2,
            price_kind: Some("MONETARY"),
            embedded: true,
            ..ListingSeed::ACTIVE
        },
        ListingSeed {
            title: Some("Kommode"),
            price_kind: Some("RANGE"),
            ..ListingSeed::ACTIVE
        },
        ListingSeed {
            availability: Some("SOLD_OUT"),
            title: Some("日本の壺"),
            description: Some("古い"),
            images: 1,
            price_kind: Some("ON_REQUEST"),
            embedded: true,
            ..ListingSeed::ACTIVE
        },
        ListingSeed {
            title: Some("A withdrawn listing is never measured"),
            images: 5,
            ..ListingSeed::WITHDRAWN
        },
    ] {
        seed_product_listing(&pool, dealer, seed).await;
    }
    seed_product_listing(
        &pool,
        auction_house,
        ListingSeed {
            images: 3,
            ..ListingSeed::ACTIVE
        },
    )
    .await;

    let overview = read_overview().await;

    assert_eq!(
        AdminOverviewProductListings {
            total: 5,
            by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                active: 4,
                withdrawn: 1,
            },
            active_availability: AdminOverviewActiveListingAvailabilityCounts {
                available: 1,
                sold_out: 1,
                ..Default::default()
            },
            active_without_availability: 2,
        },
        overview.counts
    );
    assert_eq!(AdminProductListingMeasurement::Exact, overview.measurement);
    let all = overview.all;
    assert_eq!(4, all.listings);
    assert_distribution([5.0, 4.0, 4.0, 6.4], all.title_length, "title length");
    assert_distribution(
        [6.5, 2.9, 6.5, 10.1],
        all.description_length,
        "description length",
    );
    assert_distribution([1.5, 0.3, 1.5, 2.7], all.image_count, "image count");
    assert_eq!(
        AdminProductListingCoverage {
            title: 0.75,
            description: 0.5,
            images: 0.75,
            availability: 0.5,
            by_availability: AdminAvailabilityShares {
                available: 0.25,
                sold_out: 0.25,
                ..Default::default()
            },
            embedding: 0.5,
            price: AdminPriceKindShares {
                monetary: 0.25,
                range: 0.25,
                on_request: 0.25,
                none: 0.25,
            },
        },
        all.coverage
    );
    assert_eq!(3, overview.by_type.dealer.listings);
    let auction_houses = overview.by_type.auction_house;
    assert_eq!(1, auction_houses.listings);
    assert_eq!(
        AdminValueDistribution::default(),
        auction_houses.title_length
    );
    assert_distribution([3.0, 3.0, 3.0, 3.0], auction_houses.image_count, "images");
    assert_eq!(
        AdminProductListingContentStatistics::default(),
        overview.by_type.marketplace
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_measure_a_stable_sample_of_a_large_catalogue() {
    let pool = get_postgres_client().await;
    execute(
        &pool,
        "ALTER TABLE product_listings SET (autovacuum_enabled = false)",
    )
    .await;
    let party_id = seed_party(&pool).await;
    let dealer = seed_listing_source(&pool, party_id, SourceSeed::DEALER).await;
    seed_product_listings_in_bulk(&pool, dealer, (1, 110_000), "ACTIVE", None).await;
    wait_for_reported_inserts(&pool, 110_000).await;
    execute(&pool, "ANALYZE product_listings").await;

    let first = read_overview().await;
    let repeated = read_overview().await;

    assert_eq!(AdminProductListingMeasurement::Sample, first.measurement);
    // Block sampling reads about 10,000 of the 110,000 listings, never a fixed number.
    assert!(
        (5_000..=15_000).contains(&first.all.listings),
        "{:?}",
        first.all
    );
    assert_eq!(first, repeated);
    assert_eq!(1.0, first.all.coverage.price.none);
}
