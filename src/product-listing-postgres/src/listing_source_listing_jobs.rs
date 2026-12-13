//! The listing source listing jobs (`listing_source_listing_jobs`): their scheduling with a
//! lifecycle change, their batches and the record of listings a source withdrawal withdrew
//! (`listing_source_withdrawn_listings`), and the lifecycle guard ingestion holds on a
//! ListingSource.
//!
//! A source row is always locked before its job row, in the order the lifecycle commands lock
//! them, so a batch and a command never wait for each other in a cycle. The shared lock is a
//! key-share lock: it blocks the commands' exclusive lock, but neither ordinary source edits nor
//! the other ingestion transactions that hold it too.

use application::error::box_error;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use listing_source_service::ports::{
    ListingSourceListingJobError, ListingSourceListingJobs, ListingSourceListingJobsFactory,
};
use platform_postgres::SqlxTransaction;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_service::ports::{
    ClaimedListingSourceListingJob, ListingSourceLifecycleGuard, ListingSourceLifecycleGuardError,
    ListingSourceLifecycleGuardFactory, ListingSourceListingJobProgress,
    ListingSourceListingJobStore, ListingSourceListingJobStoreError,
    ListingSourceListingJobStoreFactory, ProductListingStorageVersion, WithdrawnListingRecord,
};
use sqlx::PgConnection;

pub(crate) const LOCK_SOURCE_LIFECYCLE: &str =
    "SELECT lifecycle FROM listing_sources WHERE listing_source_id = $1 FOR KEY SHARE";

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxListingSourceLifecycleGuardFactory;

impl SqlxListingSourceLifecycleGuardFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ListingSourceLifecycleGuardFactory<SqlxTransaction>
    for SqlxListingSourceLifecycleGuardFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceLifecycleGuard + 'tx {
        SqlxListingSourceLifecycleGuard {
            connection: tx.connection(),
        }
    }
}

struct SqlxListingSourceLifecycleGuard<'tx> {
    connection: &'tx mut PgConnection,
}

#[async_trait::async_trait]
impl ListingSourceLifecycleGuard for SqlxListingSourceLifecycleGuard<'_> {
    async fn lock_lifecycle(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<Option<ListingSourceLifecycle>, ListingSourceLifecycleGuardError> {
        sqlx::query_scalar::<_, String>(LOCK_SOURCE_LIFECYCLE)
            .bind(listing_source_id.into_uuid())
            .fetch_optional(&mut *self.connection)
            .await
            .map_err(|source| ListingSourceLifecycleGuardError::LockFailed {
                source: box_error(source),
            })?
            .map(|code| {
                ListingSourceLifecycle::from_code(&code)
                    .ok_or(ListingSourceLifecycleGuardError::InvalidLifecyclePersisted)
            })
            .transpose()
    }
}

/// Schedules a source's listing job with its lifecycle change, implementing ListingSource
/// service's port: the job and the raw capture it reopens are ProductListing storage.
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxListingSourceListingJobsFactory;

impl SqlxListingSourceListingJobsFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ListingSourceListingJobsFactory<SqlxTransaction> for SqlxListingSourceListingJobsFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceListingJobs + 'tx {
        SqlxListingSourceListingJobs {
            connection: tx.connection(),
        }
    }
}

struct SqlxListingSourceListingJobs<'tx> {
    connection: &'tx mut PgConnection,
}

#[async_trait::async_trait]
impl ListingSourceListingJobs for SqlxListingSourceListingJobs<'_> {
    async fn schedule(
        &mut self,
        listing_source_id: ListingSourceId,
        lifecycle: ListingSourceLifecycle,
    ) -> Result<(), ListingSourceListingJobError> {
        let unavailable =
            |error: sqlx::Error| ListingSourceListingJobError::TemporarilyUnavailable {
                source: box_error(error),
            };
        sqlx::query(
            "INSERT INTO listing_source_listing_jobs (listing_source_id, scheduled) \
             VALUES ($1, clock_timestamp()) \
             ON CONFLICT (listing_source_id) DO UPDATE SET \
                 scheduled = EXCLUDED.scheduled, after_product_listing_id = NULL, \
                 total = NULL, processed = 0, changed = 0, failed_attempts = 0, \
                 last_failure_class = NULL, completed = NULL",
        )
        .bind(listing_source_id.into_uuid())
        .execute(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        if lifecycle == ListingSourceLifecycle::Active {
            // Raw capture drops an observation equal to its stream's last one. The last one may
            // never have been applied (it was refused while withdrawn), and the reinstated
            // listings start without availability, so the next observation must count again.
            // A listing withdrawn for another reason keeps its stream's last observation, so an
            // unchanged page does not bring it back.
            sqlx::query(
                "UPDATE product_listing_raw_streams stream SET latest_input_sha256 = NULL \
                 WHERE stream.listing_source_id = $1 AND stream.latest_input_sha256 IS NOT NULL \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM product_listing_raw_normalization_heads head \
                       JOIN product_listings listing \
                         ON listing.product_listing_id = head.product_listing_id \
                       WHERE head.product_listing_raw_stream_id = \
                             stream.product_listing_raw_stream_id \
                         AND listing.lifecycle = 'WITHDRAWN' \
                         AND NOT EXISTS ( \
                             SELECT 1 FROM listing_source_withdrawn_listings record \
                             WHERE record.listing_source_id = stream.listing_source_id \
                               AND record.product_listing_id = listing.product_listing_id))",
            )
            .bind(listing_source_id.into_uuid())
            .execute(&mut *self.connection)
            .await
            .map_err(unavailable)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxListingSourceListingJobStoreFactory;

impl SqlxListingSourceListingJobStoreFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ListingSourceListingJobStoreFactory<SqlxTransaction>
    for SqlxListingSourceListingJobStoreFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceListingJobStore + 'tx {
        SqlxListingSourceListingJobStore {
            connection: tx.connection(),
        }
    }
}

struct SqlxListingSourceListingJobStore<'tx> {
    connection: &'tx mut PgConnection,
}

#[derive(sqlx::FromRow)]
struct JobRow {
    after_product_listing_id: Option<uuid::Uuid>,
    total: Option<i64>,
    processed: i64,
    changed: i64,
    scheduled: time::OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
enum JobRowError {
    #[error("invalid listing source lifecycle persisted")]
    Lifecycle,
    #[error("negative listing job count persisted")]
    Count(#[source] std::num::TryFromIntError),
}

#[async_trait::async_trait]
impl ListingSourceListingJobStore for SqlxListingSourceListingJobStore<'_> {
    async fn claim_next(
        &mut self,
    ) -> Result<Option<ClaimedListingSourceListingJob>, ListingSourceListingJobStoreError> {
        let Some(listing_source_id) = sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT listing_source_id FROM listing_source_listing_jobs \
             WHERE completed IS NULL AND scheduled <= clock_timestamp() \
             ORDER BY scheduled, listing_source_id LIMIT 1",
        )
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(unavailable)?
        else {
            return Ok(None);
        };
        // The source first, as the lifecycle commands lock it; a command in flight is waited for,
        // and its job row is then read as it committed.
        let Some(lifecycle) = sqlx::query_scalar::<_, String>(LOCK_SOURCE_LIFECYCLE)
            .bind(listing_source_id)
            .fetch_optional(&mut *self.connection)
            .await
            .map_err(unavailable)?
        else {
            return Ok(None);
        };
        let Some(row) = sqlx::query_as::<_, JobRow>(
            "SELECT after_product_listing_id, total, processed, changed, scheduled \
             FROM listing_source_listing_jobs \
             WHERE listing_source_id = $1 AND completed IS NULL FOR UPDATE SKIP LOCKED",
        )
        .bind(listing_source_id)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(unavailable)?
        else {
            return Ok(None);
        };
        Ok(Some(ClaimedListingSourceListingJob {
            listing_source_id: ListingSourceId::try_from(listing_source_id).map_err(invalid)?,
            lifecycle: ListingSourceLifecycle::from_code(&lifecycle)
                .ok_or_else(|| invalid(JobRowError::Lifecycle))?,
            progress: ListingSourceListingJobProgress {
                after: row
                    .after_product_listing_id
                    .map(ProductListingId::try_from)
                    .transpose()
                    .map_err(invalid)?,
                total: row
                    .total
                    .map(|total| u64::try_from(total).map_err(JobRowError::Count))
                    .transpose()
                    .map_err(invalid)?,
                processed: u64::try_from(row.processed)
                    .map_err(JobRowError::Count)
                    .map_err(invalid)?,
                changed: u64::try_from(row.changed)
                    .map_err(JobRowError::Count)
                    .map_err(invalid)?,
            },
            scheduled: row.scheduled,
        }))
    }

    async fn count_active_listings(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<u64, ListingSourceListingJobStoreError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM product_listings \
             WHERE listing_source_id = $1 AND lifecycle = 'ACTIVE'",
        )
        .bind(listing_source_id.into_uuid())
        .fetch_one(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        u64::try_from(count).map_err(invalid)
    }

    async fn active_listings_after(
        &mut self,
        listing_source_id: ListingSourceId,
        after: Option<ProductListingId>,
        limit: u16,
    ) -> Result<Vec<ProductListingId>, ListingSourceListingJobStoreError> {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT product_listing_id FROM product_listings \
             WHERE listing_source_id = $1 AND lifecycle = 'ACTIVE' \
               AND ($2::uuid IS NULL OR product_listing_id > $2) \
             ORDER BY product_listing_id LIMIT $3",
        )
        .bind(listing_source_id.into_uuid())
        .bind(after.map(ProductListingId::into_uuid))
        .bind(i64::from(limit))
        .fetch_all(&mut *self.connection)
        .await
        .map_err(unavailable)?
        .into_iter()
        .map(|id| ProductListingId::try_from(id).map_err(invalid))
        .collect()
    }

    async fn record_withdrawn(
        &mut self,
        listing_source_id: ListingSourceId,
        record: WithdrawnListingRecord,
    ) -> Result<(), ListingSourceListingJobStoreError> {
        sqlx::query(
            "INSERT INTO listing_source_withdrawn_listings \
                 (listing_source_id, product_listing_id, withdrawn_version) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (listing_source_id, product_listing_id) \
             DO UPDATE SET withdrawn_version = EXCLUDED.withdrawn_version",
        )
        .bind(listing_source_id.into_uuid())
        .bind(record.product_listing_id.into_uuid())
        .bind(version(record.withdrawn_version)?)
        .execute(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    async fn count_withdrawn_records(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<u64, ListingSourceListingJobStoreError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM listing_source_withdrawn_listings WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.into_uuid())
        .fetch_one(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        u64::try_from(count).map_err(invalid)
    }

    async fn withdrawn_records_after(
        &mut self,
        listing_source_id: ListingSourceId,
        after: Option<ProductListingId>,
        limit: u16,
    ) -> Result<Vec<WithdrawnListingRecord>, ListingSourceListingJobStoreError> {
        sqlx::query_as::<_, (uuid::Uuid, i64)>(
            "SELECT product_listing_id, withdrawn_version FROM listing_source_withdrawn_listings \
             WHERE listing_source_id = $1 AND ($2::uuid IS NULL OR product_listing_id > $2) \
             ORDER BY product_listing_id LIMIT $3",
        )
        .bind(listing_source_id.into_uuid())
        .bind(after.map(ProductListingId::into_uuid))
        .bind(i64::from(limit))
        .fetch_all(&mut *self.connection)
        .await
        .map_err(unavailable)?
        .into_iter()
        .map(|(product_listing_id, withdrawn_version)| {
            Ok(WithdrawnListingRecord {
                product_listing_id: ProductListingId::try_from(product_listing_id)
                    .map_err(invalid)?,
                withdrawn_version: ProductListingStorageVersion::try_from(withdrawn_version)
                    .map_err(invalid)?,
            })
        })
        .collect()
    }

    async fn forget_withdrawn(
        &mut self,
        listing_source_id: ListingSourceId,
        product_listing_id: ProductListingId,
    ) -> Result<bool, ListingSourceListingJobStoreError> {
        let deleted = sqlx::query(
            "DELETE FROM listing_source_withdrawn_listings \
             WHERE listing_source_id = $1 AND product_listing_id = $2",
        )
        .bind(listing_source_id.into_uuid())
        .bind(product_listing_id.into_uuid())
        .execute(&mut *self.connection)
        .await
        .map_err(unavailable)?
        .rows_affected();
        Ok(deleted == 1)
    }

    async fn checkpoint(
        &mut self,
        listing_source_id: ListingSourceId,
        progress: ListingSourceListingJobProgress,
        completed: bool,
    ) -> Result<(), ListingSourceListingJobStoreError> {
        let count = |value: u64| i64::try_from(value).map_err(invalid);
        sqlx::query(
            "UPDATE listing_source_listing_jobs SET after_product_listing_id = $2, total = $3, \
                 processed = $4, changed = $5, failed_attempts = 0, last_failure_class = NULL, \
                 scheduled = clock_timestamp(), \
                 completed = CASE WHEN $6 THEN clock_timestamp() END \
             WHERE listing_source_id = $1 AND completed IS NULL",
        )
        .bind(listing_source_id.into_uuid())
        .bind(progress.after.map(ProductListingId::into_uuid))
        .bind(progress.total.map(count).transpose()?)
        .bind(count(progress.processed)?)
        .bind(count(progress.changed)?)
        .bind(completed)
        .execute(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    async fn record_failure(
        &mut self,
        job: &ClaimedListingSourceListingJob,
        failure_class: &'static str,
    ) -> Result<Option<u32>, ListingSourceListingJobStoreError> {
        // One minute later per failed batch in a row, at most half an hour. A restart since the
        // claim moved `scheduled`, and its fresh job keeps a clean record.
        let failed_attempts = sqlx::query_scalar::<_, i32>(
            "UPDATE listing_source_listing_jobs SET failed_attempts = failed_attempts + 1, \
                 last_failure_class = $2, \
                 scheduled = clock_timestamp() \
                     + LEAST(failed_attempts + 1, 30) * interval '1 minute' \
             WHERE listing_source_id = $1 AND completed IS NULL AND scheduled = $3 \
             RETURNING failed_attempts",
        )
        .bind(job.listing_source_id.into_uuid())
        .bind(failure_class)
        .bind(job.scheduled)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(unavailable)?;
        failed_attempts
            .map(|attempts| u32::try_from(attempts).map_err(invalid))
            .transpose()
    }
}

fn version(value: ProductListingStorageVersion) -> Result<i64, ListingSourceListingJobStoreError> {
    i64::try_from(value.into_inner()).map_err(invalid)
}

fn unavailable(error: sqlx::Error) -> ListingSourceListingJobStoreError {
    ListingSourceListingJobStoreError::TemporarilyUnavailable {
        source: box_error(error),
    }
}

fn invalid(
    error: impl std::error::Error + Send + Sync + 'static,
) -> ListingSourceListingJobStoreError {
    ListingSourceListingJobStoreError::InvalidPersistedState {
        source: box_error(error),
    }
}
