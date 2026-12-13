use application::error::BoxError;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};

#[derive(Debug, thiserror::Error)]
pub enum ListingSourceLifecycleGuardError {
    #[error("listing source lifecycle lock failed")]
    LockFailed {
        #[source]
        source: BoxError,
    },
    #[error("persisted listing source lifecycle is invalid")]
    InvalidLifecyclePersisted,
}

/// Holds a ListingSource's lifecycle for the surrounding transaction. A withdrawal locks the
/// source row exclusively, so it cannot commit between this read and the listing write it
/// guards: a write that read `ACTIVE` commits first and the withdrawal's job then sees it.
#[async_trait::async_trait]
pub trait ListingSourceLifecycleGuard: Send {
    /// The locked lifecycle, or `None` when the ListingSource does not exist.
    async fn lock_lifecycle(
        &mut self,
        listing_source_id: ListingSourceId,
    ) -> Result<Option<ListingSourceLifecycle>, ListingSourceLifecycleGuardError>;
}

pub trait ListingSourceLifecycleGuardFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ListingSourceLifecycleGuard + 'tx;
}
