use super::ListingSourceReadError;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use localization::Language;
use money::Currency;

#[derive(Debug, Clone, PartialEq)]
pub struct WoocommerceSource {
    pub listing_source_id: ListingSourceId,
    pub currency: Option<Currency>,
    pub language: Option<Language>,
    /// A withdrawn source keeps its configuration while its deliveries are refused.
    pub lifecycle: ListingSourceLifecycle,
}

#[async_trait::async_trait]
pub trait WoocommerceSourceReader: Send + Sync {
    async fn find_by_id(
        &self,
        id: ListingSourceId,
    ) -> Result<Option<WoocommerceSource>, ListingSourceReadError>;
}
