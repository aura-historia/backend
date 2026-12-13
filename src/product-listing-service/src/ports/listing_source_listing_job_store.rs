use super::ProductListingStorageVersion;
use application::error::BoxError;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use product_listing_core::{
    listing_availability::ListingAvailability, product_listing_id::ProductListingId,
};

#[derive(Debug, thiserror::Error)]
pub enum ListingSourceListingJobStoreError {
    #[error("temporary listing source listing job store failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted listing source listing job")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
}

/// An unfinished listing job of one ListingSource, claimed with the source's current lifecycle,
/// which says what the job does: a withdrawn source's job withdraws its active listings, an
/// active source's job restores the listings its withdrawal withdrew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedListingSourceListingJob {
    pub listing_source_id: ListingSourceId,
    pub lifecycle: ListingSourceLifecycle,
    pub progress: ListingSourceListingJobProgress,
    /// When the claimed run was due. A checkpoint or a restart moves it, so it tells this run
    /// apart from a later one of the same job.
    pub scheduled: time::OffsetDateTime,
}

/// Where a listing job stands. Listings are visited in ID order after `after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingSourceListingJobProgress {
    pub after: Option<ProductListingId>,
    /// The listings the job has to visit, counted by its first batch.
    pub total: Option<u64>,
    pub processed: u64,
    /// The visited listings the job withdrew or restored.
    pub changed: u64,
}

/// A listing a source withdrawal withdrew, and the version the withdrawal left it at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WithdrawnListingRecord {
    pub product_listing_id: ProductListingId,
    pub withdrawn_version: ProductListingStorageVersion,
    /// The availability the withdrawal took away, which reinstatement gives back.
    pub previous_availability: Option<ListingAvailability>,
}

#[async_trait::async_trait]
pub trait ListingSourceListingJobStore: Send {
    /// Claims the longest-waiting unfinished job that is due until the transaction ends, holding
    /// its source's lifecycle as [`super::ListingSourceLifecycleGuard`] does. `None` when no job
    /// is due or another worker holds the next one.
    async fn claim_next(
        &mut self,
    ) -> Result<Option<ClaimedListingSourceListingJob>, ListingSourceListingJobStoreError>;
    async fn count_active_listings(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<u64, ListingSourceListingJobStoreError>;
    async fn active_listings_after(
        &mut self,
        listing_source_id: ListingSourceId,
        after: Option<ProductListingId>,
        limit: u16,
    ) -> Result<Vec<ProductListingId>, ListingSourceListingJobStoreError>;
    /// Records a listing the source's withdrawal withdrew; recording it again replaces its
    /// version.
    async fn record_withdrawn(
        &mut self,
        listing_source_id: ListingSourceId,
        record: WithdrawnListingRecord,
    ) -> Result<(), ListingSourceListingJobStoreError>;
    async fn count_withdrawn_records(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<u64, ListingSourceListingJobStoreError>;
    async fn withdrawn_records_after(
        &mut self,
        listing_source_id: ListingSourceId,
        after: Option<ProductListingId>,
        limit: u16,
    ) -> Result<Vec<WithdrawnListingRecord>, ListingSourceListingJobStoreError>;
    /// Consumes the listing's record and locks it until the transaction ends; `false` when the
    /// record is gone, such as after a repeated withdrawal kept the listing withdrawn.
    async fn forget_withdrawn(
        &mut self,
        listing_source_id: ListingSourceId,
        product_listing_id: ProductListingId,
    ) -> Result<bool, ListingSourceListingJobStoreError>;
    /// Stores the claimed job's progress and moves it behind the other due jobs; `completed`
    /// finishes it. A checkpoint clears the job's failures.
    async fn checkpoint(
        &mut self,
        listing_source_id: ListingSourceId,
        progress: ListingSourceListingJobProgress,
        completed: bool,
    ) -> Result<(), ListingSourceListingJobStoreError>;
    /// Records that a batch of the claimed run failed with `failure_class` and postpones the
    /// job, the longer the more batches failed in a row. Returns the failed batches in a row, or
    /// `None` when the job has finished or was restarted since the run was claimed.
    async fn record_failure(
        &mut self,
        job: &ClaimedListingSourceListingJob,
        failure_class: &'static str,
    ) -> Result<Option<u32>, ListingSourceListingJobStoreError>;
}

pub trait ListingSourceListingJobStoreFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ListingSourceListingJobStore + 'tx;
}
