use crate::ports::{
    AdminUserEngagementStatisticsRefreshError, AdminUserEngagementStatisticsRefresher,
    AdminUserEngagementStatisticsRefresherFactory,
};
use application::{
    error::BoxError,
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use std::time::Duration;
use time::OffsetDateTime;

/// The hourly maintenance run recalculates once the stored calculation reaches this age, so
/// the full aggregate runs about every six hours despite small start-time jitter.
pub const ADMIN_USER_ENGAGEMENT_STATISTICS_REFRESH_AGE: Duration =
    Duration::from_secs(5 * 3600 + 45 * 60);

/// A stored recalculation of the saved-search match and watchlist alert statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminUserEngagementStatisticsRefresh {
    pub as_of: OffsetDateTime,
    /// Saved-search matches kept at `as_of`.
    pub search_filter_matches: u64,
    /// Saved searches active at `as_of`.
    pub active_search_filters: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum RefreshAdminUserEngagementStatisticsError {
    #[error("temporary admin user engagement statistics refresh failure")]
    RefresherTemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin user engagement statistics calculation")]
    RefresherInvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin admin user engagement statistics refresh transaction")]
    BeginTransaction {
        #[source]
        source: TransactionError,
    },
    #[error("failed to commit admin user engagement statistics refresh transaction")]
    CommitTransaction {
        #[source]
        source: TransactionError,
    },
}

/// Scheduled maintenance: recalculates the stored user engagement statistics once they reach
/// [`ADMIN_USER_ENGAGEMENT_STATISTICS_REFRESH_AGE`]; `None` means the stored ones are current.
#[async_trait::async_trait]
pub trait RefreshAdminUserEngagementStatisticsUseCase: Send + Sync {
    async fn execute(
        &self,
    ) -> Result<
        Option<AdminUserEngagementStatisticsRefresh>,
        RefreshAdminUserEngagementStatisticsError,
    >;
}

pub struct RefreshAdminUserEngagementStatisticsHandler<U, R> {
    unit_of_work: U,
    refresher: R,
}

impl<U, R> RefreshAdminUserEngagementStatisticsHandler<U, R> {
    pub fn new(unit_of_work: U, refresher: R) -> Self {
        Self {
            unit_of_work,
            refresher,
        }
    }
}

#[async_trait::async_trait]
impl<U, R> RefreshAdminUserEngagementStatisticsUseCase
    for RefreshAdminUserEngagementStatisticsHandler<U, R>
where
    U: UnitOfWork,
    R: AdminUserEngagementStatisticsRefresherFactory<U::Tx>,
{
    #[tracing::instrument(name = "refresh_admin_user_engagement_statistics", skip_all)]
    async fn execute(
        &self,
    ) -> Result<
        Option<AdminUserEngagementStatisticsRefresh>,
        RefreshAdminUserEngagementStatisticsError,
    > {
        let mut tx = self.unit_of_work.begin().await.map_err(|source| {
            RefreshAdminUserEngagementStatisticsError::BeginTransaction { source }
        })?;
        let refresh = self
            .refresher
            .in_transaction(&mut tx)
            .refresh_if_older_than(ADMIN_USER_ENGAGEMENT_STATISTICS_REFRESH_AGE)
            .await?;
        tx.commit().await.map_err(|source| {
            RefreshAdminUserEngagementStatisticsError::CommitTransaction { source }
        })?;

        Ok(refresh)
    }
}

impl From<AdminUserEngagementStatisticsRefreshError> for RefreshAdminUserEngagementStatisticsError {
    fn from(value: AdminUserEngagementStatisticsRefreshError) -> Self {
        match value {
            AdminUserEngagementStatisticsRefreshError::TemporarilyUnavailable { source } => {
                Self::RefresherTemporarilyUnavailable { source }
            }
            AdminUserEngagementStatisticsRefreshError::InvalidReadModel { source } => {
                Self::RefresherInvalidReadModel { source }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::error::static_error;
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::macros::datetime;

    #[derive(Default)]
    struct State {
        begins: usize,
        refreshes: usize,
        commits: usize,
        max_age: Option<Duration>,
    }

    struct FakeUnitOfWork {
        state: Arc<Mutex<State>>,
    }

    struct FakeTransaction {
        state: Arc<Mutex<State>>,
    }

    #[async_trait::async_trait]
    impl Transaction for FakeTransaction {
        async fn commit(self) -> Result<(), TransactionError> {
            lock(&self.state).commits += 1;
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl UnitOfWork for FakeUnitOfWork {
        type Tx = FakeTransaction;

        async fn begin(&self) -> Result<Self::Tx, TransactionError> {
            lock(&self.state).begins += 1;
            Ok(FakeTransaction {
                state: Arc::clone(&self.state),
            })
        }
    }

    #[derive(Clone, Copy)]
    enum Outcome {
        Due,
        Current,
        Unavailable,
    }

    struct FakeRefresherFactory {
        state: Arc<Mutex<State>>,
        outcome: Outcome,
    }

    struct FakeRefresher {
        state: Arc<Mutex<State>>,
        outcome: Outcome,
    }

    impl AdminUserEngagementStatisticsRefresherFactory<FakeTransaction> for FakeRefresherFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminUserEngagementStatisticsRefresher + 'tx {
            FakeRefresher {
                state: Arc::clone(&self.state),
                outcome: self.outcome,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminUserEngagementStatisticsRefresher for FakeRefresher {
        async fn refresh_if_older_than(
            &mut self,
            max_age: Duration,
        ) -> Result<
            Option<AdminUserEngagementStatisticsRefresh>,
            AdminUserEngagementStatisticsRefreshError,
        > {
            let mut state = lock(&self.state);
            state.refreshes += 1;
            state.max_age = Some(max_age);
            match self.outcome {
                Outcome::Due => Ok(Some(refresh())),
                Outcome::Current => Ok(None),
                Outcome::Unavailable => Err(
                    AdminUserEngagementStatisticsRefreshError::TemporarilyUnavailable {
                        source: static_error("database unavailable"),
                    },
                ),
            }
        }
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        match value.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn refresh() -> AdminUserEngagementStatisticsRefresh {
        AdminUserEngagementStatisticsRefresh {
            as_of: datetime!(2026-11-29 06:00 UTC),
            search_filter_matches: 42,
            active_search_filters: 3,
        }
    }

    async fn execute(
        outcome: Outcome,
    ) -> (
        Result<
            Option<AdminUserEngagementStatisticsRefresh>,
            RefreshAdminUserEngagementStatisticsError,
        >,
        Arc<Mutex<State>>,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let result = RefreshAdminUserEngagementStatisticsHandler::new(
            FakeUnitOfWork {
                state: Arc::clone(&state),
            },
            FakeRefresherFactory {
                state: Arc::clone(&state),
                outcome,
            },
        )
        .execute()
        .await;
        (result, state)
    }

    #[tokio::test]
    async fn should_commit_due_refresh_or_current_calculation_check() {
        for (outcome, expected) in [(Outcome::Due, Some(refresh())), (Outcome::Current, None)] {
            let (result, state) = execute(outcome).await;

            match result {
                Ok(refresh) => assert_eq!(expected, refresh),
                Err(error) => panic!("refresh failed: {error}"),
            }
            let state = lock(&state);
            assert_eq!(1, state.begins);
            assert_eq!(1, state.refreshes);
            assert_eq!(1, state.commits);
            assert_eq!(
                Some(ADMIN_USER_ENGAGEMENT_STATISTICS_REFRESH_AGE),
                state.max_age
            );
        }
    }

    #[tokio::test]
    async fn should_preserve_refresh_failure_without_committing() {
        let (result, state) = execute(Outcome::Unavailable).await;

        assert!(matches!(
            result,
            Err(RefreshAdminUserEngagementStatisticsError::RefresherTemporarilyUnavailable { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
