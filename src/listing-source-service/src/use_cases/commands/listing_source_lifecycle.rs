use crate::admin_authorization::{ListingSourceAdminError, authorize_listing_source_admin};
use crate::listing_source_lifecycle::{
    ChangeListingSourceLifecycleError, ListingSourceLifecycleChange,
    ListingSourceLifecycleChangeResult, change_listing_source_lifecycle,
};
use crate::ports::{
    ListingSourceListingJobError, ListingSourceListingJobsFactory, ListingSourceRepositoryError,
    ListingSourceRepositoryFactory, ListingSourceStorageVersion,
};
use application::{
    error::BoxError,
    operation_context::{CredentialCapability, OperationContext, Principal},
    transaction::{Transaction, UnitOfWork},
};
use listing_source_core::{
    ListingSourceId, ListingSourceWithdrawal, ListingSourceWithdrawalReason,
};
use time::OffsetDateTime;
use user_core::user_id::UserId;
use user_service::use_cases::queries::check_user_admin::CheckUserAdminUseCase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingSourceLifecycleCommand {
    pub listing_source_id: ListingSourceId,
    pub expected_version: ListingSourceStorageVersion,
}

#[derive(Debug, thiserror::Error)]
pub enum ListingSourceLifecycleError {
    #[error("authenticated actor required to change a listing source lifecycle")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("listing source not found")]
    NotFound,
    #[error("listing source version is stale")]
    ConcurrencyConflict,
    #[error("temporary listing source persistence failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted listing source state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal listing source failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin listing source lifecycle transaction")]
    BeginTransactionFailed(#[source] BoxError),
    #[error("failed to commit listing source lifecycle transaction")]
    CommitTransactionFailed(#[source] BoxError),
}

/// Takes a provider off Aura Historia without deleting anything: the source is hidden publicly,
/// ingestion is refused with its configuration kept, and a background job withdraws its
/// listings. The reason is `ADMIN`; a content notice decision withdraws through
/// [`change_listing_source_lifecycle`] in its own transaction.
#[async_trait::async_trait]
pub trait WithdrawListingSourceUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: ListingSourceLifecycleCommand,
    ) -> Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError>;
}

/// Lists a withdrawn provider again; a background job restores the listings its withdrawal
/// withdrew, and ingestion resumes with the unchanged configuration.
#[async_trait::async_trait]
pub trait ReinstateListingSourceUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: ListingSourceLifecycleCommand,
    ) -> Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError>;
}

pub struct ListingSourceLifecycleHandler<U, S, J, A> {
    unit_of_work: U,
    sources: S,
    jobs: J,
    check_user_admin: A,
}

impl<U, S, J, A> ListingSourceLifecycleHandler<U, S, J, A> {
    pub fn new(unit_of_work: U, sources: S, jobs: J, check_user_admin: A) -> Self {
        Self {
            unit_of_work,
            sources,
            jobs,
            check_user_admin,
        }
    }
}

impl<U, S, J, A> ListingSourceLifecycleHandler<U, S, J, A>
where
    U: UnitOfWork,
    S: ListingSourceRepositoryFactory<U::Tx>,
    J: ListingSourceListingJobsFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    /// Authorizes the deciding administrator, then applies the change built for them.
    async fn change(
        &self,
        context: &OperationContext,
        command: ListingSourceLifecycleCommand,
        change: impl FnOnce(UserId) -> ListingSourceLifecycleChange,
    ) -> Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError> {
        authorize_listing_source_admin(
            context,
            &self.check_user_admin,
            CredentialCapability::ListingSourcesWrite,
        )
        .await?;
        let decided_by = deciding_admin(&context.principal)?;
        let mut tx = self.unit_of_work.begin().await.map_err(|source| {
            ListingSourceLifecycleError::BeginTransactionFailed(Box::new(source))
        })?;
        let result = change_listing_source_lifecycle(
            &mut tx,
            &self.sources,
            &self.jobs,
            command.listing_source_id,
            command.expected_version,
            change(decided_by),
        )
        .await?;
        tx.commit().await.map_err(|source| {
            ListingSourceLifecycleError::CommitTransactionFailed(Box::new(source))
        })?;
        Ok(result)
    }
}

#[async_trait::async_trait]
impl<U, S, J, A> WithdrawListingSourceUseCase for ListingSourceLifecycleHandler<U, S, J, A>
where
    U: UnitOfWork,
    S: ListingSourceRepositoryFactory<U::Tx>,
    J: ListingSourceListingJobsFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "withdraw_listing_source",
        skip_all,
        fields(
            listing_source_id = %command.listing_source_id,
            expected_version = %command.expected_version,
            principal_type = context.principal.kind(),
            actor_id = %context.principal.label(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        command: ListingSourceLifecycleCommand,
    ) -> Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError> {
        let result = self
            .change(context, command, |withdrawn_by| {
                ListingSourceLifecycleChange::Withdraw(ListingSourceWithdrawal {
                    reason: ListingSourceWithdrawalReason::Admin,
                    withdrawn_at: OffsetDateTime::now_utc(),
                    withdrawn_by,
                })
            })
            .await?;
        log_change("listing_source.withdrawn", context, &result);
        Ok(result)
    }
}

#[async_trait::async_trait]
impl<U, S, J, A> ReinstateListingSourceUseCase for ListingSourceLifecycleHandler<U, S, J, A>
where
    U: UnitOfWork,
    S: ListingSourceRepositoryFactory<U::Tx>,
    J: ListingSourceListingJobsFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "reinstate_listing_source",
        skip_all,
        fields(
            listing_source_id = %command.listing_source_id,
            expected_version = %command.expected_version,
            principal_type = context.principal.kind(),
            actor_id = %context.principal.label(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        command: ListingSourceLifecycleCommand,
    ) -> Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError> {
        let result = self
            .change(context, command, |_| {
                ListingSourceLifecycleChange::Reinstate
            })
            .await?;
        log_change("listing_source.reinstated", context, &result);
        Ok(result)
    }
}

/// A lifecycle change is an administrator's decision, recorded with their identity; internal
/// principals have none to record.
fn deciding_admin(principal: &Principal) -> Result<UserId, ListingSourceLifecycleError> {
    match principal {
        Principal::User(user_id) | Principal::DelegatedUser { user_id, .. } => Ok(*user_id),
        Principal::Service(_) | Principal::System => Err(ListingSourceLifecycleError::Forbidden),
        Principal::Anonymous => Err(ListingSourceLifecycleError::AuthenticatedActorRequired),
    }
}

fn log_change(
    event: &'static str,
    context: &OperationContext,
    result: &ListingSourceLifecycleChangeResult,
) {
    tracing::info!(
        event,
        actor_type = context.principal.kind(),
        actor_id = %context.principal.label(),
        listing_source_id = %result.listing_source_id,
        result_version = %result.version,
        lifecycle = result.lifecycle.as_str(),
        changed = result.outcome.changed(),
        outcome = "success",
    );
}

impl From<ListingSourceAdminError> for ListingSourceLifecycleError {
    fn from(error: ListingSourceAdminError) -> Self {
        match error {
            ListingSourceAdminError::AuthenticatedActorRequired => Self::AuthenticatedActorRequired,
            ListingSourceAdminError::Forbidden => Self::Forbidden,
            ListingSourceAdminError::TemporarilyUnavailable { source }
            | ListingSourceAdminError::Transaction { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ListingSourceAdminError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<ChangeListingSourceLifecycleError> for ListingSourceLifecycleError {
    fn from(error: ChangeListingSourceLifecycleError) -> Self {
        match error {
            ChangeListingSourceLifecycleError::NotFound => Self::NotFound,
            ChangeListingSourceLifecycleError::ConcurrencyConflict
            | ChangeListingSourceLifecycleError::Repository(
                ListingSourceRepositoryError::ConcurrencyConflict,
            ) => Self::ConcurrencyConflict,
            ChangeListingSourceLifecycleError::Repository(
                ListingSourceRepositoryError::TemporarilyUnavailable { source },
            )
            | ChangeListingSourceLifecycleError::Jobs(
                ListingSourceListingJobError::TemporarilyUnavailable { source },
            ) => Self::TemporarilyUnavailable { source },
            ChangeListingSourceLifecycleError::Repository(
                ListingSourceRepositoryError::InvalidPersistedState { source },
            ) => Self::InvalidPersistedState { source },
            ChangeListingSourceLifecycleError::Repository(
                ListingSourceRepositoryError::SlugConflict { source }
                | ListingSourceRepositoryError::ShopifyDomainConflict { source }
                | ListingSourceRepositoryError::Internal { source },
            )
            | ChangeListingSourceLifecycleError::Jobs(ListingSourceListingJobError::Internal {
                source,
            }) => Self::Internal { source },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing_source_lifecycle::tests::{Fakes, stored_source};
    use application::operation_context::{CorrelationId, RequestId};
    use application::transaction::TransactionError;
    use listing_source_core::ListingSourceLifecycle;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};
    use user_service::use_cases::queries::check_user_admin::{
        CheckUserAdminError, CheckUserAdminRequest, CheckUserAdminResult,
    };

    #[derive(Clone, Default)]
    struct Commits(Arc<Mutex<usize>>);

    struct Tx(Commits);

    #[async_trait::async_trait]
    impl Transaction for Tx {
        async fn commit(self) -> Result<(), TransactionError> {
            *self
                .0
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) += 1;
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl UnitOfWork for Commits {
        type Tx = Tx;

        async fn begin(&self) -> Result<Tx, TransactionError> {
            Ok(Tx(self.clone()))
        }
    }

    struct Admin(bool);

    #[async_trait::async_trait]
    impl CheckUserAdminUseCase for Admin {
        async fn execute(
            &self,
            _: &OperationContext,
            _: CheckUserAdminRequest,
        ) -> Result<CheckUserAdminResult, CheckUserAdminError> {
            if self.0 {
                Ok(CheckUserAdminResult)
            } else {
                Err(CheckUserAdminError::Forbidden)
            }
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("lifecycle-test"),
            correlation_id: CorrelationId::new("lifecycle-test"),
        }
    }

    fn admin(user_id: UserId) -> Principal {
        Principal::DelegatedUser {
            user_id,
            capabilities: BTreeSet::from([CredentialCapability::ListingSourcesWrite]),
        }
    }

    fn handler(
        fakes: &Fakes,
        commits: &Commits,
        is_admin: bool,
    ) -> impl WithdrawListingSourceUseCase + ReinstateListingSourceUseCase {
        ListingSourceLifecycleHandler::new(
            commits.clone(),
            fakes.clone(),
            fakes.clone(),
            Admin(is_admin),
        )
    }

    #[tokio::test]
    async fn should_record_an_admin_withdrawal_by_the_deciding_admin_and_commit_it() {
        let stored = stored_source();
        let command = ListingSourceLifecycleCommand {
            listing_source_id: stored.source.id(),
            expected_version: stored.version,
        };
        let fakes = Fakes::with(stored);
        let commits = Commits::default();
        let decided_by = UserId::new();

        let result = WithdrawListingSourceUseCase::execute(
            &handler(&fakes, &commits, true),
            &context(admin(decided_by)),
            command,
        )
        .await
        .unwrap_or_else(|error| panic!("withdraw: {error}"));

        assert_eq!(ListingSourceLifecycle::Withdrawn, result.lifecycle);
        let state = fakes.state();
        let withdrawal = state.updated[0]
            .0
            .withdrawal()
            .copied()
            .unwrap_or_else(|| panic!("source should be withdrawn"));
        assert_eq!(ListingSourceWithdrawalReason::Admin, withdrawal.reason);
        assert_eq!(decided_by, withdrawal.withdrawn_by);
        assert_eq!(vec![command.listing_source_id], state.scheduled);
        assert_eq!(1, *commits.0.lock().unwrap_or_else(|p| p.into_inner()));
    }

    #[tokio::test]
    async fn should_reinstate_through_the_same_admin_decision() {
        let mut stored = stored_source();
        stored.source.withdraw(ListingSourceWithdrawal {
            reason: ListingSourceWithdrawalReason::Admin,
            withdrawn_at: OffsetDateTime::UNIX_EPOCH,
            withdrawn_by: UserId::new(),
        });
        let command = ListingSourceLifecycleCommand {
            listing_source_id: stored.source.id(),
            expected_version: stored.version,
        };
        let fakes = Fakes::with(stored);
        let commits = Commits::default();

        let result = ReinstateListingSourceUseCase::execute(
            &handler(&fakes, &commits, true),
            &context(admin(UserId::new())),
            command,
        )
        .await
        .unwrap_or_else(|error| panic!("reinstate: {error}"));

        assert_eq!(ListingSourceLifecycle::Active, result.lifecycle);
        assert_eq!(vec![command.listing_source_id], fakes.state().scheduled);
    }

    #[tokio::test]
    async fn should_refuse_without_reading_the_source_when_no_admin_decides() {
        let stored = stored_source();
        let command = ListingSourceLifecycleCommand {
            listing_source_id: stored.source.id(),
            expected_version: stored.version,
        };
        for (principal, is_admin, internal_principal) in [
            (admin(UserId::new()), false, false),
            (
                Principal::DelegatedUser {
                    user_id: UserId::new(),
                    capabilities: BTreeSet::from([CredentialCapability::ListingSourcesRead]),
                },
                true,
                false,
            ),
            (Principal::Service("ops".to_owned()), true, true),
            (Principal::System, true, true),
        ] {
            let fakes = Fakes::with(stored.clone());
            let commits = Commits::default();

            let result = WithdrawListingSourceUseCase::execute(
                &handler(&fakes, &commits, is_admin),
                &context(principal),
                command,
            )
            .await;

            assert!(
                matches!(result, Err(ListingSourceLifecycleError::Forbidden)),
                "internal principal {internal_principal}: {result:?}"
            );
            assert_eq!(0, fakes.state().locked);
        }
    }

    #[tokio::test]
    async fn should_map_a_stale_version_to_a_conflict_without_committing() {
        let stored = stored_source();
        let command = ListingSourceLifecycleCommand {
            listing_source_id: stored.source.id(),
            expected_version: ListingSourceStorageVersion::try_from(7_i64)
                .unwrap_or_else(|error| panic!("test version: {error}")),
        };
        let fakes = Fakes::with(stored);
        let commits = Commits::default();

        let result = WithdrawListingSourceUseCase::execute(
            &handler(&fakes, &commits, true),
            &context(admin(UserId::new())),
            command,
        )
        .await;

        assert!(matches!(
            result,
            Err(ListingSourceLifecycleError::ConcurrencyConflict)
        ));
        assert_eq!(0, *commits.0.lock().unwrap_or_else(|p| p.into_inner()));
    }
}
