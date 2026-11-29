use crate::{
    ports::AdminOverviewReadError, tier_quotas::AdminTierQuotas,
    use_cases::get_admin_watchlist_overview::AdminWatchlistOverview,
};

#[async_trait::async_trait]
pub trait AdminWatchlistOverviewReader: Send {
    /// Counts the users holding as many active watchlist entries as `quotas` allows their tier.
    async fn read_watchlist_overview(
        &mut self,
        quotas: AdminTierQuotas,
    ) -> Result<AdminWatchlistOverview, AdminOverviewReadError>;
}

pub trait AdminWatchlistOverviewReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl AdminWatchlistOverviewReader + 'tx;
}
