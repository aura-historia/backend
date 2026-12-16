//! Removes the target of an approved notice through the use cases of the bounded contexts that
//! own it: ListingSource service withdraws a listing source, ProductListing service takes a
//! listing down (`docs/content-notices.md`, States).

use crate::ports::{
    ContentNoticeRemoval, ContentNoticeTargetRemoval, ContentNoticeTargetRemovalError,
    ContentNoticeTargetRemovalFactory,
};
use application::error::box_error;
use content_notice_core::{
    content_notice_decision::ContentNoticeRemovalEffect, content_notice_target::ContentNoticeTarget,
};
use domain_primitives::change_outcome::ChangeOutcome;
use listing_source_core::{
    ContentNoticeReference, ListingSourceId, ListingSourceWithdrawal, ListingSourceWithdrawalReason,
};
use listing_source_service::{
    listing_source_lifecycle::{
        ChangeListingSourceLifecycleError, ListingSourceLifecycleChange,
        change_listing_source_lifecycle,
    },
    ports::{
        ListingSourceListingJobError, ListingSourceListingJobsFactory, ListingSourceRepository,
        ListingSourceRepositoryError, ListingSourceRepositoryFactory,
    },
};
use product_listing_core::{
    listing_takedown::{ListingTakedown, ListingTakedownReason},
    product_listing_id::ProductListingId,
};
use product_listing_service::{
    ports::{
        ProductListingEventAppenderFactory, ProductListingRepository,
        ProductListingRepositoryError, ProductListingRepositoryFactory,
    },
    use_cases::{
        admin_product_listing_error::AdminProductListingError,
        commands::product_listing_takedown::take_down_product_listing,
    },
};

/// Withdraws listing sources with `sources` and `jobs`, and takes listings down with `products`
/// and `events`, in the decision's transaction.
pub struct ContentNoticeTargetRemovals<S, J, P, E> {
    sources: S,
    jobs: J,
    products: P,
    events: E,
}

impl<S, J, P, E> ContentNoticeTargetRemovals<S, J, P, E> {
    pub fn new(sources: S, jobs: J, products: P, events: E) -> Self {
        Self {
            sources,
            jobs,
            products,
            events,
        }
    }
}

impl<Tx, S, J, P, E> ContentNoticeTargetRemovalFactory<Tx>
    for ContentNoticeTargetRemovals<S, J, P, E>
where
    Tx: Send,
    S: ListingSourceRepositoryFactory<Tx>,
    J: ListingSourceListingJobsFactory<Tx>,
    P: ProductListingRepositoryFactory<Tx>,
    E: ProductListingEventAppenderFactory<Tx>,
{
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ContentNoticeTargetRemoval + 'tx {
        BoundTargetRemoval { removals: self, tx }
    }
}

struct BoundTargetRemoval<'tx, Tx, S, J, P, E> {
    removals: &'tx ContentNoticeTargetRemovals<S, J, P, E>,
    tx: &'tx mut Tx,
}

#[async_trait::async_trait]
impl<Tx, S, J, P, E> ContentNoticeTargetRemoval for BoundTargetRemoval<'_, Tx, S, J, P, E>
where
    Tx: Send,
    S: ListingSourceRepositoryFactory<Tx>,
    J: ListingSourceListingJobsFactory<Tx>,
    P: ProductListingRepositoryFactory<Tx>,
    E: ProductListingEventAppenderFactory<Tx>,
{
    async fn remove(
        &mut self,
        removal: ContentNoticeRemoval,
    ) -> Result<ContentNoticeRemovalEffect, ContentNoticeTargetRemovalError> {
        let notice = ContentNoticeReference::from_uuid(removal.content_notice_id.into_uuid());
        match removal.target {
            ContentNoticeTarget::ListingSource { listing_source_id } => {
                self.withdraw_listing_source(
                    listing_source_id,
                    ListingSourceWithdrawal {
                        reason: ListingSourceWithdrawalReason::ContentNotice(notice),
                        withdrawn_at: removal.decided_at,
                        withdrawn_by: removal.decided_by,
                    },
                )
                .await
            }
            ContentNoticeTarget::ProductListing {
                product_listing_id, ..
            } => {
                self.take_down_listing(
                    product_listing_id,
                    ListingTakedown {
                        reason: ListingTakedownReason::ContentNotice(notice),
                        taken_down_at: removal.decided_at,
                        taken_down_by: removal.decided_by,
                    },
                )
                .await
            }
        }
    }
}

impl<Tx, S, J, P, E> BoundTargetRemoval<'_, Tx, S, J, P, E>
where
    Tx: Send,
    S: ListingSourceRepositoryFactory<Tx>,
    J: ListingSourceListingJobsFactory<Tx>,
    P: ProductListingRepositoryFactory<Tx>,
    E: ProductListingEventAppenderFactory<Tx>,
{
    /// Withdraws the source, ingestion methods untouched, at its current version: the decision
    /// knows the notice's version, not the source's. The read locks the source, so its version
    /// holds until the decision commits.
    async fn withdraw_listing_source(
        &mut self,
        listing_source_id: ListingSourceId,
        withdrawal: ListingSourceWithdrawal,
    ) -> Result<ContentNoticeRemovalEffect, ContentNoticeTargetRemovalError> {
        let Some(stored) = self
            .removals
            .sources
            .in_transaction(self.tx)
            .find_by_id_for_update(listing_source_id)
            .await?
        else {
            return Ok(ContentNoticeRemovalEffect::TargetNotFound);
        };
        let result = change_listing_source_lifecycle(
            self.tx,
            &self.removals.sources,
            &self.removals.jobs,
            listing_source_id,
            stored.version,
            ListingSourceLifecycleChange::Withdraw(withdrawal),
        )
        .await?;
        Ok(removal_effect(result.outcome))
    }

    /// Takes the listing down at its current version. A listing changed by someone else between
    /// that read and the takedown is a conflict, which the decision reports for a retry.
    async fn take_down_listing(
        &mut self,
        product_listing_id: ProductListingId,
        takedown: ListingTakedown,
    ) -> Result<ContentNoticeRemovalEffect, ContentNoticeTargetRemovalError> {
        let Some(loaded) = self
            .removals
            .products
            .in_transaction(self.tx)
            .find_by_id(product_listing_id)
            .await?
        else {
            return Ok(ContentNoticeRemovalEffect::TargetNotFound);
        };
        let result = take_down_product_listing(
            self.tx,
            &self.removals.products,
            &self.removals.events,
            product_listing_id,
            loaded.version,
            takedown,
        )
        .await?;
        Ok(removal_effect(result.outcome))
    }
}

/// A removal that changed nothing found its target already withdrawn or taken down.
fn removal_effect(outcome: ChangeOutcome) -> ContentNoticeRemovalEffect {
    if outcome.changed() {
        ContentNoticeRemovalEffect::Removed
    } else {
        ContentNoticeRemovalEffect::AlreadyRemoved
    }
}

impl From<ListingSourceRepositoryError> for ContentNoticeTargetRemovalError {
    fn from(error: ListingSourceRepositoryError) -> Self {
        match error {
            ListingSourceRepositoryError::ConcurrencyConflict => Self::ConcurrencyConflict,
            ListingSourceRepositoryError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ListingSourceRepositoryError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
            error @ (ListingSourceRepositoryError::SlugConflict { .. }
            | ListingSourceRepositoryError::ShopifyDomainConflict { .. }
            | ListingSourceRepositoryError::Internal { .. }) => Self::Internal {
                source: box_error(error),
            },
        }
    }
}

impl From<ListingSourceListingJobError> for ContentNoticeTargetRemovalError {
    fn from(error: ListingSourceListingJobError) -> Self {
        match error {
            ListingSourceListingJobError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ListingSourceListingJobError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<ChangeListingSourceLifecycleError> for ContentNoticeTargetRemovalError {
    fn from(error: ChangeListingSourceLifecycleError) -> Self {
        match error {
            // The source was read and locked in this transaction just before.
            error @ ChangeListingSourceLifecycleError::NotFound => Self::Internal {
                source: box_error(error),
            },
            ChangeListingSourceLifecycleError::ConcurrencyConflict => Self::ConcurrencyConflict,
            ChangeListingSourceLifecycleError::Repository(error) => error.into(),
            ChangeListingSourceLifecycleError::Jobs(error) => error.into(),
        }
    }
}

impl From<ProductListingRepositoryError> for ContentNoticeTargetRemovalError {
    fn from(error: ProductListingRepositoryError) -> Self {
        AdminProductListingError::from(error).into()
    }
}

impl From<AdminProductListingError> for ContentNoticeTargetRemovalError {
    fn from(error: AdminProductListingError) -> Self {
        match error {
            // The listing was read in this transaction just before, so a listing gone or changed
            // since was changed concurrently.
            AdminProductListingError::NotFound | AdminProductListingError::ConcurrencyConflict => {
                Self::ConcurrencyConflict
            }
            AdminProductListingError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            AdminProductListingError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
            error => Self::Internal {
                source: box_error(error),
            },
        }
    }
}
