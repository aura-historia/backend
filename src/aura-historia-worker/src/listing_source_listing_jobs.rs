//! Listing source listing jobs (`docs/listing-sources.md`): after a ListingSource is withdrawn or
//! reinstated, its listings are withdrawn or restored here in bounded batches. It runs in every
//! worker that consumes `product-listing-ingestion`, the scope that writes listings.
//!
//! Batches are paced: each withdrawal or restore projects a listing, and a burst of them churns
//! the search index's vector cache. A failed batch commits nothing; the next round repeats it.

use platform_postgres::SqlxUnitOfWork;
use product_listing_postgres::{
    SqlxListingSourceListingJobStoreFactory, SqlxProductListingEventAppenderFactory,
    SqlxProductListingRepositoryFactory,
};
use product_listing_service::use_cases::{
    ListingSourceListingJobRound, RunListingSourceListingJobError,
    RunListingSourceListingJobHandler, RunListingSourceListingJobUseCase,
};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// The listings one batch visits.
pub const BATCH_SIZE: u16 = 100;
/// The pause after a batch before the next one, which bounds a job to about 20 listings a second.
pub const PACE: Duration = Duration::from_secs(5);
/// How often an idle worker looks for a newly scheduled job, and how long it waits after a failed
/// batch.
pub const IDLE_INTERVAL: Duration = Duration::from_secs(30);

pub fn compose(pool: &PgPool) -> Arc<dyn RunListingSourceListingJobUseCase> {
    Arc::new(RunListingSourceListingJobHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxListingSourceListingJobStoreFactory::new(),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
    ))
}

/// Runs batches until `shutdown`: the next one after [`PACE`] while a job has work, otherwise
/// after [`IDLE_INTERVAL`].
pub async fn run(
    use_case: Arc<dyn RunListingSourceListingJobUseCase>,
    pace: Duration,
    idle_interval: Duration,
    shutdown: CancellationToken,
) {
    while !shutdown.is_cancelled() {
        let round = tokio::select! {
            () = shutdown.cancelled() => return,
            round = use_case.execute(BATCH_SIZE) => round,
        };
        let pause = match round {
            Ok(ListingSourceListingJobRound::Batch(_)) => pace,
            Ok(ListingSourceListingJobRound::Idle) => idle_interval,
            Err(error) => {
                log_failed_batch(&error);
                idle_interval
            }
        };
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(pause) => {}
        }
    }
}

/// Logs the failure's class; the error chain itself is never logged.
fn log_failed_batch(error: &RunListingSourceListingJobError) {
    let class = match error {
        RunListingSourceListingJobError::InvalidBatchSize => "invalid_batch_size",
        RunListingSourceListingJobError::Store(_) => "store",
        RunListingSourceListingJobError::ConcurrencyConflict => "concurrency_conflict",
        RunListingSourceListingJobError::TemporarilyUnavailable { .. } => "temporarily_unavailable",
        RunListingSourceListingJobError::InvalidPersistedState { .. } => "invalid_persisted_state",
        RunListingSourceListingJobError::Internal { .. } => "internal",
        RunListingSourceListingJobError::BeginTransactionFailed(_)
        | RunListingSourceListingJobError::CommitTransactionFailed(_) => "transaction",
    };
    tracing::warn!(
        event = "listing_source.listing_job.batch_failed",
        error_class = class,
        "Listing source listing job batch failed; the next round repeats it"
    );
}
