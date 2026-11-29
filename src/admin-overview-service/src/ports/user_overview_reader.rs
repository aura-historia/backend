use crate::{
    ports::AdminOverviewReadError, use_cases::get_admin_user_overview::AdminUserOverview,
};

#[async_trait::async_trait]
pub trait AdminUserOverviewReader: Send {
    async fn read_user_overview(&mut self) -> Result<AdminUserOverview, AdminOverviewReadError>;
}

pub trait AdminUserOverviewReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl AdminUserOverviewReader + 'tx;
}
