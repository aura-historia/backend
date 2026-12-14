//! Takedowns keep a ProductListing withdrawn until an administrator lifts them
//! (docs/product-listing.md#takedown).

use super::{
    admin_product_listings::AdminProductListingMutationResult,
    product_listing_change::{PersistedProductListingChange, persist_product_listing_change},
};
use crate::{
    ports::{
        ProductListingEventAppenderFactory, ProductListingRepository,
        ProductListingRepositoryFactory, ProductListingStorageVersion,
    },
    use_cases::admin_product_listing_error::AdminProductListingError,
};
use application::error::box_error;
use domain_primitives::change_outcome::ChangeOutcome;
use product_listing_core::{
    listing_takedown::ListingTakedown, product_listing::ProductListing,
    product_listing_id::ProductListingId,
};

/// Takes a listing down in the caller's transaction, so a content notice decision commits it
/// together with the decision. `expected_version` other than the current one is a conflict, even
/// when the listing is already taken down; with the current version that is a no-op that keeps
/// the first takedown. On any error the caller must roll the transaction back: the takedown of a
/// withdrawn listing may already have dropped its source withdrawal's record.
pub async fn take_down_product_listing<Tx, R, E>(
    tx: &mut Tx,
    products: &R,
    events: &E,
    product_listing_id: ProductListingId,
    expected_version: ProductListingStorageVersion,
    takedown: ListingTakedown,
) -> Result<AdminProductListingMutationResult, AdminProductListingError>
where
    Tx: Send,
    R: ProductListingRepositoryFactory<Tx>,
    E: ProductListingEventAppenderFactory<Tx>,
{
    let loaded = products
        .in_transaction(tx)
        .find_by_id(product_listing_id)
        .await?
        .ok_or(AdminProductListingError::NotFound)?;
    if loaded.version != expected_version {
        return Err(AdminProductListingError::ConcurrencyConflict);
    }
    let mut product = loaded.value;
    let persisted =
        persist_takedown(tx, products, events, &mut product, loaded.version, takedown).await?;
    Ok(AdminProductListingMutationResult {
        product_listing_id,
        expected_version: persisted.version,
        outcome: persisted.outcome,
    })
}

/// Takes `product`, loaded at `version`, down and persists the change. Withdrawing an active
/// listing persists like any withdrawal, with its change event; the takedown of a listing that
/// was already withdrawn records only its mark.
pub(crate) async fn persist_takedown<Tx, R, E>(
    tx: &mut Tx,
    products: &R,
    events: &E,
    product: &mut ProductListing,
    version: ProductListingStorageVersion,
    takedown: ListingTakedown,
) -> Result<PersistedProductListingChange, AdminProductListingError>
where
    Tx: Send,
    R: ProductListingRepositoryFactory<Tx>,
    E: ProductListingEventAppenderFactory<Tx>,
{
    let outcome =
        product
            .take_down(takedown)
            .map_err(|source| AdminProductListingError::InvalidPatch {
                source: box_error(source),
            })?;
    let mut persisted =
        persist_product_listing_change(tx, products, events, product, version).await?;
    if !outcome.changed() {
        return Ok(persisted);
    }
    if !persisted.outcome.changed() {
        persisted.version = products
            .in_transaction(tx)
            .record_takedown(product, version)
            .await?
            .version;
        persisted.outcome = ChangeOutcome::Changed;
    }
    persisted.changed_fields.push("takedown");
    Ok(persisted)
}
