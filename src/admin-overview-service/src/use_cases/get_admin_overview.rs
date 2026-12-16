use crate::{
    admin_authorization::begin_admin_overview_read,
    history::{AdminDailyTrends, AdminHistoryDays, AdminOverviewWithHistory},
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory, AdminOverviewReader,
        AdminOverviewReaderFactory,
    },
    query_error::AdminOverviewQueryError,
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use user_service::ports::UserAdminReaderFactory;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverview {
    pub users: AdminOverviewUsers,
    pub search_filters: AdminOverviewSearchFilters,
    pub watchlist: AdminOverviewWatchlist,
    pub partnership_applications: AdminOverviewPartnershipApplications,
    pub content_notices: AdminOverviewContentNotices,
    pub parties_total: u64,
    pub listing_sources: AdminOverviewListingSources,
    pub partnerships_total: u64,
    pub product_listings: AdminOverviewProductListings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewUsers {
    pub total: u64,
    pub by_tier: AdminOverviewUserTierCounts,
    pub by_role: AdminOverviewUserRoleCounts,
    pub with_marketing_consent: u64,
    /// Users created in the 168 hours before the read.
    pub signups_last_7_days: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewSearchFilters {
    pub active: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewWatchlist {
    pub active_entries: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewUserTierCounts {
    pub free: u64,
    pub pro: u64,
    pub ultimate: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewUserRoleCounts {
    pub user: u64,
    pub admin: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewPartnershipApplications {
    pub total: u64,
    pub by_state: AdminOverviewPartnershipApplicationStateCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewPartnershipApplicationStateCounts {
    pub submitted: u64,
    pub in_review: u64,
    pub approved: u64,
    pub rejected: u64,
    pub withdrawn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewContentNotices {
    pub total: u64,
    pub by_state: AdminOverviewContentNoticeStateCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
/// `submitted` is the open review queue; `approved` and `rejected` are decided notices.
pub struct AdminOverviewContentNoticeStateCounts {
    pub submitted: u64,
    pub approved: u64,
    pub rejected: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewListingSources {
    pub total: u64,
    pub without_ingestion_method: u64,
    pub method_assignments: AdminOverviewListingSourceMethodAssignmentCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewListingSourceMethodAssignmentCounts {
    pub web_crawl: u64,
    pub shopify: u64,
    pub woocommerce: u64,
    pub partner_api: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewProductListings {
    pub total: u64,
    pub by_lifecycle: AdminOverviewProductListingLifecycleCounts,
    pub active_availability: AdminOverviewActiveListingAvailabilityCounts,
    pub active_without_availability: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewProductListingLifecycleCounts {
    pub active: u64,
    pub withdrawn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminOverviewActiveListingAvailabilityCounts {
    pub available: u64,
    pub in_stock: u64,
    pub limited_availability: u64,
    pub back_order: u64,
    pub made_to_order: u64,
    pub pre_order: u64,
    pub pre_sale: u64,
    pub unavailable: u64,
    pub reserved: u64,
    pub out_of_stock: u64,
    pub sold_out: u64,
}

/// The landing overview with the trends of the last [`AdminHistoryDays::DEFAULT`] closed days.
pub type AdminOverviewWithTrends = AdminOverviewWithHistory<AdminOverview, AdminDailyTrends>;

#[async_trait::async_trait]
pub trait GetAdminOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<AdminOverviewWithTrends, AdminOverviewQueryError>;
}

pub struct GetAdminOverviewHandler<U, R, H, A> {
    unit_of_work: U,
    reader: R,
    history: H,
    admins: A,
}

impl<U, R, H, A> GetAdminOverviewHandler<U, R, H, A> {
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
impl<U, R, H, A> GetAdminOverviewUseCase for GetAdminOverviewHandler<U, R, H, A>
where
    U: UnitOfWork,
    R: AdminOverviewReaderFactory<U::Tx>,
    H: AdminDailyStatisticsReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_overview",
        skip_all,
        fields(
            principal_type = context.principal.kind(),
            actor_id = tracing::field::Empty,
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<AdminOverviewWithTrends, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self.reader.in_transaction(&mut tx).read_overview().await?;
        let history = self
            .history
            .in_transaction(&mut tx)
            .read_daily_statistics(AdminHistoryDays::DEFAULT)
            .await?
            .map(AdminDailyTrends::from);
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
    use application::{
        error::static_error,
        operation_context::{CredentialCapability, Principal},
    };
    use std::sync::{Arc, Mutex};
    use user_core::{role::UserRole, user_id::UserId};
    use user_service::ports::UserAdminActorView;

    #[derive(Clone, Copy)]
    enum ReaderFailure {
        TemporarilyUnavailable,
    }

    #[derive(Clone)]
    struct FakeOverviewReaderFactory {
        state: SharedState,
        overview: AdminOverview,
        failure: Option<ReaderFailure>,
    }

    struct FakeOverviewReader {
        state: SharedState,
        overview: AdminOverview,
        failure: Option<ReaderFailure>,
    }

    impl AdminOverviewReaderFactory<FakeTransaction> for FakeOverviewReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeOverviewReader {
                state: Arc::clone(&self.state),
                overview: self.overview.clone(),
                failure: self.failure,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminOverviewReader for FakeOverviewReader {
        async fn read_overview(&mut self) -> Result<AdminOverview, AdminOverviewReadError> {
            lock(&self.state).reads += 1;
            match self.failure {
                Some(ReaderFailure::TemporarilyUnavailable) => {
                    Err(AdminOverviewReadError::TemporarilyUnavailable {
                        source: static_error("reader unavailable"),
                    })
                }
                None => Ok(self.overview.clone()),
            }
        }
    }

    fn handler(
        state: SharedState,
        overview: AdminOverview,
        actor: Option<UserAdminActorView>,
        reader_failure: Option<ReaderFailure>,
    ) -> GetAdminOverviewHandler<
        FakeUnitOfWork,
        FakeOverviewReaderFactory,
        FakeHistoryReaderFactory,
        FakeAdminReaderFactory,
    > {
        GetAdminOverviewHandler::new(
            FakeUnitOfWork::new(&state),
            FakeOverviewReaderFactory {
                state: Arc::clone(&state),
                overview,
                failure: reader_failure,
            },
            FakeHistoryReaderFactory::new(&state),
            FakeAdminReaderFactory { state, actor },
        )
    }

    #[tokio::test]
    async fn should_authorize_admin_and_commit_overview_read_with_default_trends() {
        let state = Arc::new(Mutex::new(State::default()));
        let expected = AdminOverview {
            users: AdminOverviewUsers {
                total: 3,
                ..Default::default()
            },
            ..Default::default()
        };

        let result = handler(
            Arc::clone(&state),
            expected.clone(),
            Some(admin_actor()),
            None,
        )
        .execute(&context(Principal::User(UserId::new())))
        .await;

        let read = match result {
            Ok(read) => read,
            Err(error) => panic!("overview read failed: {error}"),
        };
        assert_eq!(expected, read.overview);
        assert_eq!(history().map(AdminDailyTrends::from), read.history);
        let state = lock(&state);
        assert_eq!(1, state.begins);
        assert_eq!(1, state.admin_bindings);
        assert_eq!(1, state.admin_reads);
        assert_eq!(1, state.reader_bindings);
        assert_eq!(1, state.reads);
        assert_eq!(vec![AdminHistoryDays::DEFAULT.get()], state.history_reads);
        assert_eq!(1, state.commits);
    }

    #[tokio::test]
    async fn should_reject_non_admin_without_read_or_commit() {
        let state = Arc::new(Mutex::new(State::default()));
        let result = handler(Arc::clone(&state), AdminOverview::default(), None, None)
            .execute(&context(Principal::User(UserId::new())))
            .await;

        assert!(matches!(result, Err(AdminOverviewQueryError::Forbidden)));
        let state = lock(&state);
        assert_eq!(1, state.begins);
        assert_eq!(1, state.admin_reads);
        assert_eq!(0, state.reads);
        assert!(state.history_reads.is_empty());
        assert_eq!(0, state.commits);
    }

    #[tokio::test]
    async fn should_reject_anonymous_actor_as_unauthenticated() {
        let state = Arc::new(Mutex::new(State::default()));
        let result = handler(Arc::clone(&state), AdminOverview::default(), None, None)
            .execute(&context(Principal::Anonymous))
            .await;

        assert!(matches!(
            result,
            Err(AdminOverviewQueryError::AuthenticatedActorRequired)
        ));
        assert_eq!(0, lock(&state).reads);
    }

    #[tokio::test]
    async fn should_return_empty_overview_for_system_actor() {
        let state = Arc::new(Mutex::new(State::default()));
        let result = handler(Arc::clone(&state), AdminOverview::default(), None, None)
            .execute(&context(Principal::System))
            .await;

        let read = match result {
            Ok(read) => read,
            Err(error) => panic!("overview read failed: {error}"),
        };
        assert_eq!(AdminOverview::default(), read.overview);
        let state = lock(&state);
        assert_eq!(0, state.admin_reads);
        assert_eq!(1, state.reads);
        assert_eq!(1, state.commits);
    }

    #[tokio::test]
    async fn should_preserve_reader_failure_without_committing() {
        let state = Arc::new(Mutex::new(State::default()));
        let result = handler(
            Arc::clone(&state),
            AdminOverview::default(),
            None,
            Some(ReaderFailure::TemporarilyUnavailable),
        )
        .execute(&context(Principal::System))
        .await;

        assert!(matches!(
            result,
            Err(AdminOverviewQueryError::ReaderTemporarilyUnavailable { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
    #[tokio::test]
    async fn should_require_overview_scope_before_role_read_or_transaction() {
        for (capabilities, role, allowed) in [
            (std::collections::BTreeSet::new(), UserRole::Admin, false),
            (
                std::collections::BTreeSet::from([CredentialCapability::UsersRead]),
                UserRole::Admin,
                false,
            ),
            (
                std::collections::BTreeSet::from([CredentialCapability::AdminOverviewRead]),
                UserRole::User,
                false,
            ),
            (
                std::collections::BTreeSet::from([CredentialCapability::AdminOverviewRead]),
                UserRole::Admin,
                true,
            ),
        ] {
            let scoped = capabilities.contains(&CredentialCapability::AdminOverviewRead);
            let user_id = UserId::new();
            let state = Arc::new(Mutex::new(State::default()));
            let result = handler(
                Arc::clone(&state),
                AdminOverview::default(),
                Some(UserAdminActorView { user_id, role }),
                None,
            )
            .execute(&context(Principal::DelegatedUser {
                user_id,
                capabilities,
            }))
            .await;
            assert_eq!(allowed, result.is_ok());
            if !allowed {
                assert!(matches!(result, Err(AdminOverviewQueryError::Forbidden)));
            }
            let state = lock(&state);
            assert_eq!(usize::from(scoped), state.begins);
            assert_eq!(usize::from(scoped), state.admin_reads);
            assert_eq!(usize::from(allowed), state.reads);
        }
    }
}
