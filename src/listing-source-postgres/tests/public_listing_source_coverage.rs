use application::{
    operation_context::{CorrelationId, OperationContext, Principal, RequestId},
    transaction::{Transaction, UnitOfWork},
};
use geo::{CountryCode, SubdivisionCode};
use listing_source_core::ListingSourceType;
use listing_source_postgres::{
    SqlxPublicListingSourceCoverageReaderFactory, SqlxPublicListingSourceSearchReaderFactory,
};
use listing_source_service::{
    ports::{PublicListingSourceCoverageReader, PublicListingSourceCoverageReaderFactory},
    use_cases::queries::{
        get_public_listing_source_coverage::{
            GetPublicListingSourceCoverageHandler, GetPublicListingSourceCoverageUseCase,
            ListingSourceCountsByType, PublicListingSourceCoverage,
        },
        search_public_listing_sources::{
            PublicListingSourceIngestion, PublicListingSourceSearchFilter,
            PublicListingSourceSearchQuery, SearchPublicListingSourcesHandler,
            SearchPublicListingSourcesRequest, SearchPublicListingSourcesUseCase,
        },
    },
};
use platform_postgres::SqlxUnitOfWork;
use strum::IntoEnumIterator;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_monitored_sources_where_the_ingested_search_filters_find_them() {
    let pool = get_postgres_client().await;
    let operator = uuid::Uuid::now_v7();
    insert_party(&pool, operator, "coverage-operator").await;
    let bavaria = insert_location(&pool, operator, Some("DE"), Some("DE-BY"), "ACTIVE").await;
    let geocoded_bavaria = insert_location(&pool, operator, Some("DE"), None, "ACTIVE").await;
    bind_accepted_resolution(&pool, geocoded_bavaria, "DE", "DE-BY").await;
    let berlin = insert_location(&pool, operator, Some("DE"), Some("DE-BE"), "ACTIVE").await;
    let germany = insert_location(&pool, operator, Some("DE"), None, "ACTIVE").await;
    let austria = insert_location(&pool, operator, Some("AT"), None, "ACTIVE").await;
    let subdivision_only = insert_location(&pool, operator, None, Some("DE-BY"), "ACTIVE").await;
    let retired = insert_location(&pool, operator, Some("DE"), Some("DE-BY"), "RETIRED").await;
    let unknown = insert_location(&pool, operator, None, None, "ACTIVE").await;
    for (slug, source_type, location, evidence, ingested) in [
        ("bavarian-dealer", "DEALER", Some(bavaria), true, true),
        (
            "second-bavarian-dealer",
            "DEALER",
            Some(bavaria),
            true,
            true,
        ),
        (
            "geocoded-auction-house",
            "AUCTION_HOUSE",
            Some(geocoded_bavaria),
            true,
            true,
        ),
        ("berlin-dealer", "DEALER", Some(berlin), true, true),
        (
            "german-marketplace",
            "MARKETPLACE",
            Some(germany),
            true,
            true,
        ),
        (
            "austrian-platform",
            "AUCTION_PLATFORM",
            Some(austria),
            true,
            true,
        ),
        (
            "subdivision-only-dealer",
            "DEALER",
            Some(subdivision_only),
            true,
            true,
        ),
        ("retired-dealer", "DEALER", Some(retired), true, true),
        ("unevidenced-dealer", "DEALER", Some(bavaria), false, true),
        ("unknown-dealer", "DEALER", Some(unknown), true, true),
        ("unlocated-dealer", "DEALER", None, false, true),
        (
            "unmonitored-bavarian-dealer",
            "DEALER",
            Some(bavaria),
            true,
            false,
        ),
        (
            "unmonitored-austrian-dealer",
            "DEALER",
            Some(austria),
            true,
            false,
        ),
    ] {
        let id = uuid::Uuid::now_v7();
        insert_source(&pool, id, slug, source_type, operator).await;
        if let Some(location) = location {
            select_location(&pool, id, operator, location, evidence).await;
        }
        if ingested {
            insert_ingestion_method(&pool, id, "WEB_CRAWL").await;
        }
    }

    let coverage = coverage(&pool).await;

    assert_eq!(counts(8, 1, 1, 1), coverage.total());
    assert_eq!(counts(5, 0, 0, 0), coverage.without_country());
    let countries = coverage
        .by_country()
        .iter()
        .map(|country| {
            (
                country.country().alpha2(),
                country.sources(),
                country.without_subdivision(),
                country
                    .by_subdivision()
                    .iter()
                    .map(|entry| (entry.subdivision().as_str(), entry.sources()))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        vec![
            ("AT", counts(0, 0, 0, 1), counts(0, 0, 0, 1), vec![]),
            (
                "DE",
                counts(3, 1, 1, 0),
                counts(0, 0, 1, 0),
                vec![("DE-BE", counts(1, 0, 0, 0)), ("DE-BY", counts(2, 1, 0, 0))],
            ),
        ],
        countries
    );

    for source_type in ListingSourceType::iter() {
        assert_eq!(
            count_of(coverage.total(), source_type),
            monitored_total(&pool, source_type, None, None).await,
            "{source_type:?}"
        );
        for country in coverage.by_country() {
            assert_eq!(
                count_of(country.sources(), source_type),
                monitored_total(&pool, source_type, Some(country.country()), None).await,
                "{source_type:?} {:?}",
                country.country()
            );
            for subdivision in country.by_subdivision() {
                assert_eq!(
                    count_of(subdivision.sources(), source_type),
                    monitored_total(
                        &pool,
                        source_type,
                        Some(country.country()),
                        Some(subdivision.subdivision()),
                    )
                    .await,
                    "{source_type:?} {:?}",
                    subdivision.subdivision()
                );
            }
        }
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_list_estimated_countries_next_to_their_counts() {
    let pool = get_postgres_client().await;
    let operator = uuid::Uuid::now_v7();
    insert_party(&pool, operator, "estimate-operator").await;
    let austria = insert_location(&pool, operator, Some("AT"), None, "ACTIVE").await;
    let source = uuid::Uuid::now_v7();
    insert_source(&pool, source, "austrian-dealer", "DEALER", operator).await;
    select_location(&pool, source, operator, austria, true).await;
    insert_ingestion_method(&pool, source, "WEB_CRAWL").await;
    for (country, dealers, auction_houses) in [("AT", Some(300), None), ("CH", Some(200), Some(0))]
    {
        sqlx::query("INSERT INTO listing_source_coverage_estimates (country_code, dealers, auction_houses, note, estimated_at) VALUES ($1, $2, $3, 'Directory count', '2026-12-01T10:00:00Z')")
            .bind(country)
            .bind(dealers)
            .bind(auction_houses)
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert test estimate: {error}"));
    }

    let coverage = coverage(&pool).await;

    let estimated_at = time::macros::datetime!(2026-12-01 10:00 UTC);
    let countries = coverage
        .by_country()
        .iter()
        .map(|country| {
            let estimate = country
                .estimate()
                .unwrap_or_else(|| panic!("{:?} is estimated", country.country()));
            (
                country.country().alpha2(),
                country.sources(),
                ListingSourceType::iter()
                    .map(|source_type| {
                        estimate
                            .estimated_eligible
                            .get(source_type)
                            .map(|value| value.get())
                    })
                    .collect::<Vec<_>>(),
                estimate.estimated_at,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        vec![
            (
                "AT",
                counts(1, 0, 0, 0),
                vec![Some(300), None, None, None],
                estimated_at
            ),
            (
                "CH",
                counts(0, 0, 0, 0),
                vec![Some(200), Some(0), None, None],
                estimated_at
            ),
        ],
        countries
    );
    assert_eq!(counts(1, 0, 0, 0), coverage.total());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_not_count_a_monitored_source_when_it_is_withdrawn() {
    let pool = get_postgres_client().await;
    let operator = uuid::Uuid::now_v7();
    insert_party(&pool, operator, "withdrawn-coverage-operator").await;
    let bavaria = insert_location(&pool, operator, Some("DE"), Some("DE-BY"), "ACTIVE").await;
    let mut sources = Vec::new();
    for slug in ["listed-dealer", "withdrawn-dealer"] {
        let id = uuid::Uuid::now_v7();
        insert_source(&pool, id, slug, "DEALER", operator).await;
        select_location(&pool, id, operator, bavaria, true).await;
        insert_ingestion_method(&pool, id, "WEB_CRAWL").await;
        sources.push(id);
    }
    withdraw_source(&pool, sources[1]).await;

    let coverage = coverage(&pool).await;

    assert_eq!(counts(1, 0, 0, 0), coverage.total());
    let bavarian = coverage
        .by_country()
        .iter()
        .flat_map(|country| {
            country
                .by_subdivision()
                .iter()
                .map(|entry| (country.country(), entry.subdivision(), entry.sources()))
        })
        .collect::<Vec<_>>();
    assert_eq!(1, bavarian.len());
    let (country, subdivision, sources) = bavarian[0];
    assert_eq!(counts(1, 0, 0, 0), sources);
    assert_eq!(
        1,
        monitored_total(
            &pool,
            ListingSourceType::Dealer,
            Some(country),
            Some(subdivision),
        )
        .await
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_from_one_read_only_snapshot_at_its_time() {
    let pool = get_postgres_client().await;
    let before: time::OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("read database clock: {error}"));
    let mut tx = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin test transaction: {error}"));

    let coverage = SqlxPublicListingSourceCoverageReaderFactory::new()
        .in_transaction(&mut tx)
        .read_coverage()
        .await
        .unwrap_or_else(|error| panic!("read coverage: {error}"));
    let (isolation, read_only) = sqlx::query_as::<_, (String, String)>(
        "SELECT current_setting('transaction_isolation'), current_setting('transaction_read_only')",
    )
    .fetch_one(tx.connection())
    .await
    .unwrap_or_else(|error| panic!("read transaction settings: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit test transaction: {error}"));

    assert_eq!(
        ("repeatable read", "on"),
        (isolation.as_str(), read_only.as_str())
    );
    assert!(coverage.as_of() >= before);
    assert_eq!(time::UtcOffset::UTC, coverage.as_of().offset());
    assert_eq!(ListingSourceCountsByType::default(), coverage.total());
    assert!(coverage.by_country().is_empty());
}

fn counts(
    dealers: u64,
    auction_houses: u64,
    marketplaces: u64,
    auction_platforms: u64,
) -> ListingSourceCountsByType {
    ListingSourceCountsByType {
        dealers,
        auction_houses,
        marketplaces,
        auction_platforms,
    }
}

fn count_of(counts: ListingSourceCountsByType, source_type: ListingSourceType) -> u64 {
    match source_type {
        ListingSourceType::Dealer => counts.dealers,
        ListingSourceType::AuctionHouse => counts.auction_houses,
        ListingSourceType::Marketplace => counts.marketplaces,
        ListingSourceType::AuctionPlatform => counts.auction_platforms,
    }
}

fn context() -> OperationContext {
    OperationContext {
        principal: Principal::Anonymous,
        request_id: RequestId::new("request"),
        correlation_id: CorrelationId::new("correlation"),
    }
}

async fn coverage(pool: &sqlx::PgPool) -> PublicListingSourceCoverage {
    GetPublicListingSourceCoverageHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxPublicListingSourceCoverageReaderFactory::new(),
    )
    .execute(&context())
    .await
    .unwrap_or_else(|error| panic!("read coverage: {error}"))
}

/// The `total` of the public search for monitored sources of the type at the location.
async fn monitored_total(
    pool: &sqlx::PgPool,
    source_type: ListingSourceType,
    country: Option<CountryCode>,
    subdivision: Option<SubdivisionCode>,
) -> u64 {
    let filter = PublicListingSourceSearchFilter::new(
        [source_type],
        country,
        subdivision,
        Some(PublicListingSourceIngestion::Ingested),
    )
    .unwrap_or_else(|error| panic!("valid test filter: {error}"));
    let request = SearchPublicListingSourcesRequest::new(
        PublicListingSourceSearchQuery::new(None)
            .unwrap_or_else(|error| panic!("valid test query: {error}")),
        filter,
        1,
        None,
    )
    .unwrap_or_else(|error| panic!("valid test request: {error}"));
    SearchPublicListingSourcesHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxPublicListingSourceSearchReaderFactory::new(),
    )
    .execute(&context(), request)
    .await
    .unwrap_or_else(|error| panic!("search public sources: {error}"))
    .total
}

async fn insert_party(pool: &sqlx::PgPool, id: uuid::Uuid, slug: &str) {
    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Operator')")
        .bind(id)
        .bind(slug)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test party: {error}"));
}

async fn insert_source(
    pool: &sqlx::PgPool,
    id: uuid::Uuid,
    slug: &str,
    source_type: &str,
    party_id: uuid::Uuid,
) {
    sqlx::query("INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $2, $3, $4)")
        .bind(id)
        .bind(slug)
        .bind(party_id)
        .bind(source_type)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test source: {error}"));
}

async fn withdraw_source(pool: &sqlx::PgPool, id: uuid::Uuid) {
    sqlx::query(
        "UPDATE listing_sources SET lifecycle = 'WITHDRAWN', withdrawal_reason = 'ADMIN', withdrawn_at = now(), withdrawn_by = $2 WHERE listing_source_id = $1",
    )
    .bind(id)
    .bind(uuid::Uuid::now_v7())
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("withdraw test source: {error}"));
}

async fn insert_ingestion_method(pool: &sqlx::PgPool, source_id: uuid::Uuid, method: &str) {
    sqlx::query(
        "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
    )
    .bind(source_id)
    .bind(method)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert test ingestion method: {error}"));
}

/// A location with the submitted facts; one with neither has no submitted geography.
async fn insert_location(
    pool: &sqlx::PgPool,
    party_id: uuid::Uuid,
    country: Option<&str>,
    subdivision: Option<&str>,
    lifecycle: &str,
) -> uuid::Uuid {
    let location_id = uuid::Uuid::now_v7();
    let geography = (country.is_some() || subdivision.is_some()).then(|| {
        serde_json::json!({"reference_release": "iso-codes-4.20.1", "address_text": "Site", "country": country, "subdivision": subdivision, "postal_code": null})
    });
    sqlx::query("INSERT INTO party_locations (party_location_id, party_id, label, geography, lifecycle, created_actor, updated_actor) VALUES ($1, $2, 'Site', $3, $4, 'SERVICE:test', 'SERVICE:test')")
        .bind(location_id)
        .bind(party_id)
        .bind(geography)
        .bind(lifecycle)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test party location: {error}"));
    location_id
}

/// Selects the location as the source's default, with business-association evidence when
/// `evidence` is set.
async fn select_location(
    pool: &sqlx::PgPool,
    source_id: uuid::Uuid,
    party_id: uuid::Uuid,
    location_id: uuid::Uuid,
    evidence: bool,
) {
    let business = evidence.then(
        || serde_json::json!({"scope": "ASSOCIATED_BUSINESS", "reference": "source catalogue"}),
    );
    sqlx::query("INSERT INTO listing_source_location_defaults (listing_source_id, party_id, party_location_id, business_evidence, revision, updated_actor) VALUES ($1, $2, $3, $4, 2, 'SERVICE:test')")
        .bind(source_id)
        .bind(party_id)
        .bind(location_id)
        .bind(business)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test location default: {error}"));
}

/// Accepted geocoding of the location's first revision, in the shape `geo-postgres` stores.
async fn bind_accepted_resolution(
    pool: &sqlx::PgPool,
    location_id: uuid::Uuid,
    country: &str,
    subdivision: &str,
) {
    const PROFILE: &str = "PUBLIC_LISTING_SOURCE_COVERAGE_TEST";
    sqlx::query(
        "INSERT INTO geo_resolution_provider_controls (profile) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(PROFILE)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert test geocoding profile: {error}"));
    let resolution_id = uuid::Uuid::now_v7();
    let evidence = serde_json::json!({
        "status": "ACCEPTED",
        "accepted_index": 0,
        "candidates": [{
            "description": {"reference_release": "iso-codes-4.20.1", "address_text": null, "country": country, "subdivision": subdivision, "postal_code": null},
            "position": null,
            "acceptable": true,
            "provider": "TEST",
            "product": "TEST",
            "data_source": "TEST",
            "region": "TEST",
            "profile": PROFILE,
            "external_reference": "synthetic-site",
            "attribution_url": "https://example.test/attribution"
        }],
    });
    sqlx::query("INSERT INTO geo_resolutions (resolution_id, fingerprint, profile, policy_version, scope_key, input, generation, status, evidence) VALUES ($1, $2, $3, 'PRECISION_FIRST_V1', $2, '{}', 1, 'ACCEPTED', $4)")
        .bind(resolution_id)
        .bind(resolution_id.simple().to_string().repeat(2))
        .bind(PROFILE)
        .bind(evidence)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test geocoding resolution: {error}"));
    sqlx::query("INSERT INTO geo_resolution_bindings (subject_kind, subject_id, resolution_id, input_revision, guard) VALUES ('PARTY_LOCATION', $1, $2, 1, 1)")
        .bind(location_id)
        .bind(resolution_id)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("bind test geocoding resolution: {error}"));
}
