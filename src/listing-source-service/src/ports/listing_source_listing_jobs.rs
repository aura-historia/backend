use application::error::BoxError;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};

#[derive(Debug, thiserror::Error)]
pub enum ListingSourceListingJobError {
    #[error("temporary listing source listing job failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("internal listing source listing job failure")]
    Internal {
        #[source]
        source: BoxError,
    },
}

/// The durable background job that brings a ListingSource's listings in line with its
/// lifecycle: a withdrawal withdraws its active listings, a reinstatement restores the ones the
/// withdrawal withdrew. ProductListing service runs it; see `docs/listing-sources.md`.
#[async_trait::async_trait]
pub trait ListingSourceListingJobs: Send {
    /// Starts the source's job for its new `lifecycle` afresh in the caller's transaction, so it
    /// commits or rolls back with the lifecycle change. A job still running for the previous
    /// lifecycle starts over. Reinstating also reopens the source's raw capture, so the next
    /// observation of each listing is applied even when it repeats the last one captured before
    /// or during the withdrawal.
    async fn schedule(
        &mut self,
        listing_source_id: ListingSourceId,
        lifecycle: ListingSourceLifecycle,
    ) -> Result<(), ListingSourceListingJobError>;
}

pub trait ListingSourceListingJobsFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ListingSourceListingJobs + 'tx;
}
