use crate::ports::{
    AdminDailyStatisticsRecordError, AdminDailyStatisticsRecorder,
    AdminDailyStatisticsRecorderFactory,
};
use application::{
    error::BoxError,
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use time::{Date, OffsetDateTime};

/// A recorded close of a UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminDailyStatisticsRecord {
    pub day: Date,
    /// When the day's figures were read, normally seconds after the day ended.
    pub as_of: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordAdminDailyStatisticsError {
    #[error("temporary admin daily statistics record failure")]
    RecorderTemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin daily statistics calculation")]
    RecorderInvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin admin daily statistics record transaction")]
    BeginTransaction {
        #[source]
        source: TransactionError,
    },
    #[error("failed to commit admin daily statistics record transaction")]
    CommitTransaction {
        #[source]
        source: TransactionError,
    },
}

/// Scheduled maintenance: records the figures of the UTC day that ended last, once; `None`
/// means that day is recorded already. A day no run records stays missing from the history.
#[async_trait::async_trait]
pub trait RecordAdminDailyStatisticsUseCase: Send + Sync {
    async fn execute(
        &self,
    ) -> Result<Option<AdminDailyStatisticsRecord>, RecordAdminDailyStatisticsError>;
}

pub struct RecordAdminDailyStatisticsHandler<U, R> {
    unit_of_work: U,
    recorder: R,
}

impl<U, R> RecordAdminDailyStatisticsHandler<U, R> {
    pub fn new(unit_of_work: U, recorder: R) -> Self {
        Self {
            unit_of_work,
            recorder,
        }
    }
}

#[async_trait::async_trait]
impl<U, R> RecordAdminDailyStatisticsUseCase for RecordAdminDailyStatisticsHandler<U, R>
where
    U: UnitOfWork,
    R: AdminDailyStatisticsRecorderFactory<U::Tx>,
{
    #[tracing::instrument(name = "record_admin_daily_statistics", skip_all)]
    async fn execute(
        &self,
    ) -> Result<Option<AdminDailyStatisticsRecord>, RecordAdminDailyStatisticsError> {
        let mut tx = self
            .unit_of_work
            .begin()
            .await
            .map_err(|source| RecordAdminDailyStatisticsError::BeginTransaction { source })?;
        let record = self
            .recorder
            .in_transaction(&mut tx)
            .record_previous_day()
            .await?;
        tx.commit()
            .await
            .map_err(|source| RecordAdminDailyStatisticsError::CommitTransaction { source })?;

        Ok(record)
    }
}

impl From<AdminDailyStatisticsRecordError> for RecordAdminDailyStatisticsError {
    fn from(value: AdminDailyStatisticsRecordError) -> Self {
        match value {
            AdminDailyStatisticsRecordError::TemporarilyUnavailable { source } => {
                Self::RecorderTemporarilyUnavailable { source }
            }
            AdminDailyStatisticsRecordError::InvalidReadModel { source } => {
                Self::RecorderInvalidReadModel { source }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeTransaction, FakeUnitOfWork, SharedState, State, lock};
    use application::error::static_error;
    use std::sync::{Arc, Mutex};
    use time::macros::{date, datetime};

    #[derive(Clone, Copy)]
    enum Outcome {
        Due,
        Recorded,
        Invalid,
    }

    struct FakeRecorderFactory {
        state: SharedState,
        outcome: Outcome,
    }

    struct FakeRecorder {
        state: SharedState,
        outcome: Outcome,
    }

    impl AdminDailyStatisticsRecorderFactory<FakeTransaction> for FakeRecorderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminDailyStatisticsRecorder + 'tx {
            FakeRecorder {
                state: Arc::clone(&self.state),
                outcome: self.outcome,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminDailyStatisticsRecorder for FakeRecorder {
        async fn record_previous_day(
            &mut self,
        ) -> Result<Option<AdminDailyStatisticsRecord>, AdminDailyStatisticsRecordError> {
            lock(&self.state).reads += 1;
            match self.outcome {
                Outcome::Due => Ok(Some(record())),
                Outcome::Recorded => Ok(None),
                Outcome::Invalid => Err(AdminDailyStatisticsRecordError::InvalidReadModel {
                    source: static_error("parts disagree"),
                }),
            }
        }
    }

    fn record() -> AdminDailyStatisticsRecord {
        AdminDailyStatisticsRecord {
            day: date!(2026 - 12 - 03),
            as_of: datetime!(2026-12-04 00:00:02 UTC),
        }
    }

    async fn execute(
        outcome: Outcome,
    ) -> (
        Result<Option<AdminDailyStatisticsRecord>, RecordAdminDailyStatisticsError>,
        SharedState,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let result = RecordAdminDailyStatisticsHandler::new(
            FakeUnitOfWork::new(&state),
            FakeRecorderFactory {
                state: Arc::clone(&state),
                outcome,
            },
        )
        .execute()
        .await;
        (result, state)
    }

    #[tokio::test]
    async fn should_commit_a_new_record_or_the_check_of_a_recorded_day() {
        for (outcome, expected) in [(Outcome::Due, Some(record())), (Outcome::Recorded, None)] {
            let (result, state) = execute(outcome).await;

            match result {
                Ok(record) => assert_eq!(expected, record),
                Err(error) => panic!("record failed: {error}"),
            }
            let state = lock(&state);
            assert_eq!(1, state.begins);
            assert_eq!(1, state.reads);
            assert_eq!(1, state.commits);
        }
    }

    #[tokio::test]
    async fn should_preserve_record_failure_without_committing() {
        let (result, state) = execute(Outcome::Invalid).await;

        assert!(matches!(
            result,
            Err(RecordAdminDailyStatisticsError::RecorderInvalidReadModel { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
