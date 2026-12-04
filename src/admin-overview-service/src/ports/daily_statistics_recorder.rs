use crate::use_cases::record_admin_daily_statistics::AdminDailyStatisticsRecord;
use application::error::BoxError;

#[derive(Debug, thiserror::Error)]
pub enum AdminDailyStatisticsRecordError {
    #[error("temporary admin daily statistics record failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin daily statistics calculation")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait AdminDailyStatisticsRecorder: Send {
    /// Records the figures of the UTC day before the database's current UTC day, read now.
    /// Returns `None` without reading when that day is recorded already, also when a concurrent
    /// recorder just stored it.
    async fn record_previous_day(
        &mut self,
    ) -> Result<Option<AdminDailyStatisticsRecord>, AdminDailyStatisticsRecordError>;
}

pub trait AdminDailyStatisticsRecorderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl AdminDailyStatisticsRecorder + 'tx;
}
