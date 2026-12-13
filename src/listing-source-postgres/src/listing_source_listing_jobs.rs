use application::error::box_error;
use listing_source_core::ListingSourceId;
use listing_source_service::ports::{
    ListingSourceListingJobError, ListingSourceListingJobs, ListingSourceListingJobsFactory,
};
use platform_postgres::SqlxTransaction;
use sqlx::PgConnection;

/// Schedules the listing job in the `listing_source_listing_jobs` row that ProductListing's
/// worker round processes.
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
    ) -> Result<(), ListingSourceListingJobError> {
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
        .map_err(
            |error| ListingSourceListingJobError::TemporarilyUnavailable {
                source: box_error(error),
            },
        )?;
        Ok(())
    }
}
