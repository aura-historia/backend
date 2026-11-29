use crate::{
    ports::AdminOverviewReadError, tier_quotas::AdminTierQuotas,
    use_cases::get_admin_search_filter_overview::AdminSearchFilterOverview,
};

#[async_trait::async_trait]
pub trait AdminSearchFilterOverviewReader: Send {
    /// Counts the users holding as many active saved searches as `quotas` allows their tier.
    async fn read_search_filter_overview(
        &mut self,
        quotas: AdminTierQuotas,
    ) -> Result<AdminSearchFilterOverview, AdminOverviewReadError>;
}

pub trait AdminSearchFilterOverviewReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl AdminSearchFilterOverviewReader + 'tx;
}
