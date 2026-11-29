use crate::{
    admin_authorization::begin_admin_overview_read,
    ports::{AdminUserOverviewReader, AdminUserOverviewReaderFactory},
    query_error::AdminOverviewQueryError,
    use_cases::get_admin_overview::{AdminOverviewUserRoleCounts, AdminOverviewUserTierCounts},
    window_counts::AdminWindowCounts,
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use geo::CountryCode;
use localization::Language;
use money::Currency;
use user_service::ports::UserAdminReaderFactory;

/// Exact counts of the current Users, read live.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserOverview {
    pub accounts: AdminUserAccounts,
    pub marketing_consent: AdminUserMarketingConsent,
    pub engagement: AdminUserEngagement,
    pub preferences: AdminUserPreferences,
    pub deletions: AdminUserDeletions,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserAccounts {
    pub total: u64,
    pub by_tier: AdminOverviewUserTierCounts,
    pub by_role: AdminOverviewUserRoleCounts,
    pub suspended: u64,
    /// Users on a paid tier.
    pub paying: u64,
    /// Free users with a Stripe customer: churned subscriptions and abandoned checkouts.
    pub stripe_customers_on_free: u64,
    /// Users created in each window.
    pub signups: AdminWindowCounts,
}

/// The Users' current email-marketing consent. Email-only newsletter subscribers are no Users,
/// so they are not counted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserMarketingConsent {
    pub with_consent: u64,
    pub without_consent: u64,
    pub with_consent_by_tier: AdminOverviewUserTierCounts,
    /// Users whose consent is granted and last changed in each window.
    pub granted: AdminWindowCounts,
    /// Users whose consent is withdrawn and last changed in each window.
    pub withdrawn: AdminWindowCounts,
}

/// Which features the Users currently use; a User counts once per figure.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserEngagement {
    pub with_active_watchlist: u64,
    pub with_active_search_filter: u64,
    pub with_both: u64,
    pub with_neither: u64,
    /// Users with a connection to a third-party app, such as an MCP client.
    pub with_connected_app: u64,
    /// Users with a connected app that was last used in the 168 hours before the read.
    pub with_connected_app_used_last_7_days: u64,
    /// Users with a personal access token that has not expired.
    pub with_personal_access_token: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserPreferences {
    /// Users per preferred language, most users first.
    pub by_language: Vec<AdminLanguageCount>,
    pub without_language: u64,
    /// Users per preferred currency, most users first.
    pub by_currency: Vec<AdminCurrencyCount>,
    pub without_currency: u64,
    pub by_measurement_unit: AdminMeasurementUnitCounts,
    pub without_measurement_unit: u64,
    pub browsing_destination: AdminBrowsingDestinationCounts,
    pub showing_sensitive_content: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminLanguageCount {
    pub language: Language,
    pub users: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminCurrencyCount {
    pub currency: Currency,
    pub users: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminMeasurementUnitCounts {
    pub metric: u64,
    pub imperial: u64,
}

/// Where the Users browse from; the three parts add up to the Users.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminBrowsingDestinationCounts {
    /// Users browsing from one of their saved addresses.
    pub address: u64,
    /// Users browsing from a country, most users first.
    pub by_country: Vec<AdminCountryCount>,
    /// Users without a browsing destination.
    pub none: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminCountryCount {
    pub country: CountryCode,
    pub users: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminUserDeletions {
    /// Accounts deleted in each window.
    pub deleted: AdminWindowCounts,
    /// Deleted accounts whose identity-provider deletion has not completed yet.
    pub provider_deletion_pending: u64,
}

#[async_trait::async_trait]
pub trait GetAdminUserOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<AdminUserOverview, AdminOverviewQueryError>;
}

pub struct GetAdminUserOverviewHandler<U, R, A> {
    unit_of_work: U,
    reader: R,
    admins: A,
}

impl<U, R, A> GetAdminUserOverviewHandler<U, R, A> {
    pub fn new(unit_of_work: U, reader: R, admins: A) -> Self {
        Self {
            unit_of_work,
            reader,
            admins,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, A> GetAdminUserOverviewUseCase for GetAdminUserOverviewHandler<U, R, A>
where
    U: UnitOfWork,
    R: AdminUserOverviewReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_user_overview",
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
    ) -> Result<AdminUserOverview, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self
            .reader
            .in_transaction(&mut tx)
            .read_user_overview()
            .await?;
        tx.commit()
            .await
            .map_err(|source| AdminOverviewQueryError::CommitTransaction { source })?;

        Ok(overview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ports::AdminOverviewReadError,
        test_support::{
            FakeAdminReaderFactory, FakeTransaction, FakeUnitOfWork, SharedState, State,
            admin_actor, context, lock,
        },
    };
    use application::{error::static_error, operation_context::Principal};
    use std::sync::{Arc, Mutex};
    use user_core::user_id::UserId;

    struct FakeReaderFactory {
        state: SharedState,
        fails: bool,
    }

    struct FakeReader {
        state: SharedState,
        fails: bool,
    }

    impl AdminUserOverviewReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminUserOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminUserOverviewReader for FakeReader {
        async fn read_user_overview(
            &mut self,
        ) -> Result<AdminUserOverview, AdminOverviewReadError> {
            lock(&self.state).reads += 1;
            if self.fails {
                return Err(AdminOverviewReadError::TemporarilyUnavailable {
                    source: static_error("users unavailable"),
                });
            }
            Ok(overview())
        }
    }

    fn overview() -> AdminUserOverview {
        AdminUserOverview {
            accounts: AdminUserAccounts {
                total: 5,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    async fn execute(
        reader_fails: bool,
    ) -> (
        Result<AdminUserOverview, AdminOverviewQueryError>,
        SharedState,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let result = GetAdminUserOverviewHandler::new(
            FakeUnitOfWork::new(&state),
            FakeReaderFactory {
                state: Arc::clone(&state),
                fails: reader_fails,
            },
            FakeAdminReaderFactory {
                state: Arc::clone(&state),
                actor: Some(admin_actor()),
            },
        )
        .execute(&context(Principal::User(UserId::new())))
        .await;
        (result, state)
    }

    #[tokio::test]
    async fn should_read_user_overview_in_admin_transaction() {
        let (result, state) = execute(false).await;

        match result {
            Ok(read) => assert_eq!(overview(), read),
            Err(error) => panic!("overview read failed: {error}"),
        }
        let state = lock(&state);
        assert_eq!(1, state.begins);
        assert_eq!(1, state.admin_reads);
        assert_eq!(1, state.reads);
        assert_eq!(1, state.commits);
    }

    #[tokio::test]
    async fn should_preserve_reader_failure_without_committing() {
        let (result, state) = execute(true).await;

        assert!(matches!(
            result,
            Err(AdminOverviewQueryError::ReaderTemporarilyUnavailable { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
