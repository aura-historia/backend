//! A ListingSource's withdrawal and reinstatement persist with the job that brings its listings
//! in line, administrator reads show them, and a withdrawn site cannot be created again.

use application::pagination::Cursor;
use application::transaction::{Transaction, UnitOfWork};
use listing_source_core::{
    ContentNoticeReference, ListingSourceId, ListingSourceLifecycle, ListingSourceSearch,
    ListingSourceWithdrawal, ListingSourceWithdrawalReason,
};
use listing_source_postgres::{
    SqlxListingSourceReaders, SqlxListingSourceRepositoryFactory,
    SqlxListingSourceSearchReaderFactory,
};
use listing_source_service::listing_source_lifecycle::{
    ChangeListingSourceLifecycleError, ListingSourceLifecycleChange,
    change_listing_source_lifecycle,
};
use listing_source_service::ports::{
    ListingSourceDetailsReader, ListingSourceListingJobError, ListingSourceListingJobs,
    ListingSourceListingJobsFactory, ListingSourceRepository, ListingSourceRepositoryFactory,
    ListingSourceSearchReader, ListingSourceSearchReaderFactory, ListingSourceStorageVersion,
};
use listing_source_service::use_cases::queries::search_listing_sources::SearchListingSourcesRequest;
use platform_postgres::{SqlxTransaction, SqlxUnitOfWork};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::OffsetDateTime;
use user_core::user_id::UserId;

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_persist_a_withdrawal_with_its_job_and_clear_it_on_reinstatement() {
    let pool = get_postgres_client().await;
    let source = insert_source(&pool, "lifecycle-source", "https://www.lifecycle.example/").await;
    let notice = ContentNoticeReference::from_uuid(uuid::Uuid::now_v7());
    let withdrawal = ListingSourceWithdrawal {
        reason: ListingSourceWithdrawalReason::ContentNotice(notice),
        withdrawn_at: OffsetDateTime::from_unix_timestamp(1_800_000_000)
            .unwrap_or_else(|error| panic!("test time: {error}")),
        withdrawn_by: UserId::new(),
    };
    let readers = SqlxListingSourceReaders::new(pool.clone());

    let withdrawn = change(
        &pool,
        source,
        ListingSourceStorageVersion::INITIAL,
        ListingSourceLifecycleChange::Withdraw(withdrawal),
    )
    .await
    .unwrap_or_else(|error| panic!("withdraw: {error:?}"));
    let details = readers
        .find_details_by_id(source)
        .await
        .unwrap_or_else(|error| panic!("read withdrawn details: {error}"))
        .unwrap_or_else(|| panic!("withdrawn source stays readable by administrators"));

    assert_eq!(Some(withdrawal), details.withdrawal);
    assert_eq!(withdrawn.version, details.version);
    let job = details
        .listing_job
        .unwrap_or_else(|| panic!("withdrawal schedules the listing job"));
    assert_eq!((0, None, None), (job.processed, job.total, job.completed));
    assert!(matches!(
        change(
            &pool,
            source,
            ListingSourceStorageVersion::INITIAL,
            ListingSourceLifecycleChange::Reinstate,
        )
        .await,
        Err(ChangeListingSourceLifecycleError::ConcurrencyConflict)
    ));

    sqlx::query(
        "UPDATE listing_source_listing_jobs SET total = 4, processed = 4, completed = now() WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .execute(&pool)
    .await
    .unwrap_or_else(|error| panic!("complete the job: {error}"));
    let reinstated = change(
        &pool,
        source,
        withdrawn.version,
        ListingSourceLifecycleChange::Reinstate,
    )
    .await
    .unwrap_or_else(|error| panic!("reinstate: {error:?}"));
    let details = readers
        .find_details_by_id(source)
        .await
        .unwrap_or_else(|error| panic!("read reinstated details: {error}"))
        .unwrap_or_else(|| panic!("reinstated source exists"));

    assert_eq!(ListingSourceLifecycle::Active, reinstated.lifecycle);
    assert_eq!(None, details.withdrawal);
    let job = details
        .listing_job
        .unwrap_or_else(|| panic!("reinstatement restarts the listing job"));
    assert_eq!((0, None, None), (job.processed, job.total, job.completed));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_filter_administrator_search_by_lifecycle_and_find_a_withdrawn_site() {
    let pool = get_postgres_client().await;
    let active = insert_source(&pool, "active-source", "https://active.example/").await;
    let withdrawn = insert_source(
        &pool,
        "withdrawn-source",
        "https://www.Withdrawn.example/shop",
    )
    .await;
    change(
        &pool,
        withdrawn,
        ListingSourceStorageVersion::INITIAL,
        ListingSourceLifecycleChange::Withdraw(ListingSourceWithdrawal {
            reason: ListingSourceWithdrawalReason::Admin,
            withdrawn_at: OffsetDateTime::now_utc(),
            withdrawn_by: UserId::new(),
        }),
    )
    .await
    .unwrap_or_else(|error| panic!("withdraw: {error:?}"));

    for (lifecycle, expected) in [
        (Some(ListingSourceLifecycle::Active), vec![active]),
        (Some(ListingSourceLifecycle::Withdrawn), vec![withdrawn]),
        (None, vec![active, withdrawn]),
    ] {
        let found = search(&pool, lifecycle).await;
        assert_eq!(expected.len(), found.len(), "{lifecycle:?}");
        for id in expected {
            assert!(found.contains(&id), "{lifecycle:?} finds {id}");
        }
    }

    let mut tx = begin(&pool).await;
    let sources = SqlxListingSourceRepositoryFactory::new();
    let mut repository = sources.in_transaction(&mut tx);
    assert_eq!(
        Some(withdrawn),
        repository
            .find_withdrawn_by_site_host("withdrawn.example")
            .await
            .unwrap_or_else(|error| panic!("find withdrawn site: {error}"))
    );
    assert_eq!(
        None,
        repository
            .find_withdrawn_by_site_host("active.example")
            .await
            .unwrap_or_else(|error| panic!("find active site: {error}"))
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_refuse_a_withdrawal_that_lacks_part_of_its_decision() {
    let pool = get_postgres_client().await;
    let source = insert_source(
        &pool,
        "incomplete-withdrawal",
        "https://incomplete.example/",
    )
    .await;
    let notice = uuid::Uuid::now_v7();
    let admin = uuid::Uuid::now_v7();

    for (reason, content_notice_id, withdrawn_by) in [
        (None, None, Some(admin)),
        (None, Some(notice), Some(admin)),
        (Some("ADMIN"), Some(notice), Some(admin)),
        (Some("CONTENT_NOTICE"), None, Some(admin)),
        (Some("ADMIN"), None, None),
    ] {
        let error = sqlx::query(
            "UPDATE listing_sources SET lifecycle = 'WITHDRAWN', withdrawal_reason = $2, \
             withdrawal_content_notice_id = $3, withdrawn_at = now(), withdrawn_by = $4 \
             WHERE listing_source_id = $1",
        )
        .bind(source.into_uuid())
        .bind(reason)
        .bind(content_notice_id)
        .bind(withdrawn_by)
        .execute(&pool)
        .await
        .expect_err("an incomplete withdrawal violates the check");

        assert_eq!(
            Some("listing_sources_withdrawal_check"),
            error
                .as_database_error()
                .and_then(|error| error.constraint()),
            "{reason:?} {content_notice_id:?} {withdrawn_by:?}"
        );
    }
}

async fn change(
    pool: &sqlx::PgPool,
    source: ListingSourceId,
    expected: ListingSourceStorageVersion,
    change: ListingSourceLifecycleChange,
) -> Result<
    listing_source_service::listing_source_lifecycle::ListingSourceLifecycleChangeResult,
    ChangeListingSourceLifecycleError,
> {
    let mut tx = begin(pool).await;
    let result = change_listing_source_lifecycle(
        &mut tx,
        &SqlxListingSourceRepositoryFactory::new(),
        &JobRows,
        source,
        expected,
        change,
    )
    .await?;
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit lifecycle change: {error}"));
    Ok(result)
}

async fn search(
    pool: &sqlx::PgPool,
    lifecycle: Option<ListingSourceLifecycle>,
) -> Vec<ListingSourceId> {
    let mut tx = begin(pool).await;
    let result = SqlxListingSourceSearchReaderFactory::new()
        .in_transaction(&mut tx)
        .search(&SearchListingSourcesRequest {
            search: ListingSourceSearch {
                lifecycle,
                ..ListingSourceSearch::default()
            },
            sort: None,
            cursor: Some(Cursor {
                size: 100,
                search_after: None,
            }),
        })
        .await
        .unwrap_or_else(|error| panic!("search listing sources: {error:?}"));
    for item in &result.items {
        let expected = lifecycle.unwrap_or(item.lifecycle);
        assert_eq!(expected, item.lifecycle);
    }
    result
        .items
        .into_iter()
        .map(|item| item.listing_source_id)
        .collect()
}

async fn begin(pool: &sqlx::PgPool) -> SqlxTransaction {
    SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin transaction: {error}"))
}

async fn insert_source(pool: &sqlx::PgPool, slug: &str, url: &str) -> ListingSourceId {
    let party_id = uuid::Uuid::now_v7();
    let id = ListingSourceId::new();
    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Operator')")
        .bind(party_id)
        .bind(format!("operator-{slug}"))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert party: {error}"));
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type, url) VALUES ($1, $2, $2, $3, 'DEALER', $4)",
    )
    .bind(id.into_uuid())
    .bind(slug)
    .bind(party_id)
    .bind(url)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert listing source: {error}"));
    sqlx::query(
        "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, 'WEB_CRAWL')",
    )
    .bind(id.into_uuid())
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert ingestion method: {error}"));
    sqlx::query(
        "INSERT INTO listing_source_web_crawl_ingestion_configurations (listing_source_id) VALUES ($1)",
    )
    .bind(id.into_uuid())
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert web crawl configuration: {error}"));
    id
}

/// Starts the job row as ProductListing's scheduling adapter does; the reader shows it.
struct JobRows;

struct JobRowsInTransaction<'tx>(&'tx mut SqlxTransaction);

impl ListingSourceListingJobsFactory<SqlxTransaction> for JobRows {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceListingJobs + 'tx {
        JobRowsInTransaction(tx)
    }
}

#[async_trait::async_trait]
impl ListingSourceListingJobs for JobRowsInTransaction<'_> {
    async fn schedule(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<(), ListingSourceListingJobError> {
        sqlx::query(
            "INSERT INTO listing_source_listing_jobs (listing_source_id, scheduled) VALUES ($1, now()) \
             ON CONFLICT (listing_source_id) DO UPDATE SET scheduled = now(), total = NULL, \
                 processed = 0, changed = 0, completed = NULL",
        )
        .bind(listing_source_id.into_uuid())
        .execute(self.0.connection())
        .await
        .map_err(|error| ListingSourceListingJobError::TemporarilyUnavailable {
            source: Box::new(error),
        })?;
        Ok(())
    }
}
