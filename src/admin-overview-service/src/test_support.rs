//! Fakes shared by the admin overview use case tests.

use crate::{
    history::{
        AdminDailyListingSourceStatistics, AdminDailyProductListingCoverage,
        AdminDailyProductListingStatistics, AdminDailySearchFilterStatistics, AdminDailyStatistics,
        AdminDailyUserStatistics, AdminDailyWatchlistStatistics, AdminHistory, AdminHistoryDay,
        AdminHistoryDays,
    },
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory, AdminOverviewReadError,
    },
    use_cases::{
        get_admin_overview::AdminOverviewProductListingLifecycleCounts,
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        get_admin_search_filter_overview::AdminSearchFilterStateCounts,
        get_admin_watchlist_overview::AdminWatchlistStateCounts,
    },
};
use application::{
    error::static_error,
    operation_context::{CorrelationId, OperationContext, Principal, RequestId},
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use std::sync::{Arc, Mutex, MutexGuard};
use time::macros::{date, datetime};
use user_core::{role::UserRole, user_id::UserId};
use user_service::ports::{
    UserAdminActorView, UserAdminReadError, UserAdminReader, UserAdminReaderFactory,
};

/// What a use case did with its transaction, the admin check and its readers.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) begins: usize,
    pub(crate) commits: usize,
    pub(crate) admin_bindings: usize,
    pub(crate) admin_reads: usize,
    pub(crate) reader_bindings: usize,
    pub(crate) reads: usize,
    /// The days of each history read.
    pub(crate) history_reads: Vec<u16>,
}

pub(crate) type SharedState = Arc<Mutex<State>>;

#[derive(Clone)]
pub(crate) struct FakeUnitOfWork {
    pub(crate) state: SharedState,
    pub(crate) begin_fails: bool,
    pub(crate) commit_fails: bool,
}

impl FakeUnitOfWork {
    pub(crate) fn new(state: &SharedState) -> Self {
        Self {
            state: Arc::clone(state),
            begin_fails: false,
            commit_fails: false,
        }
    }
}

pub(crate) struct FakeTransaction {
    state: SharedState,
    commit_fails: bool,
}

#[async_trait::async_trait]
impl Transaction for FakeTransaction {
    async fn commit(self) -> Result<(), TransactionError> {
        if self.commit_fails {
            return Err(TransactionError::CommitFailed(static_error(
                "test transaction failure",
            )));
        }
        lock(&self.state).commits += 1;
        Ok(())
    }
}

#[async_trait::async_trait]
impl UnitOfWork for FakeUnitOfWork {
    type Tx = FakeTransaction;

    async fn begin(&self) -> Result<Self::Tx, TransactionError> {
        if self.begin_fails {
            return Err(TransactionError::BeginFailed(static_error(
                "test transaction failure",
            )));
        }
        lock(&self.state).begins += 1;
        Ok(FakeTransaction {
            state: Arc::clone(&self.state),
            commit_fails: self.commit_fails,
        })
    }
}

#[derive(Clone)]
pub(crate) struct FakeAdminReaderFactory {
    pub(crate) state: SharedState,
    pub(crate) actor: Option<UserAdminActorView>,
}

struct FakeAdminReader {
    state: SharedState,
    actor: Option<UserAdminActorView>,
}

impl UserAdminReaderFactory<FakeTransaction> for FakeAdminReaderFactory {
    fn in_transaction<'tx>(&'tx self, _tx: &'tx mut FakeTransaction) -> impl UserAdminReader + 'tx {
        lock(&self.state).admin_bindings += 1;
        FakeAdminReader {
            state: Arc::clone(&self.state),
            actor: self.actor.clone(),
        }
    }
}

#[async_trait::async_trait]
impl UserAdminReader for FakeAdminReader {
    async fn find_admin_actor(
        &mut self,
        _user_id: UserId,
    ) -> Result<Option<UserAdminActorView>, UserAdminReadError> {
        lock(&self.state).admin_reads += 1;
        Ok(self.actor.clone())
    }
}

/// Reads [`history`], or fails temporarily.
pub(crate) struct FakeHistoryReaderFactory {
    pub(crate) state: SharedState,
    pub(crate) fails: bool,
}

impl FakeHistoryReaderFactory {
    pub(crate) fn new(state: &SharedState) -> Self {
        Self {
            state: Arc::clone(state),
            fails: false,
        }
    }
}

struct FakeHistoryReader {
    state: SharedState,
    fails: bool,
}

impl AdminDailyStatisticsReaderFactory<FakeTransaction> for FakeHistoryReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        _tx: &'tx mut FakeTransaction,
    ) -> impl AdminDailyStatisticsReader + 'tx {
        FakeHistoryReader {
            state: Arc::clone(&self.state),
            fails: self.fails,
        }
    }
}

#[async_trait::async_trait]
impl AdminDailyStatisticsReader for FakeHistoryReader {
    async fn read_daily_statistics(
        &mut self,
        days: AdminHistoryDays,
    ) -> Result<AdminHistory<AdminDailyStatistics>, AdminOverviewReadError> {
        lock(&self.state).history_reads.push(days.get());
        if self.fails {
            return Err(AdminOverviewReadError::TemporarilyUnavailable {
                source: static_error("history unavailable"),
            });
        }
        Ok(history())
    }
}

/// A history with one recorded day whose figures differ per part.
pub(crate) fn history() -> AdminHistory<AdminDailyStatistics> {
    AdminHistory {
        from: date!(2026 - 11 - 04),
        to: date!(2026 - 12 - 03),
        days: vec![AdminHistoryDay {
            day: date!(2026 - 12 - 03),
            as_of: datetime!(2026-12-04 00:00:02 UTC),
            statistics: AdminDailyStatistics {
                users: AdminDailyUserStatistics {
                    total: 11,
                    signups: 2,
                    ..Default::default()
                },
                search_filters: AdminDailySearchFilterStatistics {
                    total: 7,
                    by_state: AdminSearchFilterStateCounts {
                        active: 5,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                watchlist: AdminDailyWatchlistStatistics {
                    total: 13,
                    by_state: AdminWatchlistStateCounts {
                        active: 9,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                listing_sources: AdminDailyListingSourceStatistics {
                    total: 3,
                    ..Default::default()
                },
                product_listings: AdminDailyProductListingStatistics {
                    total: 40,
                    by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                        active: 31,
                        withdrawn: 9,
                    },
                    created: 4,
                    coverage: AdminDailyProductListingCoverage {
                        measurement: AdminProductListingMeasurement::Exact,
                        images: 0.5,
                        availability: 1.0,
                        embedding: 0.25,
                    },
                },
            },
        }],
    }
}

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    match value.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) fn context(principal: Principal) -> OperationContext {
    OperationContext {
        principal,
        request_id: RequestId::new("request"),
        correlation_id: CorrelationId::new("correlation"),
    }
}

pub(crate) fn admin_actor() -> UserAdminActorView {
    UserAdminActorView {
        user_id: UserId::new(),
        role: UserRole::Admin,
    }
}
