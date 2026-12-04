use crate::{
    history::{AdminDailyStatistics, AdminHistory, AdminHistoryDays},
    ports::AdminOverviewReadError,
};

#[async_trait::async_trait]
pub trait AdminDailyStatisticsReader: Send {
    /// The recorded days among the `days` UTC days that end with the day before the database's
    /// current UTC day, oldest first.
    async fn read_daily_statistics(
        &mut self,
        days: AdminHistoryDays,
    ) -> Result<AdminHistory<AdminDailyStatistics>, AdminOverviewReadError>;
}

pub trait AdminDailyStatisticsReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl AdminDailyStatisticsReader + 'tx;
}
