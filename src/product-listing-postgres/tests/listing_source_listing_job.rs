//! A source withdrawal withdraws its active listings in bounded batches, and its reinstatement
//! restores exactly the ones it withdrew that nothing changed since.

use application::{
    operation_context::{CorrelationId, OperationContext, Principal, RequestId},
    transaction::{Transaction, UnitOfWork},
};
use auction_postgres::SqlxAuctionReferenceValidatorFactory;
use domain_primitives::event_id::EventId;
use indexmap::IndexSet;
use listing_source_core::{
    ListingSourceId, ListingSourceWithdrawal, ListingSourceWithdrawalReason,
};
use listing_source_postgres::SqlxListingSourceRepositoryFactory;
use listing_source_service::{
    listing_source_lifecycle::{ListingSourceLifecycleChange, change_listing_source_lifecycle},
    ports::ListingSourceStorageVersion,
};
use localization::{Language, Localized};
use platform_postgres::{SqlxTransaction, SqlxUnitOfWork};
use product_listing_core::{
    listing_availability::ListingAvailability,
    product_listing::{NewProductListing, ProductListing, ProductListingPricing},
    product_listing_id::{ProductListingId, ProductListingKey},
    product_listing_slug_id::ProductListingSlugId,
    source_listing_id::SourceListingId,
    title::Title,
};
use product_listing_postgres::{
    SqlxListingSourceListingJobStoreFactory, SqlxListingSourceListingJobsFactory,
    SqlxProductListingEventAppenderFactory, SqlxProductListingRepositoryFactory,
};
use product_listing_service::{
    canonical_product_listing_write::CanonicalProductListingWriter,
    ports::*,
    use_cases::{
        ListingSourceListingJobFailureRecord, ListingSourceListingJobRound,
        RunListingSourceListingJobError, RunListingSourceListingJobHandler,
        RunListingSourceListingJobUseCase,
        commands::admin_product_listings::{
            AdminProductListingLifecycleCommand, AdminProductListingMutationHandler,
            WithdrawAdminProductListingUseCase,
        },
    },
};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::OffsetDateTime;
use url::Url;
use user_core::user_id::UserId;
use user_service::use_cases::queries::check_user_admin::{
    CheckUserAdminError, CheckUserAdminRequest, CheckUserAdminResult, CheckUserAdminUseCase,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_withdraw_and_restore_only_the_listings_the_source_withdrawal_withdrew() {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let first = seed_listing(&pool, source, "first").await;
    let second = seed_listing(&pool, source, "second").await;
    let third = seed_listing(&pool, source, "third").await;
    let withdrawn_before = seed_listing(&pool, source, "withdrawn-before").await;
    admin_withdraw(&pool, withdrawn_before).await;
    let jobs = job(&pool);

    change_lifecycle(&pool, source, withdraw()).await;
    let first_batch = run(&jobs, 2).await;
    let second_batch = run(&jobs, 2).await;

    assert!(matches!(
        first_batch,
        ListingSourceListingJobRound::Batch(ref batch)
            if batch.visited == 2 && batch.changed == 2 && !batch.completed && batch.total == 3
    ));
    assert!(matches!(
        second_batch,
        ListingSourceListingJobRound::Batch(ref batch)
            if batch.changed == 1 && batch.completed && batch.processed == 3
    ));
    assert_eq!(ListingSourceListingJobRound::Idle, run(&jobs, 2).await);
    for listing in [first, second, third, withdrawn_before] {
        assert_eq!("WITHDRAWN", lifecycle(&pool, listing).await);
    }
    assert_eq!(
        vec![first, second, third]
            .into_iter()
            .map(ProductListingId::into_uuid)
            .collect::<std::collections::BTreeSet<_>>(),
        recorded(&pool, source).await
    );
    assert_eq!(1, changed_events(&pool, third).await);

    // Something else changed the second listing after the withdrawal, as a takedown will
    // (#3365): it is not restored.
    sqlx::query("UPDATE product_listings SET version = version + 1 WHERE product_listing_id = $1")
        .bind(second.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("change the second listing: {error}"));
    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;
    while run(&jobs, 2).await != ListingSourceListingJobRound::Idle {}

    assert_eq!("ACTIVE", lifecycle(&pool, first).await);
    assert_eq!("ACTIVE", lifecycle(&pool, third).await);
    assert_eq!("WITHDRAWN", lifecycle(&pool, second).await);
    assert_eq!("WITHDRAWN", lifecycle(&pool, withdrawn_before).await);
    assert!(recorded(&pool, source).await.is_empty());
    let (processed, total, completed) = job_row(&pool, source).await;
    assert_eq!((3, Some(3), true), (processed, total, completed));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_withdraw_again_the_listings_a_reinstatement_restored_when_withdrawn_mid_restore() {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let listings = [
        seed_listing(&pool, source, "a").await,
        seed_listing(&pool, source, "b").await,
        seed_listing(&pool, source, "c").await,
    ];
    let jobs = job(&pool);
    change_lifecycle(&pool, source, withdraw()).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}

    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;
    run(&jobs, 1).await;
    change_lifecycle(&pool, source, withdraw()).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}

    for listing in listings {
        assert_eq!("WITHDRAWN", lifecycle(&pool, listing).await);
    }
    assert_eq!(3, recorded(&pool, source).await.len());

    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}
    for listing in listings {
        assert_eq!("ACTIVE", lifecycle(&pool, listing).await);
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_withdrawn_the_listings_withdrawn_again_before_the_reinstatement_restores_them()
{
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let removed = seed_listing(&pool, source, "removed").await;
    let withdrawn_by_admin = seed_listing(&pool, source, "withdrawn-by-admin").await;
    let untouched = seed_listing(&pool, source, "untouched").await;
    let jobs = job(&pool);
    change_lifecycle(&pool, source, withdraw()).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}

    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;
    provider_removal(&pool, source, "removed").await;
    admin_withdraw(&pool, withdrawn_by_admin).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}

    assert_eq!("WITHDRAWN", lifecycle(&pool, removed).await);
    assert_eq!("WITHDRAWN", lifecycle(&pool, withdrawn_by_admin).await);
    assert_eq!("ACTIVE", lifecycle(&pool, untouched).await);
    assert!(recorded(&pool, source).await.is_empty());
}

/// Applies a provider's removal of the listing, as raw normalization does.
async fn provider_removal(pool: &sqlx::PgPool, source: ListingSourceId, key: &str) {
    let mut tx = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin removal: {error}"));
    CanonicalProductListingWriter::withdraw_in_transaction(
        &mut tx,
        &SqlxProductListingRepositoryFactory::new(),
        &SqlxProductListingEventAppenderFactory::new(),
        None,
        &ProductListingKey::new(
            source,
            SourceListingId::try_from(key)
                .unwrap_or_else(|error| panic!("source listing ID: {error}")),
        ),
    )
    .await
    .unwrap_or_else(|error| panic!("apply removal: {error:?}"))
    .unwrap_or_else(|| panic!("removed listing exists"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit removal: {error}"));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_withdraw_a_listing_again_at_the_version_a_concurrent_writer_left() {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let listing = seed_listing(&pool, source, "contended").await;
    let seeded_version = listing_version(&pool, listing).await;
    change_lifecycle(&pool, source, withdraw()).await;

    let batch = run(&conflicting_job(&pool), 10).await;

    assert!(matches!(
        batch,
        ListingSourceListingJobRound::Batch(ref batch) if batch.changed == 1 && batch.completed
    ));
    // The concurrent write and then the job's withdrawal at the version it left.
    assert_eq!(seeded_version + 2, listing_version(&pool, listing).await);
    assert_eq!("WITHDRAWN", lifecycle(&pool, listing).await);
    let (version, recorded_version): (i64, i64) = sqlx::query_as(
        "SELECT listing.version, record.withdrawn_version FROM product_listings listing \
         JOIN listing_source_withdrawn_listings record USING (product_listing_id) \
         WHERE listing.product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("read withdrawn record: {error}"));
    assert_eq!(version, recorded_version);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_leave_withdrawn_a_listing_a_concurrent_writer_changes_while_it_is_restored() {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let listing = seed_listing(&pool, source, "contended").await;
    let jobs = job(&pool);
    change_lifecycle(&pool, source, withdraw()).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}
    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;

    let batch = run(&conflicting_job(&pool), 10).await;

    assert!(matches!(
        batch,
        ListingSourceListingJobRound::Batch(ref batch)
            if batch.visited == 1 && batch.changed == 0 && batch.completed
    ));
    assert_eq!("WITHDRAWN", lifecycle(&pool, listing).await);
    assert!(recorded(&pool, source).await.is_empty());
}

async fn listing_version(pool: &sqlx::PgPool, listing: ProductListingId) -> i64 {
    sqlx::query_scalar("SELECT version FROM product_listings WHERE product_listing_id = $1")
        .bind(listing.into_uuid())
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("read listing version: {error}"))
}

/// A job whose first listing write meets a concurrent writer that committed a newer version of
/// the listing just before it.
fn conflicting_job(pool: &sqlx::PgPool) -> impl RunListingSourceListingJobUseCase {
    RunListingSourceListingJobHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxListingSourceListingJobStoreFactory::new(),
        ConflictingFactory {
            pool: pool.clone(),
            armed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        },
        SqlxProductListingEventAppenderFactory::new(),
    )
}

struct ConflictingFactory {
    pool: sqlx::PgPool,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

struct ConflictingRepository<R> {
    inner: R,
    pool: sqlx::PgPool,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ProductListingRepositoryFactory<SqlxTransaction> for ConflictingFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ProductListingRepository + 'tx {
        ConflictingRepository {
            inner: SqlxProductListingRepositoryFactory.in_transaction(tx),
            pool: self.pool.clone(),
            armed: self.armed.clone(),
        }
    }
}

#[async_trait::async_trait]
impl<R: ProductListingRepository> ProductListingRepository for ConflictingRepository<R> {
    async fn find_by_id(
        &mut self,
        id: ProductListingId,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        self.inner.find_by_id(id).await
    }

    async fn find_by_id_in_source(
        &mut self,
        source: ListingSourceId,
        id: ProductListingId,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        self.inner.find_by_id_in_source(source, id).await
    }

    async fn find_by_key(
        &mut self,
        key: &ProductListingKey,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        self.inner.find_by_key(key).await
    }

    async fn insert(
        &mut self,
        product: &ProductListing,
        current_event_id: EventId,
    ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
        self.inner.insert(product, current_event_id).await
    }

    async fn update(
        &mut self,
        product: &ProductListing,
        expected_version: ProductListingStorageVersion,
        current_event_id: EventId,
        effects: ProductListingWriteEffects,
    ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            sqlx::query(
                "UPDATE product_listings SET version = version + 1 WHERE product_listing_id = $1",
            )
            .bind(product.id().into_uuid())
            .execute(&self.pool)
            .await
            .unwrap_or_else(|error| panic!("concurrent listing write: {error}"));
        }
        self.inner
            .update(product, expected_version, current_event_id, effects)
            .await
    }

    async fn keep_withdrawn(
        &mut self,
        product: &ProductListing,
        expected_version: ProductListingStorageVersion,
    ) -> Result<(), ProductListingRepositoryError> {
        self.inner.keep_withdrawn(product, expected_version).await
    }
}

fn job(pool: &sqlx::PgPool) -> impl RunListingSourceListingJobUseCase {
    RunListingSourceListingJobHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxListingSourceListingJobStoreFactory::new(),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
    )
}

async fn run(
    jobs: &impl RunListingSourceListingJobUseCase,
    batch: u16,
) -> ListingSourceListingJobRound {
    jobs.execute(batch)
        .await
        .unwrap_or_else(|error| panic!("run listing job batch: {error:?}"))
}

fn withdraw() -> ListingSourceLifecycleChange {
    ListingSourceLifecycleChange::Withdraw(ListingSourceWithdrawal {
        reason: ListingSourceWithdrawalReason::Admin,
        withdrawn_at: OffsetDateTime::now_utc(),
        withdrawn_by: UserId::new(),
    })
}

/// Changes the lifecycle at the source's current version, as an administrator would after reading
/// it.
async fn change_lifecycle(
    pool: &sqlx::PgPool,
    source: ListingSourceId,
    change: ListingSourceLifecycleChange,
) {
    let version = sqlx::query_scalar::<_, i64>(
        "SELECT version FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read source version: {error}"));
    let mut tx = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin lifecycle change: {error}"));
    change_listing_source_lifecycle(
        &mut tx,
        &SqlxListingSourceRepositoryFactory::new(),
        &SqlxListingSourceListingJobsFactory::new(),
        source,
        ListingSourceStorageVersion::try_from(version)
            .unwrap_or_else(|error| panic!("source version: {error}")),
        change,
    )
    .await
    .unwrap_or_else(|error| panic!("change source lifecycle: {error:?}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit lifecycle change: {error}"));
}

async fn seed_source(pool: &sqlx::PgPool) -> ListingSourceId {
    let party_id = uuid::Uuid::now_v7();
    let id = ListingSourceId::new();
    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Operator')")
        .bind(party_id)
        .bind(format!("party-{party_id}"))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert party: {error}"));
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, 'Source', $3, 'DEALER')",
    )
    .bind(id.into_uuid())
    .bind(format!("source-{}", id.into_uuid()))
    .bind(party_id)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert listing source: {error}"));
    id
}

async fn seed_listing(pool: &sqlx::PgPool, source: ListingSourceId, key: &str) -> ProductListingId {
    let id = ProductListingId::new();
    let mut product = ProductListing::create(NewProductListing {
        id,
        title_slug_id: ProductListingSlugId::from_title_and_suffix(
            &format!("Listing {key}"),
            "a1b2c3",
        )
        .unwrap_or_else(|error| panic!("slug: {error}")),
        listing_source_id: source,
        source_listing_id: SourceListingId::try_from(key)
            .unwrap_or_else(|error| panic!("source listing ID: {error}")),
        title: Some(Localized::new(Language::En, Title::from("Listing"))),
        description: None,
        pricing: ProductListingPricing::default(),
        availability: Some(ListingAvailability::Available),
        url: Url::parse(&format!("https://source.example.test/{key}"))
            .unwrap_or_else(|error| panic!("URL: {error}")),
        images: IndexSet::new(),
        auction: None,
    })
    .unwrap_or_else(|error| panic!("create listing: {error}"));
    let event = stamp_product_listing_event(
        id,
        OffsetDateTime::now_utc(),
        product
            .take_pending_event_payload()
            .unwrap_or_else(|| panic!("discovered event")),
    );
    let mut tx = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin seed: {error}"));
    SqlxProductListingRepositoryFactory::new()
        .in_transaction(&mut tx)
        .insert(&product, event.event_id)
        .await
        .unwrap_or_else(|error| panic!("insert listing: {error}"));
    SqlxProductListingEventAppenderFactory::new()
        .in_transaction(&mut tx)
        .append(&event)
        .await
        .unwrap_or_else(|error| panic!("append discovered event: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit seed: {error}"));
    id
}

struct Admin;

#[async_trait::async_trait]
impl CheckUserAdminUseCase for Admin {
    async fn execute(
        &self,
        _: &OperationContext,
        _: CheckUserAdminRequest,
    ) -> Result<CheckUserAdminResult, CheckUserAdminError> {
        Ok(CheckUserAdminResult)
    }
}

fn admin(
    pool: &sqlx::PgPool,
) -> AdminProductListingMutationHandler<
    SqlxUnitOfWork,
    SqlxProductListingRepositoryFactory,
    SqlxProductListingEventAppenderFactory,
    Admin,
    SqlxAuctionReferenceValidatorFactory,
    product_listing_postgres::SqlxListingSourceLifecycleGuardFactory,
> {
    AdminProductListingMutationHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
        Admin,
        SqlxAuctionReferenceValidatorFactory::new(),
        product_listing_postgres::SqlxListingSourceLifecycleGuardFactory::new(),
    )
}

async fn admin_command(
    pool: &sqlx::PgPool,
    listing: ProductListingId,
) -> (OperationContext, AdminProductListingLifecycleCommand) {
    let version = sqlx::query_scalar::<_, i64>(
        "SELECT version FROM product_listings WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read listing version: {error}"));
    (
        OperationContext {
            principal: Principal::User(UserId::new()),
            request_id: RequestId::new("listing-job-test"),
            correlation_id: CorrelationId::new("listing-job-test"),
        },
        AdminProductListingLifecycleCommand {
            product_listing_id: listing,
            expected_version: ProductListingStorageVersion::try_from(version)
                .unwrap_or_else(|error| panic!("listing version: {error}")),
        },
    )
}

async fn admin_withdraw(pool: &sqlx::PgPool, listing: ProductListingId) {
    let (context, command) = admin_command(pool, listing).await;
    WithdrawAdminProductListingUseCase::execute(&admin(pool), &context, command)
        .await
        .unwrap_or_else(|error| panic!("admin withdraw: {error}"));
}

async fn lifecycle(pool: &sqlx::PgPool, listing: ProductListingId) -> String {
    sqlx::query_scalar("SELECT lifecycle FROM product_listings WHERE product_listing_id = $1")
        .bind(listing.into_uuid())
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("read listing lifecycle: {error}"))
}

async fn recorded(
    pool: &sqlx::PgPool,
    source: ListingSourceId,
) -> std::collections::BTreeSet<uuid::Uuid> {
    sqlx::query_scalar(
        "SELECT product_listing_id FROM listing_source_withdrawn_listings WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .fetch_all(pool)
    .await
    .unwrap_or_else(|error| panic!("read withdrawn records: {error}"))
    .into_iter()
    .collect()
}

async fn changed_events(pool: &sqlx::PgPool, listing: ProductListingId) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM product_listing_events WHERE product_listing_id = $1 AND event_type = 'PRODUCT_LISTING_CHANGED'",
    )
    .bind(listing.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("count change events: {error}"))
}

async fn job_row(pool: &sqlx::PgPool, source: ListingSourceId) -> (i64, Option<i64>, bool) {
    sqlx::query_as(
        "SELECT processed, total, completed IS NOT NULL FROM listing_source_listing_jobs WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read job row: {error}"))
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_interleave_jobs_so_a_long_job_does_not_hold_back_a_later_one() {
    let pool = get_postgres_client().await;
    let long = seed_source(&pool).await;
    for key in ["a", "b", "c"] {
        seed_listing(&pool, long, key).await;
    }
    let short = seed_source(&pool).await;
    let only = seed_listing(&pool, short, "only").await;
    let jobs = job(&pool);
    change_lifecycle(&pool, long, withdraw()).await;
    change_lifecycle(&pool, short, withdraw()).await;

    let first = run(&jobs, 1).await;
    let second = run(&jobs, 1).await;

    assert!(matches!(
        first,
        ListingSourceListingJobRound::Batch(ref batch) if batch.listing_source_id == long
    ));
    assert!(matches!(
        second,
        ListingSourceListingJobRound::Batch(ref batch) if batch.listing_source_id == short
    ));
    assert_eq!("WITHDRAWN", lifecycle(&pool, only).await);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_postpone_only_the_job_whose_batch_fails_and_record_the_failure() {
    let pool = get_postgres_client().await;
    let failing = seed_source(&pool).await;
    let blocked = seed_listing(&pool, failing, "blocked").await;
    let healthy = seed_source(&pool).await;
    let listing = seed_listing(&pool, healthy, "listing").await;
    // Recording the failing source's withdrawn listing fails, which fails its whole batch.
    for statement in [
        "CREATE TABLE refused_record_sources (listing_source_id uuid PRIMARY KEY)",
        "CREATE FUNCTION refuse_record() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
             IF EXISTS (SELECT 1 FROM refused_record_sources r \
                        WHERE r.listing_source_id = NEW.listing_source_id) THEN \
                 RAISE EXCEPTION 'record refused'; \
             END IF; \
             RETURN NEW; \
         END $$",
        "CREATE TRIGGER refuse_record BEFORE INSERT ON listing_source_withdrawn_listings \
         FOR EACH ROW EXECUTE FUNCTION refuse_record()",
    ] {
        sqlx::query(statement)
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("prepare refused record: {error}"));
    }
    sqlx::query("INSERT INTO refused_record_sources VALUES ($1)")
        .bind(failing.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("refuse records of the failing source: {error}"));
    let jobs = job(&pool);
    change_lifecycle(&pool, failing, withdraw()).await;
    change_lifecycle(&pool, healthy, withdraw()).await;

    let failed = jobs.execute(10).await;
    let next = run(&jobs, 10).await;

    assert!(matches!(
        failed,
        Err(RunListingSourceListingJobError::BatchFailed {
            listing_source_id,
            record: ListingSourceListingJobFailureRecord::Recorded { failed_attempts: 1 },
            ..
        }) if listing_source_id == failing
    ));
    assert!(matches!(
        next,
        ListingSourceListingJobRound::Batch(ref batch)
            if batch.listing_source_id == healthy && batch.completed
    ));
    assert_eq!("ACTIVE", lifecycle(&pool, blocked).await);
    assert_eq!("WITHDRAWN", lifecycle(&pool, listing).await);
    assert_eq!(ListingSourceListingJobRound::Idle, run(&jobs, 10).await);
    let (failed_attempts, class, postponed): (i32, Option<String>, bool) = sqlx::query_as(
        "SELECT failed_attempts, last_failure_class, scheduled > now() \
         FROM listing_source_listing_jobs WHERE listing_source_id = $1",
    )
    .bind(failing.into_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("read failed job: {error}"));
    assert_eq!(
        (1, Some("store_unavailable".to_owned()), true),
        (failed_attempts, class, postponed)
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_not_record_a_failure_on_a_job_restarted_since_its_batch_was_claimed() {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    seed_listing(&pool, source, "listing").await;
    change_lifecycle(&pool, source, withdraw()).await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let store = SqlxListingSourceListingJobStoreFactory::new();
    let claimed = {
        let mut batch = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin batch: {error}"));
        store
            .in_transaction(&mut batch)
            .claim_next()
            .await
            .unwrap_or_else(|error| panic!("claim job: {error:?}"))
            .unwrap_or_else(|| panic!("a due job"))
    };
    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;

    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin failure record: {error}"));
    let recorded = store
        .in_transaction(&mut tx)
        .record_failure(&claimed, "store_unavailable")
        .await
        .unwrap_or_else(|error| panic!("record failure: {error:?}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit failure record: {error}"));

    assert_eq!(None, recorded);
    let failed_attempts: i32 = sqlx::query_scalar(
        "SELECT failed_attempts FROM listing_source_listing_jobs WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("read job: {error}"));
    assert_eq!(0, failed_attempts);
}

/// Raw capture drops an observation equal to its stream's last input (see the raw capture writer
/// tests), so a cleared input makes the next repeated observation count.
#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_reopen_raw_capture_on_reinstatement_except_for_listings_withdrawn_for_another_reason()
 {
    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let restored = seed_listing(&pool, source, "restored").await;
    let withdrawn_before = seed_listing(&pool, source, "withdrawn-before").await;
    admin_withdraw(&pool, withdrawn_before).await;
    let restored_stream = seed_raw_stream(&pool, source, Some((restored, "restored"))).await;
    let withdrawn_before_stream =
        seed_raw_stream(&pool, source, Some((withdrawn_before, "withdrawn-before"))).await;
    let unbound_stream = seed_raw_stream(&pool, source, None).await;
    let jobs = job(&pool);
    change_lifecycle(&pool, source, withdraw()).await;
    while run(&jobs, 10).await != ListingSourceListingJobRound::Idle {}
    assert_eq!(
        Some(vec![7_u8; 32]),
        latest_input(&pool, restored_stream).await
    );

    change_lifecycle(&pool, source, ListingSourceLifecycleChange::Reinstate).await;

    assert_eq!(None, latest_input(&pool, restored_stream).await);
    assert_eq!(None, latest_input(&pool, unbound_stream).await);
    assert_eq!(
        Some(vec![7_u8; 32]),
        latest_input(&pool, withdrawn_before_stream).await
    );
}

/// A crawled raw stream whose last captured input is `[7; 32]`, bound to the listing if given.
async fn seed_raw_stream(
    pool: &sqlx::PgPool,
    source: ListingSourceId,
    listing: Option<(ProductListingId, &str)>,
) -> uuid::Uuid {
    let stream = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO product_listing_raw_streams (product_listing_raw_stream_id, \
             listing_source_id, ingestion_method, source_record_key, source_record_key_sha256, \
             latest_revision, latest_input_sha256) \
         VALUES ($1, $2, 'WEB_CRAWL', $3, $4, 1, $5)",
    )
    .bind(stream)
    .bind(source.into_uuid())
    .bind(format!("https://source.example.test/{stream}"))
    .bind(stream.as_bytes().repeat(2))
    .bind(vec![7_u8; 32])
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert raw stream: {error}"));
    if let Some((listing, key)) = listing {
        sqlx::query(
            "INSERT INTO product_listing_raw_normalization_heads (product_listing_raw_stream_id, \
                 last_processed_revision, product_listing_id, source_listing_id) \
             VALUES ($1, 1, $2, $3)",
        )
        .bind(stream)
        .bind(listing.into_uuid())
        .bind(key)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("bind raw stream: {error}"));
    }
    stream
}

async fn latest_input(pool: &sqlx::PgPool, stream: uuid::Uuid) -> Option<Vec<u8>> {
    sqlx::query_scalar(
        "SELECT latest_input_sha256 FROM product_listing_raw_streams \
         WHERE product_listing_raw_stream_id = $1",
    )
    .bind(stream)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read raw stream: {error}"))
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_make_a_withdrawal_wait_for_an_ingestion_write_that_read_the_source_active() {
    use product_listing_postgres::SqlxListingSourceLifecycleGuardFactory;
    use std::time::Duration;

    let pool = get_postgres_client().await;
    let source = seed_source(&pool).await;
    let mut ingestion = SqlxUnitOfWork::new(pool.clone())
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin ingestion: {error}"));
    assert_eq!(
        Some(listing_source_core::ListingSourceLifecycle::Active),
        SqlxListingSourceLifecycleGuardFactory::new()
            .in_transaction(&mut ingestion)
            .lock_lifecycle(source)
            .await
            .unwrap_or_else(|error| panic!("lock lifecycle: {error}"))
    );

    let withdrawal = tokio::spawn({
        let pool = pool.clone();
        async move { change_lifecycle(&pool, source, withdraw()).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !withdrawal.is_finished(),
        "the withdrawal waits for the ingestion write"
    );

    ingestion
        .commit()
        .await
        .unwrap_or_else(|error| panic!("commit ingestion: {error}"));
    tokio::time::timeout(Duration::from_secs(10), withdrawal)
        .await
        .unwrap_or_else(|_| panic!("the withdrawal proceeds once the write committed"))
        .unwrap_or_else(|error| panic!("withdrawal task: {error}"));
}
