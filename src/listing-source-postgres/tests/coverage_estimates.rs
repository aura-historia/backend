use application::transaction::{Transaction, UnitOfWork};
use geo::CountryCode;
use listing_source_core::{
    CoverageEstimateNote, EstimatedEligible, EstimatedEligibleByType,
    ListingSourceCoverageEstimate, ListingSourceType,
};
use listing_source_postgres::SqlxListingSourceCoverageEstimateFactory;
use listing_source_service::{
    ports::{
        CoverageEstimatePersistenceError, ListingSourceCoverageEstimateReader,
        ListingSourceCoverageEstimateReaderFactory, ListingSourceCoverageEstimateRepository,
        ListingSourceCoverageEstimateRepositoryFactory,
    },
    use_cases::coverage_estimates::ListingSourceCoverageEstimateDetails,
};
use platform_postgres::{SqlxTransaction, SqlxUnitOfWork};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_replace_whole_estimates_and_stamp_each_change_of_a_value() {
    let pool = get_postgres_client().await;
    let first = estimate(
        CountryCode::GBR,
        &[
            (ListingSourceType::Dealer, 1_500),
            (ListingSourceType::AuctionHouse, 0),
        ],
        "BADA and LAPADA directories",
    );
    let second = estimate(
        CountryCode::GBR,
        &[(ListingSourceType::Marketplace, 12)],
        "Marketplace review",
    );

    let inserted = replace(&pool, &first).await;
    let replaced = replace(&pool, &second).await;

    assert_eq!(
        (CountryCode::GBR, first.estimates(), first.note()),
        (inserted.country, inserted.estimates, &inserted.note)
    );
    assert_eq!(
        (CountryCode::GBR, second.estimates(), second.note()),
        (replaced.country, replaced.estimates, &replaced.note)
    );
    assert!(replaced.estimated_at > inserted.estimated_at);
    assert_eq!(time::UtcOffset::UTC, replaced.estimated_at.offset());
    assert_eq!(vec![replaced], list(&pool).await);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_the_stamp_when_values_are_restated_or_only_the_note_changes() {
    let pool = get_postgres_client().await;
    let types = [(ListingSourceType::Dealer, 200)];
    let first = replace(&pool, &estimate(CountryCode::CHE, &types, "First basis")).await;

    let restated = replace(&pool, &estimate(CountryCode::CHE, &types, "First basis")).await;
    let renoted = replace(&pool, &estimate(CountryCode::CHE, &types, "Revised basis")).await;

    assert_eq!(first, restated);
    assert_eq!(first.estimated_at, renoted.estimated_at);
    assert_eq!("Revised basis", renoted.note.as_str());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_list_by_country_find_for_update_and_remove() {
    let pool = get_postgres_client().await;
    let switzerland = estimate(CountryCode::CHE, &[(ListingSourceType::Dealer, 200)], "CH");
    let austria = estimate(CountryCode::AUT, &[(ListingSourceType::Dealer, 300)], "AT");
    replace(&pool, &switzerland).await;
    replace(&pool, &austria).await;

    assert_eq!(
        vec!["AT", "CH"],
        list(&pool)
            .await
            .iter()
            .map(|details| details.country.alpha2())
            .collect::<Vec<_>>()
    );
    let (found, missing, removed, removed_again) = in_transaction(&pool, |tx| {
        Box::pin(async move {
            let factory = SqlxListingSourceCoverageEstimateFactory;
            let mut repository =
                ListingSourceCoverageEstimateRepositoryFactory::in_transaction(&factory, tx);
            (
                repository.find_for_update(CountryCode::CHE).await,
                repository.find_for_update(CountryCode::DEU).await,
                repository.remove(CountryCode::CHE).await,
                repository.remove(CountryCode::CHE).await,
            )
        })
    })
    .await;

    assert_eq!(
        Some(switzerland),
        found.unwrap_or_else(|error| panic!("{error}"))
    );
    assert_eq!(None, missing.unwrap_or_else(|error| panic!("{error}")));
    assert!(removed.unwrap_or_else(|error| panic!("{error}")));
    assert!(!removed_again.unwrap_or_else(|error| panic!("{error}")));
    assert_eq!(
        vec![austria.estimates()],
        list(&pool)
            .await
            .iter()
            .map(|d| d.estimates)
            .collect::<Vec<_>>()
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_reject_estimates_without_a_type_or_out_of_range_in_storage() {
    let pool = get_postgres_client().await;
    for (dealers, marketplaces) in [(None, None), (Some(-1), None), (None, Some(1_000_001))] {
        let result = sqlx::query("INSERT INTO listing_source_coverage_estimates (country_code, dealers, marketplaces, note, estimated_at) VALUES ('DE', $1, $2, 'Note', now())")
            .bind(dealers)
            .bind(marketplaces)
            .execute(&pool)
            .await;
        assert!(result.is_err(), "{dealers:?} {marketplaces:?}");
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_fail_closed_on_an_invalid_persisted_estimate() {
    let pool = get_postgres_client().await;
    sqlx::query("INSERT INTO listing_source_coverage_estimates (country_code, dealers, note, estimated_at) VALUES ('DE', 5, ' untrimmed ', now())")
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert invalid estimate: {error}"));

    let result = in_transaction(&pool, |tx| {
        Box::pin(async move {
            ListingSourceCoverageEstimateReaderFactory::in_transaction(
                &SqlxListingSourceCoverageEstimateFactory,
                tx,
            )
            .list_estimates()
            .await
        })
    })
    .await;

    assert!(matches!(
        result,
        Err(CoverageEstimatePersistenceError::InvalidPersistedState { .. })
    ));
}

fn estimate(
    country: CountryCode,
    types: &[(ListingSourceType, u64)],
    note: &str,
) -> ListingSourceCoverageEstimate {
    let estimates = types.iter().fold(
        EstimatedEligibleByType::default(),
        |estimates, (listing_source_type, value)| {
            estimates.with(
                *listing_source_type,
                Some(
                    EstimatedEligible::new(*value)
                        .unwrap_or_else(|error| panic!("valid estimate: {error}")),
                ),
            )
        },
    );
    ListingSourceCoverageEstimate::new(
        country,
        estimates,
        CoverageEstimateNote::new(note).unwrap_or_else(|error| panic!("valid note: {error}")),
    )
    .unwrap_or_else(|error| panic!("valid estimate: {error}"))
}

async fn in_transaction<T>(
    pool: &sqlx::PgPool,
    work: impl for<'tx> FnOnce(
        &'tx mut SqlxTransaction,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'tx>>,
) -> T {
    let mut tx = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin test transaction: {error}"));
    let result = work(&mut tx).await;
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit test transaction: {error}"));
    result
}

async fn replace(
    pool: &sqlx::PgPool,
    estimate: &ListingSourceCoverageEstimate,
) -> ListingSourceCoverageEstimateDetails {
    let estimate = estimate.clone();
    in_transaction(pool, |tx| {
        Box::pin(async move {
            ListingSourceCoverageEstimateRepositoryFactory::in_transaction(
                &SqlxListingSourceCoverageEstimateFactory,
                tx,
            )
            .replace(&estimate)
            .await
        })
    })
    .await
    .unwrap_or_else(|error| panic!("replace estimate: {error}"))
}

async fn list(pool: &sqlx::PgPool) -> Vec<ListingSourceCoverageEstimateDetails> {
    in_transaction(pool, |tx| {
        Box::pin(async move {
            ListingSourceCoverageEstimateReaderFactory::in_transaction(
                &SqlxListingSourceCoverageEstimateFactory,
                tx,
            )
            .list_estimates()
            .await
        })
    })
    .await
    .unwrap_or_else(|error| panic!("list estimates: {error}"))
}
