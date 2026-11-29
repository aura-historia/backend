use crate::{
    ports::AdminOverviewReadError,
    use_cases::get_admin_listing_source_overview::AdminListingSourceOverview,
};

#[async_trait::async_trait]
pub trait AdminListingSourceOverviewReader: Send {
    async fn read_listing_source_overview(
        &mut self,
    ) -> Result<AdminListingSourceOverview, AdminOverviewReadError>;
}

pub trait AdminListingSourceOverviewReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl AdminListingSourceOverviewReader + 'tx;
}
