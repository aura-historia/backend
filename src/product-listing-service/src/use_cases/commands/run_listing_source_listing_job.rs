//! The background job that brings a ListingSource's listings in line with its lifecycle
//! (`docs/listing-sources.md`). Each call runs one bounded batch of the longest-waiting due job
//! in one transaction: the listing writes, the record of withdrawn listings and the job's
//! progress commit together, so a batch interrupted by a restart leaves nothing half done and the
//! next call continues from the last committed listing. Every batch moves its job behind the
//! other due jobs, and a failed batch postpones only its own job.

use super::product_listing_change::{
    PersistProductListingChangeError, persist_product_listing_change,
};
use crate::ports::{
    ClaimedListingSourceListingJob, ListingSourceListingJobProgress, ListingSourceListingJobStore,
    ListingSourceListingJobStoreError, ListingSourceListingJobStoreFactory,
    ProductListingEventAppendError, ProductListingEventAppenderFactory, ProductListingRepository,
    ProductListingRepositoryError, ProductListingRepositoryFactory, WithdrawnListingRecord,
};
use application::{
    error::{BoxError, box_error},
    transaction::{Transaction, UnitOfWork},
};
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use product_listing_core::{
    listing_lifecycle::ListingLifecycle, product_listing_id::ProductListingId,
};

/// The most listings one batch visits.
pub const MAX_LISTING_SOURCE_LISTING_JOB_BATCH: u16 = 500;

/// How often a withdrawal reads a listing again after another writer changed it first.
const WITHDRAW_ATTEMPTS: usize = 3;

/// What one call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListingSourceListingJobRound {
    /// No job was due.
    Idle,
    Batch(ListingSourceListingJobBatch),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingSourceListingJobBatch {
    pub listing_source_id: ListingSourceId,
    /// `Withdrawn` withdrew listings, `Active` restored them.
    pub lifecycle: ListingSourceLifecycle,
    pub visited: usize,
    pub changed: usize,
    pub processed: u64,
    pub total: u64,
    pub completed: bool,
}

/// Why a claimed job's batch failed; it committed nothing.
#[derive(Debug, thiserror::Error)]
pub enum ListingSourceListingBatchError {
    #[error("listing source listing job store failed")]
    Store(#[source] ListingSourceListingJobStoreError),
    /// Other writers kept changing a listing the batch withdraws.
    #[error("a listing changed concurrently")]
    ConcurrencyConflict,
    #[error("temporary product listing persistence failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted product listing")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal product listing failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("failed to commit listing source listing job batch")]
    CommitTransactionFailed(#[source] BoxError),
}

impl ListingSourceListingBatchError {
    /// Bounded class recorded on the job and logged; never error text.
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Store(ListingSourceListingJobStoreError::TemporarilyUnavailable { .. }) => {
                "store_unavailable"
            }
            Self::Store(ListingSourceListingJobStoreError::InvalidPersistedState { .. }) => {
                "store_invalid_state"
            }
            Self::ConcurrencyConflict => "concurrency_conflict",
            Self::TemporarilyUnavailable { .. } => "temporarily_unavailable",
            Self::InvalidPersistedState { .. } => "invalid_persisted_state",
            Self::Internal { .. } => "internal",
            Self::CommitTransactionFailed(_) => "commit_failed",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunListingSourceListingJobError {
    #[error("batch size must be between 1 and {MAX_LISTING_SOURCE_LISTING_JOB_BATCH}")]
    InvalidBatchSize,
    #[error("no listing source listing job could be claimed")]
    Claim(#[source] ListingSourceListingJobStoreError),
    /// The job's batch failed; `record` says what became of recording the failure.
    #[error("listing source listing job batch failed")]
    BatchFailed {
        listing_source_id: ListingSourceId,
        record: ListingSourceListingJobFailureRecord,
        #[source]
        source: ListingSourceListingBatchError,
    },
    #[error("failed to begin listing source listing job transaction")]
    BeginTransactionFailed(#[source] BoxError),
    #[error("failed to commit listing source listing job transaction")]
    CommitTransactionFailed(#[source] BoxError),
}

/// What became of recording a failed batch on its job.
#[derive(Debug)]
pub enum ListingSourceListingJobFailureRecord {
    /// The job is postponed; `failed_attempts` counts its failed batches in a row.
    Recorded { failed_attempts: u32 },
    /// The job moved on since its batch was claimed (another batch, a restart or its end), so
    /// nothing was recorded.
    Superseded,
    /// The failure could not be recorded, so the job stays due; the error's class says why.
    Unrecorded(ListingSourceListingBatchError),
}

#[async_trait::async_trait]
pub trait RunListingSourceListingJobUseCase: Send + Sync {
    /// Runs one batch of at most `batch_size` listings of the longest-waiting due job.
    async fn execute(
        &self,
        batch_size: u16,
    ) -> Result<ListingSourceListingJobRound, RunListingSourceListingJobError>;
}

pub struct RunListingSourceListingJobHandler<U, J, R, E> {
    unit_of_work: U,
    jobs: J,
    products: R,
    events: E,
}

impl<U, J, R, E> RunListingSourceListingJobHandler<U, J, R, E> {
    pub fn new(unit_of_work: U, jobs: J, products: R, events: E) -> Self {
        Self {
            unit_of_work,
            jobs,
            products,
            events,
        }
    }
}

#[async_trait::async_trait]
impl<U, J, R, E> RunListingSourceListingJobUseCase for RunListingSourceListingJobHandler<U, J, R, E>
where
    U: UnitOfWork,
    J: ListingSourceListingJobStoreFactory<U::Tx>,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
{
    async fn execute(
        &self,
        batch_size: u16,
    ) -> Result<ListingSourceListingJobRound, RunListingSourceListingJobError> {
        if !(1..=MAX_LISTING_SOURCE_LISTING_JOB_BATCH).contains(&batch_size) {
            return Err(RunListingSourceListingJobError::InvalidBatchSize);
        }
        let mut tx = self.begin().await?;
        let Some(job) = self
            .jobs
            .in_transaction(&mut tx)
            .claim_next()
            .await
            .map_err(RunListingSourceListingJobError::Claim)?
        else {
            tx.commit().await.map_err(|source| {
                RunListingSourceListingJobError::CommitTransactionFailed(box_error(source))
            })?;
            return Ok(ListingSourceListingJobRound::Idle);
        };
        match self.run_batch(tx, &job, batch_size).await {
            Ok(batch) => {
                tracing::info!(
                    event = "listing_source.listing_job.batch",
                    listing_source_id = %batch.listing_source_id,
                    lifecycle = batch.lifecycle.as_str(),
                    visited = batch.visited,
                    changed = batch.changed,
                    processed = batch.processed,
                    total = batch.total,
                    completed = batch.completed,
                );
                Ok(ListingSourceListingJobRound::Batch(batch))
            }
            Err(source) => Err(RunListingSourceListingJobError::BatchFailed {
                listing_source_id: job.listing_source_id,
                record: self.record_failure(&job, source.class()).await,
                source,
            }),
        }
    }
}

/// One batch's effect on the job before it is checkpointed.
struct BatchOutcome {
    last: Option<ProductListingId>,
    visited: usize,
    changed: usize,
    total: u64,
    completed: bool,
}

impl<U, J, R, E> RunListingSourceListingJobHandler<U, J, R, E>
where
    U: UnitOfWork,
    J: ListingSourceListingJobStoreFactory<U::Tx>,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
{
    async fn begin(&self) -> Result<U::Tx, RunListingSourceListingJobError> {
        self.unit_of_work.begin().await.map_err(|source| {
            RunListingSourceListingJobError::BeginTransactionFailed(box_error(source))
        })
    }

    /// Applies the claimed job's next batch and checkpoints it in the claiming transaction.
    async fn run_batch(
        &self,
        mut tx: U::Tx,
        job: &ClaimedListingSourceListingJob,
        batch_size: u16,
    ) -> Result<ListingSourceListingJobBatch, ListingSourceListingBatchError> {
        let batch = match job.lifecycle {
            ListingSourceLifecycle::Withdrawn => {
                self.withdraw_batch(&mut tx, job, batch_size).await?
            }
            ListingSourceLifecycle::Active => self.restore_batch(&mut tx, job, batch_size).await?,
        };
        let progress = ListingSourceListingJobProgress {
            after: batch.last.or(job.progress.after),
            total: Some(batch.total),
            processed: job.progress.processed + batch.visited as u64,
            changed: job.progress.changed + batch.changed as u64,
        };
        self.jobs
            .in_transaction(&mut tx)
            .checkpoint(job.listing_source_id, progress, batch.completed)
            .await
            .map_err(ListingSourceListingBatchError::Store)?;
        tx.commit().await.map_err(|source| {
            ListingSourceListingBatchError::CommitTransactionFailed(box_error(source))
        })?;
        Ok(ListingSourceListingJobBatch {
            listing_source_id: job.listing_source_id,
            lifecycle: job.lifecycle,
            visited: batch.visited,
            changed: batch.changed,
            processed: progress.processed,
            total: batch.total,
            completed: batch.completed,
        })
    }

    /// Records the failed batch on its job in a transaction of its own, since the batch's
    /// transaction rolled back. A failure to record it leaves the job due; it is logged by the
    /// caller as unrecorded.
    async fn record_failure(
        &self,
        job: &ClaimedListingSourceListingJob,
        failure_class: &'static str,
    ) -> ListingSourceListingJobFailureRecord {
        let recorded = async {
            let mut tx = self.unit_of_work.begin().await.map_err(|source| {
                ListingSourceListingBatchError::TemporarilyUnavailable {
                    source: box_error(source),
                }
            })?;
            let failed_attempts = self
                .jobs
                .in_transaction(&mut tx)
                .record_failure(job, failure_class)
                .await
                .map_err(ListingSourceListingBatchError::Store)?;
            tx.commit().await.map_err(|source| {
                ListingSourceListingBatchError::CommitTransactionFailed(box_error(source))
            })?;
            Ok::<_, ListingSourceListingBatchError>(failed_attempts)
        };
        match recorded.await {
            Ok(Some(failed_attempts)) => {
                ListingSourceListingJobFailureRecord::Recorded { failed_attempts }
            }
            Ok(None) => ListingSourceListingJobFailureRecord::Superseded,
            Err(error) => ListingSourceListingJobFailureRecord::Unrecorded(error),
        }
    }

    /// Withdraws the next active listings of a withdrawn source through the ordinary withdraw
    /// change and records each with the version it left the listing at.
    async fn withdraw_batch(
        &self,
        tx: &mut U::Tx,
        job: &ClaimedListingSourceListingJob,
        batch_size: u16,
    ) -> Result<BatchOutcome, ListingSourceListingBatchError> {
        let source = job.listing_source_id;
        let (total, listings) = {
            let mut jobs = self.jobs.in_transaction(tx);
            let total = match job.progress.total {
                Some(total) => total,
                None => jobs.count_active_listings(source).await?,
            };
            let listings = jobs
                .active_listings_after(source, job.progress.after, batch_size)
                .await?;
            (total, listings)
        };
        let mut outcome = BatchOutcome {
            last: listings.last().copied(),
            visited: listings.len(),
            changed: 0,
            total,
            completed: listings.len() < usize::from(batch_size),
        };
        for product_listing_id in listings {
            if let Some(record) = self
                .withdraw_listing(tx, source, product_listing_id)
                .await?
            {
                self.jobs
                    .in_transaction(tx)
                    .record_withdrawn(source, record)
                    .await?;
                outcome.changed += 1;
            }
        }
        Ok(outcome)
    }

    /// Withdraws one listing of `source` and returns its record with the version that left it
    /// at, or `None` when it no longer needs withdrawing. A listing another writer changed first
    /// is read again.
    async fn withdraw_listing(
        &self,
        tx: &mut U::Tx,
        source: ListingSourceId,
        product_listing_id: ProductListingId,
    ) -> Result<Option<WithdrawnListingRecord>, ListingSourceListingBatchError> {
        for _ in 0..WITHDRAW_ATTEMPTS {
            let Some(loaded) = self
                .products
                .in_transaction(tx)
                .find_by_id(product_listing_id)
                .await?
                .filter(|loaded| loaded.value.listing_source_id() == source)
            else {
                return Ok(None);
            };
            let mut product = loaded.value;
            product.withdraw().map_err(invalid)?;
            match persist_product_listing_change(
                tx,
                &self.products,
                &self.events,
                &mut product,
                loaded.version,
            )
            .await
            {
                Ok(persisted) => {
                    return Ok(persisted
                        .outcome
                        .changed()
                        .then_some(WithdrawnListingRecord {
                            product_listing_id,
                            withdrawn_version: persisted.version,
                        }));
                }
                Err(PersistProductListingChangeError::Repository(
                    ProductListingRepositoryError::ConcurrencyConflict,
                )) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(ListingSourceListingBatchError::ConcurrencyConflict)
    }

    /// Restores the next listings the source's withdrawal withdrew. A listing that changed since,
    /// such as one taken down, is no longer at its recorded version, and one withdrawn again is
    /// no longer recorded; both stay as they are, as does one another writer changes while the
    /// batch restores it. Every visited record is consumed.
    async fn restore_batch(
        &self,
        tx: &mut U::Tx,
        job: &ClaimedListingSourceListingJob,
        batch_size: u16,
    ) -> Result<BatchOutcome, ListingSourceListingBatchError> {
        let source = job.listing_source_id;
        let (total, records) = {
            let mut jobs = self.jobs.in_transaction(tx);
            let total = match job.progress.total {
                Some(total) => total,
                None => jobs.count_withdrawn_records(source).await?,
            };
            let records = jobs
                .withdrawn_records_after(source, job.progress.after, batch_size)
                .await?;
            (total, records)
        };
        let mut outcome = BatchOutcome {
            last: records.last().map(|record| record.product_listing_id),
            visited: records.len(),
            changed: 0,
            total,
            completed: records.len() < usize::from(batch_size),
        };
        for record in records {
            // Consuming the record first serializes the restore with a repeated withdrawal,
            // which removes the record and so keeps the listing withdrawn.
            let consumed = self
                .jobs
                .in_transaction(tx)
                .forget_withdrawn(source, record.product_listing_id)
                .await?;
            if consumed && self.restore_listing(tx, source, record).await? {
                outcome.changed += 1;
            }
        }
        Ok(outcome)
    }

    /// Restores one recorded listing while it is still as the withdrawal left it; `false` when
    /// it changed since.
    async fn restore_listing(
        &self,
        tx: &mut U::Tx,
        source: ListingSourceId,
        record: WithdrawnListingRecord,
    ) -> Result<bool, ListingSourceListingBatchError> {
        let Some(loaded) = self
            .products
            .in_transaction(tx)
            .find_by_id(record.product_listing_id)
            .await?
            // A takedown advances the version and drops the record; the explicit check keeps a
            // taken-down listing withdrawn should a record survive it all the same.
            .filter(|loaded| {
                loaded.value.listing_source_id() == source
                    && loaded.value.lifecycle() == ListingLifecycle::Withdrawn
                    && loaded.value.takedown().is_none()
                    && loaded.version == record.withdrawn_version
            })
        else {
            return Ok(false);
        };
        let mut product = loaded.value;
        product.restore().map_err(invalid)?;
        match persist_product_listing_change(
            tx,
            &self.products,
            &self.events,
            &mut product,
            loaded.version,
        )
        .await
        {
            Ok(persisted) => Ok(persisted.outcome.changed()),
            // The conflicting write changed the listing after the withdrawal, so it stays.
            Err(PersistProductListingChangeError::Repository(
                ProductListingRepositoryError::ConcurrencyConflict,
            )) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

fn invalid(
    error: impl std::error::Error + Send + Sync + 'static,
) -> ListingSourceListingBatchError {
    ListingSourceListingBatchError::InvalidPersistedState {
        source: box_error(error),
    }
}

impl From<ListingSourceListingJobStoreError> for ListingSourceListingBatchError {
    fn from(error: ListingSourceListingJobStoreError) -> Self {
        Self::Store(error)
    }
}

impl From<ProductListingRepositoryError> for ListingSourceListingBatchError {
    fn from(error: ProductListingRepositoryError) -> Self {
        match error {
            ProductListingRepositoryError::ConcurrencyConflict => Self::ConcurrencyConflict,
            ProductListingRepositoryError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ProductListingRepositoryError::QueryFailed { source } => Self::Internal { source },
            error => Self::InvalidPersistedState {
                source: box_error(error),
            },
        }
    }
}

impl From<PersistProductListingChangeError> for ListingSourceListingBatchError {
    fn from(error: PersistProductListingChangeError) -> Self {
        match error {
            PersistProductListingChangeError::Repository(error) => Self::from(error),
            PersistProductListingChangeError::Event(
                ProductListingEventAppendError::TemporarilyUnavailable { source },
            ) => Self::TemporarilyUnavailable { source },
            PersistProductListingChangeError::Event(error) => Self::Internal {
                source: box_error(error),
            },
        }
    }
}
