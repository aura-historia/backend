use application::error::BoxError;

use product_listing_core::{
    listing_availability::ListingAvailability, listing_lifecycle::ListingLifecycle,
    product_listing_id::ProductListingId, product_listing_slug_id::ProductListingSlugId,
};

#[derive(Debug, Clone, PartialEq)]
pub struct ProductListingEmbedding {
    pub product_listing_id: ProductListingId,
    pub embedding: Option<Vec<f32>>,
    pub lifecycle: ListingLifecycle,
    pub availability: Option<ListingAvailability>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProductListingEmbeddingLookup {
    ById(ProductListingId),
    ByTitleSlug(ProductListingSlugId),
}

#[derive(Debug, thiserror::Error)]
pub enum ProductListingEmbeddingReadError {
    #[error("product embedding query failed")]
    ProductListingEmbeddingQueryFailed {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ProductListingEmbeddingReader: Send {
    /// The similarity seed of a listing, or `None` when it does not exist or is taken down.
    async fn find_embedding(
        &mut self,
        lookup: &ProductListingEmbeddingLookup,
    ) -> Result<Option<ProductListingEmbedding>, ProductListingEmbeddingReadError>;
}

pub trait ProductListingEmbeddingReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ProductListingEmbeddingReader + 'tx;
}
