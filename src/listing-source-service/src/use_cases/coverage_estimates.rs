//! Administrators' estimates of eligible ListingSources per country and type. The public
//! coverage reads them next to its monitored counts; the note stays administrative.
use crate::ports::{
    CoverageEstimatePersistenceError, ListingSourceCoverageEstimateReader,
    ListingSourceCoverageEstimateReaderFactory, ListingSourceCoverageEstimateRepository,
    ListingSourceCoverageEstimateRepositoryFactory,
};
use application::{
    error::BoxError,
    operation_context::{
        CredentialAuthorizationError, CredentialCapability, OperationContext, Principal,
    },
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use geo::CountryCode;
use listing_source_core::{
    CoverageEstimateNote, EstimatedEligibleByType, ListingSourceCoverageEstimate, ListingSourceType,
};
use time::OffsetDateTime;
use user_service::use_cases::queries::check_user_admin::{
    CheckUserAdminError, CheckUserAdminRequest, CheckUserAdminUseCase,
};

/// A country's estimates as administrators see them, with the time of their last change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingSourceCoverageEstimateDetails {
    pub country: CountryCode,
    pub estimates: EstimatedEligibleByType,
    pub note: CoverageEstimateNote,
    pub estimated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceCoverageEstimateCommand {
    pub estimate: ListingSourceCoverageEstimate,
}

/// What a removal deletes: the country's whole estimate, or only one type's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageEstimateRemoval {
    Country(CountryCode),
    Type(CountryCode, ListingSourceType),
}

#[derive(Debug, thiserror::Error)]
pub enum CoverageEstimateError {
    #[error("authenticated actor required")]
    AuthenticationRequired,
    #[error("coverage estimate operation not permitted")]
    Forbidden,
    #[error("coverage estimate not found")]
    NotFound,
    #[error("temporary coverage estimate persistence failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted coverage estimate")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal coverage estimate failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("coverage estimate transaction failed")]
    Transaction(
        #[from]
        #[source]
        TransactionError,
    ),
}

impl From<CoverageEstimatePersistenceError> for CoverageEstimateError {
    fn from(value: CoverageEstimatePersistenceError) -> Self {
        match value {
            CoverageEstimatePersistenceError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            CoverageEstimatePersistenceError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
        }
    }
}

#[async_trait::async_trait]
pub trait ListCoverageEstimatesUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<Vec<ListingSourceCoverageEstimateDetails>, CoverageEstimateError>;
}

#[async_trait::async_trait]
pub trait ReplaceCoverageEstimateUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: ReplaceCoverageEstimateCommand,
    ) -> Result<ListingSourceCoverageEstimateDetails, CoverageEstimateError>;
}

#[async_trait::async_trait]
pub trait RemoveCoverageEstimateUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        removal: CoverageEstimateRemoval,
    ) -> Result<(), CoverageEstimateError>;
}

pub struct ListCoverageEstimatesHandler<U, R, A> {
    unit_of_work: U,
    reader: R,
    check_user_admin: A,
}

impl<U, R, A> ListCoverageEstimatesHandler<U, R, A> {
    pub fn new(unit_of_work: U, reader: R, check_user_admin: A) -> Self {
        Self {
            unit_of_work,
            reader,
            check_user_admin,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, A> ListCoverageEstimatesUseCase for ListCoverageEstimatesHandler<U, R, A>
where
    U: UnitOfWork,
    R: ListingSourceCoverageEstimateReaderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "list_listing_source_coverage_estimates",
        skip_all,
        fields(
            principal_type = context.principal.kind(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<Vec<ListingSourceCoverageEstimateDetails>, CoverageEstimateError> {
        ensure_admin(
            context,
            &self.check_user_admin,
            CredentialCapability::ListingSourcesRead,
        )
        .await?;
        let mut tx = self.unit_of_work.begin().await?;
        let estimates = self.reader.in_transaction(&mut tx).list_estimates().await?;
        tx.commit().await?;
        Ok(estimates)
    }
}

pub struct ReplaceCoverageEstimateHandler<U, R, A> {
    unit_of_work: U,
    estimates: R,
    check_user_admin: A,
}

impl<U, R, A> ReplaceCoverageEstimateHandler<U, R, A> {
    pub fn new(unit_of_work: U, estimates: R, check_user_admin: A) -> Self {
        Self {
            unit_of_work,
            estimates,
            check_user_admin,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, A> ReplaceCoverageEstimateUseCase for ReplaceCoverageEstimateHandler<U, R, A>
where
    U: UnitOfWork,
    R: ListingSourceCoverageEstimateRepositoryFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "replace_listing_source_coverage_estimate",
        skip_all,
        fields(
            country = command.estimate.country().alpha2(),
            principal_type = context.principal.kind(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        command: ReplaceCoverageEstimateCommand,
    ) -> Result<ListingSourceCoverageEstimateDetails, CoverageEstimateError> {
        ensure_admin(
            context,
            &self.check_user_admin,
            CredentialCapability::ListingSourcesWrite,
        )
        .await?;
        let mut tx = self.unit_of_work.begin().await?;
        let details = self
            .estimates
            .in_transaction(&mut tx)
            .replace(&command.estimate)
            .await?;
        tx.commit().await?;
        tracing::info!(
            event = "listing_source_coverage_estimate.replaced",
            actor_id = %context.principal.label(),
            country = details.country.alpha2(),
            outcome = "success"
        );
        Ok(details)
    }
}

pub struct RemoveCoverageEstimateHandler<U, R, A> {
    unit_of_work: U,
    estimates: R,
    check_user_admin: A,
}

impl<U, R, A> RemoveCoverageEstimateHandler<U, R, A> {
    pub fn new(unit_of_work: U, estimates: R, check_user_admin: A) -> Self {
        Self {
            unit_of_work,
            estimates,
            check_user_admin,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, A> RemoveCoverageEstimateUseCase for RemoveCoverageEstimateHandler<U, R, A>
where
    U: UnitOfWork,
    R: ListingSourceCoverageEstimateRepositoryFactory<U::Tx>,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "remove_listing_source_coverage_estimate",
        skip_all,
        fields(
            removal = ?removal,
            principal_type = context.principal.kind(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        removal: CoverageEstimateRemoval,
    ) -> Result<(), CoverageEstimateError> {
        ensure_admin(
            context,
            &self.check_user_admin,
            CredentialCapability::ListingSourcesWrite,
        )
        .await?;
        let mut tx = self.unit_of_work.begin().await?;
        let mut estimates = self.estimates.in_transaction(&mut tx);
        match removal {
            CoverageEstimateRemoval::Country(country) => {
                if !estimates.remove(country).await? {
                    return Err(CoverageEstimateError::NotFound);
                }
            }
            CoverageEstimateRemoval::Type(country, listing_source_type) => {
                let stored = estimates
                    .find_for_update(country)
                    .await?
                    .ok_or(CoverageEstimateError::NotFound)?;
                match stored
                    .without(listing_source_type)
                    .map_err(|_| CoverageEstimateError::NotFound)?
                {
                    Some(remaining) => {
                        estimates.replace(&remaining).await?;
                    }
                    None => {
                        estimates.remove(country).await?;
                    }
                }
            }
        }
        drop(estimates);
        tx.commit().await?;
        tracing::info!(
            event = "listing_source_coverage_estimate.removed",
            actor_id = %context.principal.label(),
            removal = ?removal,
            outcome = "success"
        );
        Ok(())
    }
}

async fn ensure_admin<A>(
    context: &OperationContext,
    check: &A,
    capability: CredentialCapability,
) -> Result<(), CoverageEstimateError>
where
    A: CheckUserAdminUseCase,
{
    context
        .principal
        .require_credential_capability(capability)
        .map_err(|error| match error {
            CredentialAuthorizationError::AuthenticationRequired(_) => {
                CoverageEstimateError::AuthenticationRequired
            }
            CredentialAuthorizationError::InsufficientCapability { .. } => {
                CoverageEstimateError::Forbidden
            }
        })?;
    match context.principal {
        Principal::Service(_) | Principal::System => Ok(()),
        Principal::Anonymous => Err(CoverageEstimateError::AuthenticationRequired),
        Principal::User(_) | Principal::DelegatedUser { .. } => check
            .execute(context, CheckUserAdminRequest)
            .await
            .map(|_| ())
            .map_err(|error| match error {
                CheckUserAdminError::AuthenticatedActorRequired => {
                    CoverageEstimateError::AuthenticationRequired
                }
                CheckUserAdminError::Forbidden => CoverageEstimateError::Forbidden,
                CheckUserAdminError::TemporarilyUnavailable { source }
                | CheckUserAdminError::BeginTransactionFailed(source)
                | CheckUserAdminError::CommitTransactionFailed(source) => {
                    CoverageEstimateError::TemporarilyUnavailable { source }
                }
                CheckUserAdminError::InvalidReadModel { source }
                | CheckUserAdminError::Internal { source } => {
                    CoverageEstimateError::Internal { source }
                }
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::{
        error::static_error,
        operation_context::{CorrelationId, RequestId},
    };
    use listing_source_core::EstimatedEligible;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::macros::datetime;
    use user_core::user_id::UserId;
    use user_service::use_cases::queries::check_user_admin::CheckUserAdminResult;

    const ESTIMATED_AT: OffsetDateTime = datetime!(2026-12-08 12:00 UTC);

    #[derive(Default)]
    struct State {
        stored: BTreeMap<&'static str, ListingSourceCoverageEstimate>,
        committed: BTreeMap<&'static str, ListingSourceCoverageEstimate>,
        commits: usize,
    }

    fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
        match state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    struct Uow(Arc<Mutex<State>>);
    struct Tx(Arc<Mutex<State>>);

    #[async_trait::async_trait]
    impl Transaction for Tx {
        async fn commit(self) -> Result<(), TransactionError> {
            let mut state = lock(&self.0);
            state.committed = state.stored.clone();
            state.commits += 1;
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl UnitOfWork for Uow {
        type Tx = Tx;
        async fn begin(&self) -> Result<Tx, TransactionError> {
            let mut state = lock(&self.0);
            state.stored = state.committed.clone();
            Ok(Tx(Arc::clone(&self.0)))
        }
    }

    struct Estimates;
    struct BoundEstimates<'tx>(&'tx Tx);

    impl ListingSourceCoverageEstimateRepositoryFactory<Tx> for Estimates {
        fn in_transaction<'tx>(
            &'tx self,
            tx: &'tx mut Tx,
        ) -> impl ListingSourceCoverageEstimateRepository + 'tx {
            BoundEstimates(tx)
        }
    }

    impl ListingSourceCoverageEstimateReaderFactory<Tx> for Estimates {
        fn in_transaction<'tx>(
            &'tx self,
            tx: &'tx mut Tx,
        ) -> impl ListingSourceCoverageEstimateReader + 'tx {
            BoundEstimates(tx)
        }
    }

    fn details(estimate: &ListingSourceCoverageEstimate) -> ListingSourceCoverageEstimateDetails {
        ListingSourceCoverageEstimateDetails {
            country: estimate.country(),
            estimates: estimate.estimates(),
            note: estimate.note().clone(),
            estimated_at: ESTIMATED_AT,
        }
    }

    #[async_trait::async_trait]
    impl ListingSourceCoverageEstimateRepository for BoundEstimates<'_> {
        async fn find_for_update(
            &mut self,
            country: CountryCode,
        ) -> Result<Option<ListingSourceCoverageEstimate>, CoverageEstimatePersistenceError>
        {
            Ok(lock(&self.0.0).stored.get(country.alpha2()).cloned())
        }

        async fn replace(
            &mut self,
            estimate: &ListingSourceCoverageEstimate,
        ) -> Result<ListingSourceCoverageEstimateDetails, CoverageEstimatePersistenceError>
        {
            lock(&self.0.0)
                .stored
                .insert(estimate.country().alpha2(), estimate.clone());
            Ok(details(estimate))
        }

        async fn remove(
            &mut self,
            country: CountryCode,
        ) -> Result<bool, CoverageEstimatePersistenceError> {
            Ok(lock(&self.0.0).stored.remove(country.alpha2()).is_some())
        }
    }

    #[async_trait::async_trait]
    impl ListingSourceCoverageEstimateReader for BoundEstimates<'_> {
        async fn list_estimates(
            &mut self,
        ) -> Result<Vec<ListingSourceCoverageEstimateDetails>, CoverageEstimatePersistenceError>
        {
            Ok(lock(&self.0.0).stored.values().map(details).collect())
        }
    }

    #[derive(Clone, Copy)]
    enum Admin {
        Yes,
        No,
        Unavailable,
    }

    #[async_trait::async_trait]
    impl CheckUserAdminUseCase for Admin {
        async fn execute(
            &self,
            _: &OperationContext,
            _: CheckUserAdminRequest,
        ) -> Result<CheckUserAdminResult, CheckUserAdminError> {
            match self {
                Self::Yes => Ok(CheckUserAdminResult),
                Self::No => Err(CheckUserAdminError::Forbidden),
                Self::Unavailable => Err(CheckUserAdminError::TemporarilyUnavailable {
                    source: static_error("admin check unavailable"),
                }),
            }
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn user() -> OperationContext {
        context(Principal::User(UserId::new()))
    }

    fn estimate(
        country: CountryCode,
        types: &[(ListingSourceType, u64)],
    ) -> ListingSourceCoverageEstimate {
        let estimates = types.iter().fold(
            EstimatedEligibleByType::default(),
            |estimates, (listing_source_type, value)| {
                estimates.with(
                    *listing_source_type,
                    Some(
                        EstimatedEligible::new(*value)
                            .unwrap_or_else(|error| panic!("valid estimate: {error}")),
                    ),
                )
            },
        );
        let note = CoverageEstimateNote::new("Directory count")
            .unwrap_or_else(|error| panic!("valid note: {error}"));
        ListingSourceCoverageEstimate::new(country, estimates, note)
            .unwrap_or_else(|error| panic!("valid estimate: {error}"))
    }

    fn seeded(estimates: &[ListingSourceCoverageEstimate]) -> Arc<Mutex<State>> {
        let state = Arc::new(Mutex::new(State::default()));
        lock(&state).committed = estimates
            .iter()
            .map(|estimate| (estimate.country().alpha2(), estimate.clone()))
            .collect();
        state
    }

    async fn remove(
        state: &Arc<Mutex<State>>,
        removal: CoverageEstimateRemoval,
    ) -> Result<(), CoverageEstimateError> {
        RemoveCoverageEstimateHandler::new(Uow(Arc::clone(state)), Estimates, Admin::Yes)
            .execute(&user(), removal)
            .await
    }

    #[tokio::test]
    async fn should_replace_and_list_estimates_for_admins() {
        let state = seeded(&[]);
        let gb = estimate(CountryCode::GBR, &[(ListingSourceType::Dealer, 1_500)]);

        let replaced =
            ReplaceCoverageEstimateHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::Yes)
                .execute(
                    &user(),
                    ReplaceCoverageEstimateCommand {
                        estimate: gb.clone(),
                    },
                )
                .await
                .unwrap_or_else(|error| panic!("{error}"));
        let listed =
            ListCoverageEstimatesHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::Yes)
                .execute(&user())
                .await
                .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(details(&gb), replaced);
        assert_eq!(vec![details(&gb)], listed);
    }

    #[tokio::test]
    async fn should_reject_non_admins_anonymous_callers_and_failed_checks_before_writing() {
        let state = seeded(&[]);
        let command = || ReplaceCoverageEstimateCommand {
            estimate: estimate(CountryCode::DEU, &[(ListingSourceType::Dealer, 900)]),
        };
        let replace =
            |admin| ReplaceCoverageEstimateHandler::new(Uow(Arc::clone(&state)), Estimates, admin);

        assert!(matches!(
            replace(Admin::No).execute(&user(), command()).await,
            Err(CoverageEstimateError::Forbidden)
        ));
        assert!(matches!(
            replace(Admin::Yes)
                .execute(&context(Principal::Anonymous), command())
                .await,
            Err(CoverageEstimateError::AuthenticationRequired)
        ));
        assert!(matches!(
            replace(Admin::Unavailable)
                .execute(&user(), command())
                .await,
            Err(CoverageEstimateError::TemporarilyUnavailable { .. })
        ));
        assert!(matches!(
            ListCoverageEstimatesHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::No)
                .execute(&user())
                .await,
            Err(CoverageEstimateError::Forbidden)
        ));
        let state = lock(&state);
        assert_eq!(0, state.commits);
        assert!(state.committed.is_empty());
    }

    #[tokio::test]
    async fn should_require_read_to_list_and_write_to_change_for_delegated_tokens() {
        let state = seeded(&[estimate(
            CountryCode::NLD,
            &[(ListingSourceType::Dealer, 400)],
        )]);
        let delegated = |capability| {
            context(Principal::DelegatedUser {
                user_id: UserId::new(),
                capabilities: std::collections::BTreeSet::from([capability]),
            })
        };
        let read = delegated(CredentialCapability::ListingSourcesRead);
        let write = delegated(CredentialCapability::ListingSourcesWrite);
        let list =
            ListCoverageEstimatesHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::Yes);
        let replace =
            ReplaceCoverageEstimateHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::Yes);
        let remove =
            RemoveCoverageEstimateHandler::new(Uow(Arc::clone(&state)), Estimates, Admin::Yes);
        let command = || ReplaceCoverageEstimateCommand {
            estimate: estimate(CountryCode::NLD, &[(ListingSourceType::Dealer, 500)]),
        };

        assert!(list.execute(&read).await.is_ok());
        assert!(matches!(
            list.execute(&write).await,
            Err(CoverageEstimateError::Forbidden)
        ));
        assert!(matches!(
            replace.execute(&read, command()).await,
            Err(CoverageEstimateError::Forbidden)
        ));
        assert!(matches!(
            remove
                .execute(&read, CoverageEstimateRemoval::Country(CountryCode::NLD))
                .await,
            Err(CoverageEstimateError::Forbidden)
        ));
        assert!(replace.execute(&write, command()).await.is_ok());
        assert!(
            remove
                .execute(&write, CoverageEstimateRemoval::Country(CountryCode::NLD))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn should_remove_a_whole_country_estimate() {
        let state = seeded(&[estimate(
            CountryCode::CHE,
            &[(ListingSourceType::Dealer, 200)],
        )]);

        remove(&state, CoverageEstimateRemoval::Country(CountryCode::CHE))
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        assert!(lock(&state).committed.is_empty());
        assert!(matches!(
            remove(&state, CoverageEstimateRemoval::Country(CountryCode::CHE)).await,
            Err(CoverageEstimateError::NotFound)
        ));
    }

    #[tokio::test]
    async fn should_remove_one_type_and_the_country_with_its_last_type() {
        let state = seeded(&[estimate(
            CountryCode::FRA,
            &[
                (ListingSourceType::Dealer, 1_200),
                (ListingSourceType::AuctionHouse, 300),
            ],
        )]);

        remove(
            &state,
            CoverageEstimateRemoval::Type(CountryCode::FRA, ListingSourceType::Dealer),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            Some(estimate(
                CountryCode::FRA,
                &[(ListingSourceType::AuctionHouse, 300)]
            )),
            lock(&state).committed.get("FR").cloned()
        );

        remove(
            &state,
            CoverageEstimateRemoval::Type(CountryCode::FRA, ListingSourceType::AuctionHouse),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        assert!(lock(&state).committed.is_empty());
    }

    #[tokio::test]
    async fn should_not_find_a_type_or_country_without_an_estimate() {
        let state = seeded(&[estimate(
            CountryCode::ITA,
            &[(ListingSourceType::Dealer, 800)],
        )]);

        for removal in [
            CoverageEstimateRemoval::Type(CountryCode::ITA, ListingSourceType::Marketplace),
            CoverageEstimateRemoval::Type(CountryCode::ESP, ListingSourceType::Dealer),
        ] {
            assert!(matches!(
                remove(&state, removal).await,
                Err(CoverageEstimateError::NotFound)
            ));
        }
        let state = lock(&state);
        assert_eq!(0, state.commits);
        assert_eq!(1, state.committed.len());
    }
}
