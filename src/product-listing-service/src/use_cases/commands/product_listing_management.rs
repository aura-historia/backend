use super::admin_product_listings::AdminProductListingMutationResult;
use super::{
    product_listing_change::{
        PersistProductListingChangeError, PersistedProductListingChange,
        persist_product_listing_change,
    },
    product_listing_takedown::persist_takedown,
    update_product_listing::{
        ProductListingPatchError, UpdateProductListingCommand, apply_product_listing_update,
    },
};
use crate::{
    ports::{
        ListingSourceLifecycleGuard, ListingSourceLifecycleGuardError,
        ListingSourceLifecycleGuardFactory, ProductListingEventAppendError,
        ProductListingEventAppenderFactory, ProductListingRepository,
        ProductListingRepositoryError, ProductListingRepositoryFactory,
        ProductListingStorageVersion,
    },
    use_cases::admin_product_listing_error::AdminProductListingError,
};
use application::{
    error::box_error,
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use auction_service::ports::AuctionReferenceValidatorFactory;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use product_listing_core::{
    listing_lifecycle::ListingLifecycle,
    listing_takedown::ListingTakedown,
    product_listing::{ChangeProductListingError, ProductListing},
    product_listing_id::ProductListingId,
};

/// Internal transaction machinery. Each inbound use case authorizes before calling it.
pub(crate) struct ProductListingManagementMutation<U, R, E, V, G> {
    unit_of_work: U,
    products: R,
    events: E,
    auction_references: V,
    sources: G,
}
impl<U, R, E, V, G> ProductListingManagementMutation<U, R, E, V, G> {
    pub(crate) fn new(
        unit_of_work: U,
        products: R,
        events: E,
        auction_references: V,
        sources: G,
    ) -> Self {
        Self {
            unit_of_work,
            products,
            events,
            auction_references,
            sources,
        }
    }
}

pub(crate) enum Action {
    Update(Box<UpdateProductListingCommand>),
    Withdraw,
    Restore,
    TakeDown(ListingTakedown),
    LiftTakedown,
}
impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::Update(_) => "update",
            Self::Withdraw => "withdraw",
            Self::Restore => "restore",
            Self::TakeDown(_) => "take_down",
            Self::LiftTakedown => "lift_takedown",
        }
    }

    /// Whether the action can bring a withdrawn listing back.
    fn restores(&self) -> bool {
        matches!(self, Self::Restore | Self::LiftTakedown)
    }
}

impl<U, R, E, V, G> ProductListingManagementMutation<U, R, E, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    pub(crate) async fn mutate(
        &self,
        context: &OperationContext,
        id: ProductListingId,
        expected_version: ProductListingStorageVersion,
        action: Action,
        listing_source_id: Option<ListingSourceId>,
        audit_event: &'static str,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        let action_name = action.name();
        let mut tx = self.unit_of_work.begin().await.map_err(|source| {
            AdminProductListingError::BeginTransactionFailed(box_error(source))
        })?;
        let (product_listing_source_id, persisted) = self
            .apply_in_transaction(&mut tx, id, expected_version, action, listing_source_id)
            .await?;
        tx.commit().await.map_err(|source| {
            AdminProductListingError::CommitTransactionFailed(box_error(source))
        })?;
        tracing::info!(event = audit_event, listing_source_id = %product_listing_source_id, actor_type = context.principal.kind(), actor_id = %context.principal.label(), request_id = %context.request_id, correlation_id = %context.correlation_id, action = action_name, product_listing_id = %id, expected_version = %expected_version, result_version = %persisted.version, event_id = ?persisted.event_id, changed_fields = ?persisted.changed_fields, outcome = if persisted.outcome.changed() { "CHANGED" } else { "UNCHANGED" }, status = "success");
        Ok(AdminProductListingMutationResult {
            product_listing_id: id,
            expected_version: persisted.version,
            outcome: persisted.outcome,
        })
    }

    /// Loads the listing at `expected_version`, applies the action and persists its change in
    /// `tx`; returns the listing's source with the persisted change.
    async fn apply_in_transaction(
        &self,
        tx: &mut U::Tx,
        id: ProductListingId,
        expected_version: ProductListingStorageVersion,
        action: Action,
        listing_source_id: Option<ListingSourceId>,
    ) -> Result<(ListingSourceId, PersistedProductListingChange), AdminProductListingError> {
        let loaded = {
            let mut products = self.products.in_transaction(tx);
            match listing_source_id {
                Some(source) => products.find_by_id_in_source(source, id).await?,
                None => products.find_by_id(id).await?,
            }
        }
        .ok_or(AdminProductListingError::NotFound)?;
        if listing_source_id.is_some_and(|source| loaded.value.listing_source_id() != source) {
            return Err(AdminProductListingError::NotFound);
        }
        if loaded.version != expected_version {
            return Err(AdminProductListingError::ConcurrencyConflict);
        }
        // A partner changes nothing of a withdrawn source, and nobody restores one of its
        // listings.
        if listing_source_id.is_some() || action.restores() {
            self.ensure_source_listed(tx, loaded.value.listing_source_id())
                .await?;
        }
        let mut product = loaded.value;
        let persisted = self
            .apply_and_persist(tx, &mut product, loaded.version, action)
            .await?;
        Ok((product.listing_source_id(), persisted))
    }

    /// Refuses a listing of a withdrawn ListingSource. The lock keeps the lifecycle until the
    /// transaction ends, so a withdrawal cannot slip in before the write commits.
    async fn ensure_source_listed(
        &self,
        tx: &mut U::Tx,
        source: ListingSourceId,
    ) -> Result<(), AdminProductListingError> {
        let lifecycle = self
            .sources
            .in_transaction(tx)
            .lock_lifecycle(source)
            .await
            .map_err(|error| match error {
                ListingSourceLifecycleGuardError::LockFailed { source } => {
                    AdminProductListingError::TemporarilyUnavailable { source }
                }
                error @ ListingSourceLifecycleGuardError::InvalidLifecyclePersisted => {
                    AdminProductListingError::InvalidPersistedState {
                        source: box_error(error),
                    }
                }
            })?;
        if lifecycle == Some(ListingSourceLifecycle::Withdrawn) {
            return Err(AdminProductListingError::ListingSourceWithdrawn);
        }
        Ok(())
    }

    async fn apply_and_persist(
        &self,
        tx: &mut U::Tx,
        product: &mut ProductListing,
        version: ProductListingStorageVersion,
        action: Action,
    ) -> Result<PersistedProductListingChange, AdminProductListingError> {
        match action {
            Action::Update(patch) => {
                if product.lifecycle() == ListingLifecycle::Withdrawn {
                    return Err(AdminProductListingError::ListingWithdrawn);
                }
                apply_product_listing_update(tx, &self.auction_references, product, *patch)
                    .await
                    .map_err(map_patch_error)?;
            }
            Action::Withdraw => {
                let outcome = product.withdraw().map_err(map_change_error)?;
                if !outcome.changed() {
                    self.products
                        .in_transaction(tx)
                        .keep_withdrawn(product, version)
                        .await?;
                }
            }
            Action::Restore => {
                product.restore().map_err(map_change_error)?;
            }
            // A takedown of a withdrawn listing has no change event, so it persists itself.
            Action::TakeDown(takedown) => {
                return persist_takedown(
                    tx,
                    &self.products,
                    &self.events,
                    product,
                    version,
                    takedown,
                )
                .await;
            }
            Action::LiftTakedown => {
                product.lift_takedown().map_err(map_change_error)?;
            }
        }
        Ok(
            persist_product_listing_change(tx, &self.products, &self.events, product, version)
                .await?,
        )
    }
}

fn map_change_error(error: ChangeProductListingError) -> AdminProductListingError {
    match error {
        ChangeProductListingError::ListingTakenDown => AdminProductListingError::ListingTakenDown,
        error => AdminProductListingError::InvalidPatch {
            source: box_error(error),
        },
    }
}

impl From<PersistProductListingChangeError> for AdminProductListingError {
    fn from(error: PersistProductListingChangeError) -> Self {
        match error {
            PersistProductListingChangeError::Repository(source) => Self::from(source),
            PersistProductListingChangeError::Event(
                ProductListingEventAppendError::TemporarilyUnavailable { source },
            ) => Self::TemporarilyUnavailable { source },
            PersistProductListingChangeError::Event(source) => Self::Internal {
                source: box_error(source),
            },
        }
    }
}

fn map_patch_error(error: ProductListingPatchError) -> AdminProductListingError {
    match error {
        ProductListingPatchError::Auction(
            auction_service::ports::AuctionReferenceValidationError::NotFound,
        ) => AdminProductListingError::AuctionNotFound,
        ProductListingPatchError::Auction(
            auction_service::ports::AuctionReferenceValidationError::ListingSourceMismatch,
        ) => AdminProductListingError::AuctionSourceMismatch,
        ProductListingPatchError::Auction(
            auction_service::ports::AuctionReferenceValidationError::TemporarilyUnavailable {
                source,
            },
        ) => AdminProductListingError::TemporarilyUnavailable { source },
        ProductListingPatchError::Auction(
            auction_service::ports::AuctionReferenceValidationError::InvalidPersistedState {
                source,
            },
        ) => AdminProductListingError::InvalidPersistedState { source },
        error => AdminProductListingError::InvalidPatch {
            source: box_error(error),
        },
    }
}
impl From<ProductListingRepositoryError> for AdminProductListingError {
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
