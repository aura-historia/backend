use crate::ports::{
    ListingSourceListingJobError, ListingSourceListingJobs, ListingSourceListingJobsFactory,
    ListingSourceRepository, ListingSourceRepositoryError, ListingSourceRepositoryFactory,
    ListingSourceStorageVersion,
};
use domain_primitives::change_outcome::ChangeOutcome;
use listing_source_core::{ListingSourceId, ListingSourceLifecycle, ListingSourceWithdrawal};

/// A change of whether a ListingSource is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingSourceLifecycleChange {
    Withdraw(ListingSourceWithdrawal),
    Reinstate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingSourceLifecycleChangeResult {
    pub listing_source_id: ListingSourceId,
    /// The source's version after the change; a no-op keeps the expected version.
    pub version: ListingSourceStorageVersion,
    pub lifecycle: ListingSourceLifecycle,
    pub outcome: ChangeOutcome,
}

#[derive(Debug, thiserror::Error)]
pub enum ChangeListingSourceLifecycleError {
    #[error("listing source not found")]
    NotFound,
    #[error("listing source version is stale")]
    ConcurrencyConflict,
    #[error(transparent)]
    Repository(#[from] ListingSourceRepositoryError),
    #[error(transparent)]
    Jobs(#[from] ListingSourceListingJobError),
}

/// Withdraws or reinstates a ListingSource in the caller's transaction and, when that changes
/// its lifecycle, starts the job that brings its listings in line, so both commit together.
///
/// The source row stays locked until the caller commits, which serializes the change with
/// ingestion: ingestion reads the lifecycle under a shared lock in its own transaction. A
/// `expected` version other than the current one is a conflict, even when the source is
/// already in the requested state; with the current version that state is a no-op.
pub async fn change_listing_source_lifecycle<Tx, S, J>(
    tx: &mut Tx,
    sources: &S,
    jobs: &J,
    listing_source_id: ListingSourceId,
    expected: ListingSourceStorageVersion,
    change: ListingSourceLifecycleChange,
) -> Result<ListingSourceLifecycleChangeResult, ChangeListingSourceLifecycleError>
where
    Tx: Send,
    S: ListingSourceRepositoryFactory<Tx>,
    J: ListingSourceListingJobsFactory<Tx>,
{
    let stored = sources
        .in_transaction(tx)
        .find_by_id_for_update(listing_source_id)
        .await?
        .ok_or(ChangeListingSourceLifecycleError::NotFound)?;
    if stored.version != expected {
        return Err(ChangeListingSourceLifecycleError::ConcurrencyConflict);
    }
    let mut source = stored.source;
    let outcome = match change {
        ListingSourceLifecycleChange::Withdraw(withdrawal) => source.withdraw(withdrawal),
        ListingSourceLifecycleChange::Reinstate => source.reinstate(),
    };
    let version = if outcome.changed() {
        let updated = sources
            .in_transaction(tx)
            .update(&source, &stored.configuration, stored.version)
            .await?;
        jobs.in_transaction(tx)
            .schedule(listing_source_id, source.lifecycle())
            .await?;
        updated.version
    } else {
        stored.version
    };
    Ok(ListingSourceLifecycleChangeResult {
        listing_source_id,
        version,
        lifecycle: source.lifecycle(),
        outcome,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ports::{
        ListingIngestionConfiguration, ListingSourceDeletionBlocker,
        ListingSourceIngestionConfigurations, StoredListingSource,
    };
    use application::error::static_error;
    use listing_source_core::{
        ListingIngestionMethod, ListingSource, ListingSourceName, ListingSourcePresentation,
        ListingSourceSlugId, ListingSourceType, ListingSourceWithdrawalReason, NewListingSource,
    };
    use party_core::party_id::PartyId;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::OffsetDateTime;
    use user_core::user_id::UserId;

    /// What the fake repository and job queue hold and saw.
    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) stored: Option<StoredListingSource>,
        pub(crate) locked: usize,
        pub(crate) updated: Vec<(ListingSource, ListingSourceStorageVersion)>,
        pub(crate) scheduled: Vec<ListingSourceId>,
        pub(crate) schedule_error: bool,
    }

    #[derive(Clone, Default)]
    pub(crate) struct Fakes(pub(crate) Arc<Mutex<State>>);

    impl Fakes {
        pub(crate) fn with(stored: StoredListingSource) -> Self {
            Self(Arc::new(Mutex::new(State {
                stored: Some(stored),
                ..State::default()
            })))
        }

        pub(crate) fn state(&self) -> MutexGuard<'_, State> {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    }

    pub(crate) struct Repository(Fakes);

    fn unexpected() -> ListingSourceRepositoryError {
        ListingSourceRepositoryError::Internal {
            source: static_error("unexpected listing source repository call"),
        }
    }

    impl<Tx: Send> ListingSourceRepositoryFactory<Tx> for Fakes {
        fn in_transaction<'tx>(&'tx self, _: &'tx mut Tx) -> impl ListingSourceRepository + 'tx {
            Repository(self.clone())
        }
    }

    impl<Tx: Send> ListingSourceListingJobsFactory<Tx> for Fakes {
        fn in_transaction<'tx>(&'tx self, _: &'tx mut Tx) -> impl ListingSourceListingJobs + 'tx {
            Repository(self.clone())
        }
    }

    #[async_trait::async_trait]
    impl ListingSourceListingJobs for Repository {
        async fn schedule(
            &mut self,
            listing_source_id: ListingSourceId,
            _: ListingSourceLifecycle,
        ) -> Result<(), ListingSourceListingJobError> {
            let mut state = self.0.state();
            if state.schedule_error {
                return Err(ListingSourceListingJobError::TemporarilyUnavailable {
                    source: static_error("job queue unavailable"),
                });
            }
            state.scheduled.push(listing_source_id);
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl ListingSourceRepository for Repository {
        async fn find_by_id(
            &mut self,
            _: ListingSourceId,
        ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn find_by_slug(
            &mut self,
            _: &ListingSourceSlugId,
        ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn find_by_id_for_update(
            &mut self,
            id: ListingSourceId,
        ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
            let mut state = self.0.state();
            state.locked += 1;
            Ok(state
                .stored
                .clone()
                .filter(|stored| stored.source.id() == id))
        }

        async fn find_withdrawn_by_site_host(
            &mut self,
            _: &str,
        ) -> Result<Option<ListingSourceId>, ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn find_deletion_blocker(
            &mut self,
            _: ListingSourceId,
        ) -> Result<Option<ListingSourceDeletionBlocker>, ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn delete_unused(
            &mut self,
            _: ListingSourceId,
            _: ListingSourceStorageVersion,
        ) -> Result<(), ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn insert(
            &mut self,
            _: &ListingSource,
            _: &ListingSourceIngestionConfigurations,
        ) -> Result<StoredListingSource, ListingSourceRepositoryError> {
            Err(unexpected())
        }

        async fn update(
            &mut self,
            source: &ListingSource,
            configuration: &ListingSourceIngestionConfigurations,
            expected: ListingSourceStorageVersion,
        ) -> Result<StoredListingSource, ListingSourceRepositoryError> {
            let mut state = self.0.state();
            state.updated.push((source.clone(), expected));
            let version = ListingSourceStorageVersion::try_from(
                i64::try_from(expected.into_inner() + 1).unwrap_or(i64::MAX),
            )
            .map_err(|_| unexpected())?;
            let stored = StoredListingSource {
                source: source.clone(),
                configuration: configuration.clone(),
                version,
                created: OffsetDateTime::UNIX_EPOCH,
                updated: OffsetDateTime::UNIX_EPOCH,
            };
            state.stored = Some(stored.clone());
            Ok(stored)
        }
    }

    pub(crate) fn stored_source() -> StoredListingSource {
        let name = ListingSourceName::try_from("Antik und Stil")
            .unwrap_or_else(|error| panic!("invalid test listing source name: {error}"));
        let slug_id = ListingSourceSlugId::candidates(&name)
            .next()
            .unwrap_or_else(|| panic!("listing source name has no slug candidate"));
        StoredListingSource {
            source: ListingSource::create(
                NewListingSource {
                    id: ListingSourceId::new(),
                    name,
                    listing_source_type: ListingSourceType::Dealer,
                    operator_party_id: PartyId::new(),
                    ingestion_methods: HashSet::from([ListingIngestionMethod::WebCrawl]),
                    presentation: ListingSourcePresentation::default(),
                    platform_technology: None,
                    referral_configuration: None,
                },
                slug_id,
            ),
            configuration: ListingSourceIngestionConfigurations(vec![
                ListingIngestionConfiguration::WebCrawl,
            ]),
            version: ListingSourceStorageVersion::INITIAL,
            created: OffsetDateTime::UNIX_EPOCH,
            updated: OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn withdrawal() -> ListingSourceWithdrawal {
        ListingSourceWithdrawal {
            reason: ListingSourceWithdrawalReason::Admin,
            withdrawn_at: OffsetDateTime::UNIX_EPOCH,
            withdrawn_by: UserId::new(),
        }
    }

    async fn change(
        fakes: &Fakes,
        id: ListingSourceId,
        expected: ListingSourceStorageVersion,
        change: ListingSourceLifecycleChange,
    ) -> Result<ListingSourceLifecycleChangeResult, ChangeListingSourceLifecycleError> {
        change_listing_source_lifecycle(&mut (), fakes, fakes, id, expected, change).await
    }

    #[tokio::test]
    async fn should_store_the_withdrawal_and_schedule_the_listing_job_when_withdrawing() {
        let stored = stored_source();
        let id = stored.source.id();
        let fakes = Fakes::with(stored);
        let withdrawal = withdrawal();

        let result = change(
            &fakes,
            id,
            ListingSourceStorageVersion::INITIAL,
            ListingSourceLifecycleChange::Withdraw(withdrawal),
        )
        .await
        .unwrap_or_else(|error| panic!("withdraw: {error}"));

        assert_eq!(ListingSourceLifecycle::Withdrawn, result.lifecycle);
        assert!(result.outcome.changed());
        assert_ne!(ListingSourceStorageVersion::INITIAL, result.version);
        let state = fakes.state();
        assert_eq!(1, state.locked);
        assert_eq!(vec![id], state.scheduled);
        let (updated, expected) = &state.updated[0];
        assert_eq!(ListingSourceStorageVersion::INITIAL, *expected);
        assert_eq!(Some(&withdrawal), updated.withdrawal());
    }

    #[tokio::test]
    async fn should_refuse_a_stale_version_even_when_the_source_is_in_the_requested_state() {
        let mut stored = stored_source();
        stored.source.withdraw(withdrawal());
        stored.version = ListingSourceStorageVersion::try_from(2_i64)
            .unwrap_or_else(|error| panic!("test version: {error}"));
        let id = stored.source.id();
        let fakes = Fakes::with(stored);

        for requested in [
            ListingSourceLifecycleChange::Withdraw(withdrawal()),
            ListingSourceLifecycleChange::Reinstate,
        ] {
            assert!(matches!(
                change(&fakes, id, ListingSourceStorageVersion::INITIAL, requested).await,
                Err(ChangeListingSourceLifecycleError::ConcurrencyConflict)
            ));
        }
        let state = fakes.state();
        assert!(state.updated.is_empty());
        assert!(state.scheduled.is_empty());
    }

    #[tokio::test]
    async fn should_change_nothing_when_the_current_version_asks_for_the_current_state() {
        let mut stored = stored_source();
        let first = withdrawal();
        stored.source.withdraw(first);
        let id = stored.source.id();
        let version = stored.version;
        let fakes = Fakes::with(stored);

        let result = change(
            &fakes,
            id,
            version,
            ListingSourceLifecycleChange::Withdraw(withdrawal()),
        )
        .await
        .unwrap_or_else(|error| panic!("repeat withdrawal: {error}"));

        assert!(!result.outcome.changed());
        assert_eq!(version, result.version);
        let state = fakes.state();
        assert!(state.updated.is_empty());
        assert!(state.scheduled.is_empty());
        assert_eq!(
            Some(&first),
            state
                .stored
                .as_ref()
                .and_then(|stored| stored.source.withdrawal())
        );
    }

    #[tokio::test]
    async fn should_clear_the_withdrawal_and_schedule_the_restore_when_reinstating() {
        let mut stored = stored_source();
        stored.source.withdraw(withdrawal());
        let id = stored.source.id();
        let version = stored.version;
        let fakes = Fakes::with(stored);

        let result = change(&fakes, id, version, ListingSourceLifecycleChange::Reinstate)
            .await
            .unwrap_or_else(|error| panic!("reinstate: {error}"));

        assert_eq!(ListingSourceLifecycle::Active, result.lifecycle);
        assert!(result.outcome.changed());
        let state = fakes.state();
        assert_eq!(vec![id], state.scheduled);
        assert_eq!(None, state.updated[0].0.withdrawal());
    }

    #[tokio::test]
    async fn should_report_a_missing_source_and_a_failed_schedule() {
        let fakes = Fakes::default();
        assert!(matches!(
            change(
                &fakes,
                ListingSourceId::new(),
                ListingSourceStorageVersion::INITIAL,
                ListingSourceLifecycleChange::Reinstate,
            )
            .await,
            Err(ChangeListingSourceLifecycleError::NotFound)
        ));

        let stored = stored_source();
        let id = stored.source.id();
        let fakes = Fakes::with(stored);
        fakes.state().schedule_error = true;
        assert!(matches!(
            change(
                &fakes,
                id,
                ListingSourceStorageVersion::INITIAL,
                ListingSourceLifecycleChange::Withdraw(withdrawal()),
            )
            .await,
            Err(ChangeListingSourceLifecycleError::Jobs(_))
        ));
    }
}
