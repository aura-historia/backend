//! The background job that brings a ListingSource's listings in line with its lifecycle
//! (`docs/listing-sources.md`). Each call runs one bounded batch of the longest-waiting job in
//! one transaction: the listing writes, the record of withdrawn listings and the job's progress
//! commit together, so a batch interrupted by a restart leaves nothing half done and the next
//! call continues from the last committed listing.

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

/// What one call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListingSourceListingJobRound {
    /// No job was waiting.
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

#[derive(Debug, thiserror::Error)]
pub enum RunListingSourceListingJobError {
    #[error("batch size must be between 1 and {MAX_LISTING_SOURCE_LISTING_JOB_BATCH}")]
    InvalidBatchSize,
    #[error("listing source listing job store failed")]
    Store(#[from] ListingSourceListingJobStoreError),
    /// Another writer changed a listing during the batch; the next call repeats the batch.
    #[error("a listing changed concurrently")]
    ConcurrencyConflict,
    #[error("temporary listing source listing job failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted product listing")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal listing source listing job failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin listing source listing job transaction")]
    BeginTransactionFailed(#[source] BoxError),
    #[error("failed to commit listing source listing job transaction")]
    CommitTransactionFailed(#[source] BoxError),
}

#[async_trait::async_trait]
pub trait RunListingSourceListingJobUseCase: Send + Sync {
    /// Runs one batch of at most `batch_size` listings of the longest-waiting job.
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
        let mut tx = self.unit_of_work.begin().await.map_err(|source| {
            RunListingSourceListingJobError::BeginTransactionFailed(box_error(source))
        })?;
        let Some(job) = self.jobs.in_transaction(&mut tx).claim_next().await? else {
            tx.commit().await.map_err(|source| {
                RunListingSourceListingJobError::CommitTransactionFailed(box_error(source))
            })?;
            return Ok(ListingSourceListingJobRound::Idle);
        };
        let batch = match job.lifecycle {
            ListingSourceLifecycle::Withdrawn => {
                self.withdraw_batch(&mut tx, &job, batch_size).await?
            }
            ListingSourceLifecycle::Active => self.restore_batch(&mut tx, &job, batch_size).await?,
        };
        self.jobs
            .in_transaction(&mut tx)
            .checkpoint(
                job.listing_source_id,
                ListingSourceListingJobProgress {
                    after: batch.last.or(job.progress.after),
                    total: Some(batch.total),
                    processed: batch.processed,
                },
                batch.completed,
            )
            .await?;
        tx.commit().await.map_err(|source| {
            RunListingSourceListingJobError::CommitTransactionFailed(box_error(source))
        })?;
        let batch = ListingSourceListingJobBatch {
            listing_source_id: job.listing_source_id,
            lifecycle: job.lifecycle,
            visited: batch.visited,
            changed: batch.changed,
            processed: batch.processed,
            total: batch.total,
            completed: batch.completed,
        };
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
}

/// One batch's effect on the job before it is checkpointed.
struct BatchOutcome {
    last: Option<ProductListingId>,
    visited: usize,
    changed: usize,
    processed: u64,
    total: u64,
    completed: bool,
}

impl BatchOutcome {
    fn new(job: &ClaimedListingSourceListingJob, total: u64, visited: &[ProductListingId]) -> Self {
        Self {
            last: visited.last().copied(),
            visited: visited.len(),
            changed: 0,
            processed: job.progress.processed + visited.len() as u64,
            total,
            completed: false,
        }
    }
}

impl<U, J, R, E> RunListingSourceListingJobHandler<U, J, R, E>
where
    U: UnitOfWork,
    J: ListingSourceListingJobStoreFactory<U::Tx>,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
{
    /// Withdraws the next active listings of a withdrawn source through the ordinary withdraw
    /// change and records each with the version it left the listing at.
    async fn withdraw_batch(
        &self,
        tx: &mut U::Tx,
        job: &ClaimedListingSourceListingJob,
        batch_size: u16,
    ) -> Result<BatchOutcome, RunListingSourceListingJobError> {
        let source = job.listing_source_id;
        let total = match job.progress.total {
            Some(total) => total,
            None => {
                self.jobs
                    .in_transaction(tx)
                    .count_active_listings(source)
                    .await?
            }
        };
        let listings = self
            .jobs
            .in_transaction(tx)
            .active_listings_after(source, job.progress.after, batch_size)
            .await?;
        let mut outcome = BatchOutcome::new(job, total, &listings);
        outcome.completed = listings.len() < usize::from(batch_size);
        for product_listing_id in listings {
            let Some(loaded) = self
                .products
                .in_transaction(tx)
                .find_by_id(product_listing_id)
                .await?
                .filter(|loaded| loaded.value.listing_source_id() == source)
            else {
                continue;
            };
            let mut product = loaded.value;
            product.withdraw().map_err(invalid)?;
            let persisted = persist_product_listing_change(
                tx,
                &self.products,
                &self.events,
                &mut product,
                loaded.version,
            )
            .await?;
            if persisted.outcome.changed() {
                self.jobs
                    .in_transaction(tx)
                    .record_withdrawn(
                        source,
                        WithdrawnListingRecord {
                            product_listing_id,
                            withdrawn_version: persisted.version,
                        },
                    )
                    .await?;
                outcome.changed += 1;
            }
        }
        Ok(outcome)
    }

    /// Restores the next listings the source's withdrawal withdrew. A listing that changed since,
    /// such as one withdrawn again for another reason or taken down, is no longer at its
    /// recorded version and stays as it is. Every visited record is consumed.
    async fn restore_batch(
        &self,
        tx: &mut U::Tx,
        job: &ClaimedListingSourceListingJob,
        batch_size: u16,
    ) -> Result<BatchOutcome, RunListingSourceListingJobError> {
        let source = job.listing_source_id;
        let total = match job.progress.total {
            Some(total) => total,
            None => {
                self.jobs
                    .in_transaction(tx)
                    .count_withdrawn_records(source)
                    .await?
            }
        };
        let records = self
            .jobs
            .in_transaction(tx)
            .withdrawn_records_after(source, job.progress.after, batch_size)
            .await?;
        let visited = records
            .iter()
            .map(|record| record.product_listing_id)
            .collect::<Vec<_>>();
        let mut outcome = BatchOutcome::new(job, total, &visited);
        outcome.completed = records.len() < usize::from(batch_size);
        for record in records {
            let unchanged_since_withdrawal = self
                .products
                .in_transaction(tx)
                .find_by_id(record.product_listing_id)
                .await?
                .filter(|loaded| {
                    loaded.value.listing_source_id() == source
                        && loaded.value.lifecycle() == ListingLifecycle::Withdrawn
                        && loaded.version == record.withdrawn_version
                });
            if let Some(loaded) = unchanged_since_withdrawal {
                let mut product = loaded.value;
                product.restore().map_err(invalid)?;
                persist_product_listing_change(
                    tx,
                    &self.products,
                    &self.events,
                    &mut product,
                    loaded.version,
                )
                .await?;
                outcome.changed += 1;
            }
            self.jobs
                .in_transaction(tx)
                .forget_withdrawn(source, record.product_listing_id)
                .await?;
        }
        Ok(outcome)
    }
}

fn invalid(
    error: impl std::error::Error + Send + Sync + 'static,
) -> RunListingSourceListingJobError {
    RunListingSourceListingJobError::InvalidPersistedState {
        source: box_error(error),
    }
}

impl From<ProductListingRepositoryError> for RunListingSourceListingJobError {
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

impl From<PersistProductListingChangeError> for RunListingSourceListingJobError {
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
