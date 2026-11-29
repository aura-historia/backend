use crate::{
    ports::AdminOverviewReadError,
    use_cases::get_admin_product_listing_overview::AdminProductListingOverview,
};

#[async_trait::async_trait]
pub trait AdminProductListingOverviewReader: Send {
    async fn read_product_listing_overview(
        &mut self,
    ) -> Result<AdminProductListingOverview, AdminOverviewReadError>;
}

pub trait AdminProductListingOverviewReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl AdminProductListingOverviewReader + 'tx;
}
