use crate::{
    admin_authorization::begin_admin_overview_read,
    count_distribution::AdminCountDistribution,
    history::{AdminDailyWatchlistStatistics, AdminHistoryDays, AdminOverviewWithHistory},
    listing_source_type_breakdown::ByListingSourceType,
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory,
        AdminWatchlistOverviewReader, AdminWatchlistOverviewReaderFactory,
    },
    query_error::AdminOverviewQueryError,
    tier_quotas::AdminTierQuotas,
    use_cases::get_admin_overview::{
        AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
    },
    window_counts::AdminWindowCounts,
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use time::OffsetDateTime;
use user_service::ports::UserAdminReaderFactory;

/// Watchlist counts read live, and watchlist alerts from the latest stored calculation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AdminWatchlistOverview {
    pub entries: AdminWatchlistEntryCounts,
    pub per_user: AdminWatchlistPerUser,
    pub watched_listings: AdminWatchedListings,
    /// `None` until the first calculation is stored.
    pub alerts: Option<AdminWatchlistAlerts>,
}

/// Exact counts of the current watchlist entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminWatchlistEntryCounts {
    pub total: u64,
    pub by_state: AdminWatchlistStateCounts,
    pub active_with_notifications: u64,
    /// Entries created in each window, whatever their state now.
    pub created: AdminWindowCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminWatchlistStateCounts {
    pub active: u64,
    pub inactive_by_user: u64,
    pub inactive_by_restricted_plan: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AdminWatchlistPerUser {
    /// Over the users with at least one active entry.
    pub active_entries_per_user: AdminCountDistribution,
    /// Users whose active entries reach their tier's limit; zero for a tier without a limit.
    pub users_at_quota: AdminOverviewUserTierCounts,
}

/// The ProductListings with at least one active watchlist entry, counted once each.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminWatchedListings {
    pub total: u64,
    pub by_lifecycle: AdminOverviewProductListingLifecycleCounts,
    /// Active listings whose availability is sold out, unavailable or out of stock.
    pub active_sold_or_unavailable: u64,
    pub by_source_type: ByListingSourceType<u64>,
    pub with_multiple_watchers: u64,
    /// The most active entries of one listing; zero without watched listings.
    pub max_watchers: u64,
}

/// Watchlist notifications kept at `as_of`, by the window before `as_of` they were created in.
/// Notifications that users deleted, or that were removed with their account, are not counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminWatchlistAlerts {
    pub as_of: OffsetDateTime,
    pub price_changed: AdminWindowCounts,
    pub availability_changed: AdminWindowCounts,
}

/// The live overview with the history of its daily figures.
pub type AdminWatchlistOverviewWithHistory =
    AdminOverviewWithHistory<AdminWatchlistOverview, AdminDailyWatchlistStatistics>;

#[async_trait::async_trait]
pub trait GetAdminWatchlistOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        history_days: AdminHistoryDays,
    ) -> Result<AdminWatchlistOverviewWithHistory, AdminOverviewQueryError>;
}

pub struct GetAdminWatchlistOverviewHandler<U, R, H, A> {
    unit_of_work: U,
    reader: R,
    history: H,
    admins: A,
}

impl<U, R, H, A> GetAdminWatchlistOverviewHandler<U, R, H, A> {
    pub fn new(unit_of_work: U, reader: R, history: H, admins: A) -> Self {
        Self {
            unit_of_work,
            reader,
            history,
            admins,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, H, A> GetAdminWatchlistOverviewUseCase for GetAdminWatchlistOverviewHandler<U, R, H, A>
where
    U: UnitOfWork,
    R: AdminWatchlistOverviewReaderFactory<U::Tx>,
    H: AdminDailyStatisticsReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_watchlist_overview",
        skip_all,
        fields(
            principal_type = context.principal.kind(),
            actor_id = tracing::field::Empty,
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
            history_days = history_days.get(),
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        history_days: AdminHistoryDays,
    ) -> Result<AdminWatchlistOverviewWithHistory, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self
            .reader
            .in_transaction(&mut tx)
            .read_watchlist_overview(AdminTierQuotas::active_watchlist_entries())
            .await?;
        let history = self
            .history
            .in_transaction(&mut tx)
            .read_daily_statistics(history_days)
            .await?
            .map(|day| day.watchlist);
        tx.commit()
            .await
            .map_err(|source| AdminOverviewQueryError::CommitTransaction { source })?;

        Ok(AdminOverviewWithHistory { overview, history })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ports::AdminOverviewReadError,
        test_support::{
            FakeAdminReaderFactory, FakeHistoryReaderFactory, FakeTransaction, FakeUnitOfWork,
            SharedState, State, admin_actor, context, history, lock,
        },
    };
    use application::{error::static_error, operation_context::Principal};
    use std::sync::{Arc, Mutex};
    use user_core::user_id::UserId;

    struct FakeReaderFactory {
        state: SharedState,
        quotas: Arc<Mutex<Option<AdminTierQuotas>>>,
        fails: bool,
    }

    struct FakeReader {
        state: SharedState,
        quotas: Arc<Mutex<Option<AdminTierQuotas>>>,
        fails: bool,
    }

    impl AdminWatchlistOverviewReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminWatchlistOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                quotas: Arc::clone(&self.quotas),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminWatchlistOverviewReader for FakeReader {
        async fn read_watchlist_overview(
            &mut self,
            quotas: AdminTierQuotas,
        ) -> Result<AdminWatchlistOverview, AdminOverviewReadError> {
            lock(&self.state).reads += 1;
            *lock(&self.quotas) = Some(quotas);
            if self.fails {
                return Err(AdminOverviewReadError::InvalidReadModel {
                    source: static_error("invalid statistics"),
                });
            }
            Ok(overview())
        }
    }

    fn overview() -> AdminWatchlistOverview {
        AdminWatchlistOverview {
            entries: AdminWatchlistEntryCounts {
                total: 4,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    async fn execute(
        reader_fails: bool,
    ) -> (
        Result<AdminWatchlistOverviewWithHistory, AdminOverviewQueryError>,
        SharedState,
        Option<AdminTierQuotas>,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let quotas = Arc::new(Mutex::new(None));
        let result = GetAdminWatchlistOverviewHandler::new(
            FakeUnitOfWork::new(&state),
            FakeReaderFactory {
                state: Arc::clone(&state),
                quotas: Arc::clone(&quotas),
                fails: reader_fails,
            },
            FakeHistoryReaderFactory::new(&state),
            FakeAdminReaderFactory {
                state: Arc::clone(&state),
                actor: Some(admin_actor()),
            },
        )
        .execute(
            &context(Principal::User(UserId::new())),
            AdminHistoryDays::DEFAULT,
        )
        .await;
        let quotas = *lock(&quotas);
        (result, state, quotas)
    }

    #[tokio::test]
    async fn should_read_with_the_watchlist_limits_in_admin_transaction() {
        let (result, state, quotas) = execute(false).await;

        match result {
            Ok(read) => assert_eq!(
                AdminOverviewWithHistory {
                    overview: overview(),
                    history: history().map(|day| day.watchlist),
                },
                read
            ),
            Err(error) => panic!("overview read failed: {error}"),
        }
        assert_eq!(Some(AdminTierQuotas::active_watchlist_entries()), quotas);
        let state = lock(&state);
        assert_eq!(1, state.begins);
        assert_eq!(1, state.admin_reads);
        assert_eq!(1, state.reads);
        assert_eq!(vec![AdminHistoryDays::DEFAULT.get()], state.history_reads);
        assert_eq!(1, state.commits);
    }

    #[tokio::test]
    async fn should_preserve_reader_failure_without_committing() {
        let (result, state, _) = execute(true).await;

        assert!(matches!(
            result,
            Err(AdminOverviewQueryError::ReaderInvalidReadModel { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
