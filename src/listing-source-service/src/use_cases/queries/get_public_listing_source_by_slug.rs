use application::{
    error::{BoxError, box_error},
    operation_context::OperationContext,
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use listing_source_core::{
    ListingSourceId, ListingSourceSlugId, ListingSourceType,
    location_default::SourceLocationMeaning,
};
use party_service::discovery::{
    DiscoverPartyLocationsError, PublicPartyLocationReader, PublicPartyLocationReaderFactory,
};

use crate::{
    ports::{
        PublicListingSourceDetailsReadError, PublicListingSourceDetailsReader,
        PublicListingSourceDetailsReaderFactory,
        location_default::{LocationDefaultReader, LocationDefaultReaderFactory},
    },
    use_cases::{
        location_default::{LocationDefaultError, SelectedLocationEligibility},
        queries::public_listing_source::{PublicListingSourceLocation, PublicListingSourceProfile},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetPublicListingSourceBySlugRequest {
    pub slug_id: ListingSourceSlugId,
}

pub type GetPublicListingSourceBySlugResult = PublicListingSourceProfile;

#[derive(Debug, thiserror::Error)]
pub enum GetPublicListingSourceBySlugError {
    #[error("listing source not found")]
    NotFound,
    #[error("temporary public listing source detail read failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid public listing source detail read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("internal public listing source detail read failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin public listing source detail transaction")]
    BeginTransaction {
        #[source]
        source: TransactionError,
    },
    #[error("failed to commit public listing source detail transaction")]
    CommitTransaction {
        #[source]
        source: TransactionError,
    },
}

#[async_trait::async_trait]
pub trait GetPublicListingSourceBySlugUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        request: GetPublicListingSourceBySlugRequest,
    ) -> Result<GetPublicListingSourceBySlugResult, GetPublicListingSourceBySlugError>;
}

pub struct GetPublicListingSourceBySlugHandler<U, R, D, L> {
    unit_of_work: U,
    reader: R,
    location_defaults: D,
    locations: L,
}

impl<U, R, D, L> GetPublicListingSourceBySlugHandler<U, R, D, L> {
    pub fn new(unit_of_work: U, reader: R, location_defaults: D, locations: L) -> Self {
        Self {
            unit_of_work,
            reader,
            location_defaults,
            locations,
        }
    }
}

/// A location row and its resolution evidence disagreed; worth one fresh attempt.
struct InconsistentSnapshot;

impl<U, R, D, L> GetPublicListingSourceBySlugHandler<U, R, D, L>
where
    U: UnitOfWork,
    R: PublicListingSourceDetailsReaderFactory<U::Tx>,
    D: LocationDefaultReaderFactory<U::Tx>,
    L: PublicPartyLocationReaderFactory<U::Tx>,
{
    async fn attempt(
        &self,
        slug_id: &ListingSourceSlugId,
    ) -> Result<
        Result<Option<PublicListingSourceProfile>, InconsistentSnapshot>,
        GetPublicListingSourceBySlugError,
    > {
        let mut tx = self
            .unit_of_work
            .begin()
            .await
            .map_err(|source| GetPublicListingSourceBySlugError::BeginTransaction { source })?;
        let source = self
            .reader
            .in_transaction(&mut tx)
            .find_by_slug(slug_id)
            .await?;
        let profile = match source {
            None => None,
            Some(source) => match self
                .location(
                    &mut tx,
                    source.listing_source_id,
                    source.listing_source_type,
                )
                .await?
            {
                Err(InconsistentSnapshot) => return Ok(Err(InconsistentSnapshot)),
                Ok(location) => Some(PublicListingSourceProfile { source, location }),
            },
        };
        tx.commit()
            .await
            .map_err(|source| GetPublicListingSourceBySlugError::CommitTransaction { source })?;
        Ok(Ok(profile))
    }

    /// The active site the source's default selects, when the default asserts at least one
    /// meaning there; a selection without evidence establishes nothing about the source.
    async fn location(
        &self,
        tx: &mut U::Tx,
        source_id: ListingSourceId,
        source_type: ListingSourceType,
    ) -> Result<
        Result<Option<PublicListingSourceLocation>, InconsistentSnapshot>,
        GetPublicListingSourceBySlugError,
    > {
        let default = self
            .location_defaults
            .in_transaction(tx)
            .get(source_id)
            .await?;
        let Some(assignment) = default.assignment.filter(|assignment| {
            default.eligibility == Some(SelectedLocationEligibility::Active)
                && (assignment.applies_to(SourceLocationMeaning::AssociatedBusiness)
                    || assignment.applies_to(SourceLocationMeaning::AdvertisedInventory))
        }) else {
            return Ok(Ok(None));
        };
        match self
            .locations
            .in_transaction(tx)
            .find(assignment.location_id())
            .await
        {
            Err(DiscoverPartyLocationsError::InconsistentSnapshot) => Ok(Err(InconsistentSnapshot)),
            Err(error) => Err(error.into()),
            Ok(location) => Ok(Ok(location.map(|location| {
                PublicListingSourceLocation::of_source(source_type, location)
            }))),
        }
    }
}

#[async_trait::async_trait]
impl<U, R, D, L> GetPublicListingSourceBySlugUseCase
    for GetPublicListingSourceBySlugHandler<U, R, D, L>
where
    U: UnitOfWork,
    R: PublicListingSourceDetailsReaderFactory<U::Tx>,
    D: LocationDefaultReaderFactory<U::Tx>,
    L: PublicPartyLocationReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_public_listing_source_by_slug",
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
        request: GetPublicListingSourceBySlugRequest,
    ) -> Result<GetPublicListingSourceBySlugResult, GetPublicListingSourceBySlugError> {
        let profile = match self.attempt(&request.slug_id).await? {
            Ok(profile) => profile,
            // The location changed between its row and its resolution evidence; reread it all.
            Err(InconsistentSnapshot) => {
                self.attempt(&request.slug_id)
                    .await?
                    .map_err(|InconsistentSnapshot| {
                        GetPublicListingSourceBySlugError::InvalidReadModel {
                            source: box_error(DiscoverPartyLocationsError::InconsistentSnapshot),
                        }
                    })?
            }
        };
        profile.ok_or(GetPublicListingSourceBySlugError::NotFound)
    }
}

/// A source deleted after its card was read leaves only an internal inconsistency to report.
impl From<LocationDefaultError> for GetPublicListingSourceBySlugError {
    fn from(value: LocationDefaultError) -> Self {
        match value {
            LocationDefaultError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            LocationDefaultError::InvalidPersistedState { source } => {
                Self::InvalidReadModel { source }
            }
            error => Self::Internal {
                source: box_error(error),
            },
        }
    }
}

impl From<DiscoverPartyLocationsError> for GetPublicListingSourceBySlugError {
    fn from(value: DiscoverPartyLocationsError) -> Self {
        match value {
            DiscoverPartyLocationsError::Read(source) => Self::TemporarilyUnavailable { source },
            DiscoverPartyLocationsError::InvalidState(source) => Self::InvalidReadModel { source },
            error => Self::Internal {
                source: box_error(error),
            },
        }
    }
}

impl From<PublicListingSourceDetailsReadError> for GetPublicListingSourceBySlugError {
    fn from(value: PublicListingSourceDetailsReadError) -> Self {
        match value {
            PublicListingSourceDetailsReadError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            PublicListingSourceDetailsReadError::InvalidReadModel { source } => {
                Self::InvalidReadModel { source }
            }
            PublicListingSourceDetailsReadError::Internal { source } => Self::Internal { source },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ports::{
            PublicListingSourceDetailsReader, PublicListingSourceDetailsReaderFactory,
            location_default::LocationDefaultRevision,
        },
        use_cases::{
            location_default::LocationDefaultView,
            queries::public_listing_source::{
                PublicListingSourceOperatorSummary, PublicListingSourceSummary,
            },
        },
    };
    use application::{
        error::static_error,
        operation_context::{CorrelationId, Principal, RequestId},
    };
    use geo::CountryCode;
    use listing_source_core::ListingSourceName;
    use listing_source_core::location_default::{SourceLocationAssignment, SourceLocationEvidence};
    use party_core::party_name::PartyName;
    use party_core::{
        party_id::PartyId, party_location::PartyLocationRole, party_location_id::PartyLocationId,
    };
    use party_service::discovery::PublicPartyLocation;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex, MutexGuard},
    };
    use user_core::user_id::UserId;

    #[derive(Default)]
    struct State {
        begins: usize,
        bindings: usize,
        reads: usize,
        commits: usize,
    }

    #[derive(Clone)]
    struct FakeUnitOfWork {
        state: Arc<Mutex<State>>,
        begin_fails: bool,
        commit_fails: bool,
    }

    struct FakeTransaction {
        state: Arc<Mutex<State>>,
        commit_fails: bool,
    }

    #[async_trait::async_trait]
    impl Transaction for FakeTransaction {
        async fn commit(self) -> Result<(), TransactionError> {
            if self.commit_fails {
                return Err(TransactionError::CommitFailed(
                    application::error::static_error("test transaction failure"),
                ));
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
                return Err(TransactionError::BeginFailed(
                    application::error::static_error("test transaction failure"),
                ));
            }
            lock(&self.state).begins += 1;
            Ok(FakeTransaction {
                state: Arc::clone(&self.state),
                commit_fails: self.commit_fails,
            })
        }
    }

    #[derive(Clone, Copy)]
    enum ReaderOutcome {
        Missing,
        TemporarilyUnavailable,
        InvalidReadModel,
        Internal,
    }

    #[derive(Clone)]
    struct FakeReaderFactory {
        state: Arc<Mutex<State>>,
        summary: PublicListingSourceSummary,
        outcome: Option<ReaderOutcome>,
    }

    struct FakeReader {
        state: Arc<Mutex<State>>,
        summary: PublicListingSourceSummary,
        outcome: Option<ReaderOutcome>,
    }

    impl PublicListingSourceDetailsReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl PublicListingSourceDetailsReader + 'tx {
            lock(&self.state).bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                summary: self.summary.clone(),
                outcome: self.outcome,
            }
        }
    }

    #[async_trait::async_trait]
    impl PublicListingSourceDetailsReader for FakeReader {
        async fn find_by_slug(
            &mut self,
            _slug_id: &ListingSourceSlugId,
        ) -> Result<Option<PublicListingSourceSummary>, PublicListingSourceDetailsReadError>
        {
            lock(&self.state).reads += 1;
            match self.outcome {
                None => Ok(Some(self.summary.clone())),
                Some(ReaderOutcome::Missing) => Ok(None),
                Some(ReaderOutcome::TemporarilyUnavailable) => Err(
                    PublicListingSourceDetailsReadError::TemporarilyUnavailable {
                        source: static_error("reader unavailable"),
                    },
                ),
                Some(ReaderOutcome::InvalidReadModel) => {
                    Err(PublicListingSourceDetailsReadError::InvalidReadModel {
                        source: static_error("invalid row"),
                    })
                }
                Some(ReaderOutcome::Internal) => {
                    Err(PublicListingSourceDetailsReadError::Internal {
                        source: static_error("reader failed"),
                    })
                }
            }
        }

        async fn find_by_ids(
            &mut self,
            _ids: &[ListingSourceId],
        ) -> Result<Vec<PublicListingSourceSummary>, PublicListingSourceDetailsReadError> {
            unreachable!("slug lookups never read by ID")
        }
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        match value.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn request() -> Result<GetPublicListingSourceBySlugRequest, Box<dyn std::error::Error>> {
        Ok(GetPublicListingSourceBySlugRequest {
            slug_id: ListingSourceSlugId::raw("source")?,
        })
    }

    fn summary() -> Result<PublicListingSourceSummary, Box<dyn std::error::Error>> {
        Ok(PublicListingSourceSummary {
            listing_source_id: ListingSourceId::new(),
            listing_source_slug_id: ListingSourceSlugId::raw("source")?,
            name: ListingSourceName::try_from("Source")?,
            listing_source_type: listing_source_core::ListingSourceType::Dealer,
            country: None,
            subdivision: None,
            operator: PublicListingSourceOperatorSummary {
                name: PartyName::try_from("Operator")?,
                partner: false,
            },
            website: None,
            image: None,
        })
    }

    #[derive(Clone)]
    struct FakeLocationDefaults {
        selected: Option<(PartyLocationId, SelectedLocationEligibility)>,
        asserts_business: bool,
    }

    impl LocationDefaultReaderFactory<FakeTransaction> for FakeLocationDefaults {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl LocationDefaultReader + 'tx {
            self.clone()
        }
    }

    #[async_trait::async_trait]
    impl LocationDefaultReader for FakeLocationDefaults {
        async fn get(
            &mut self,
            source_id: ListingSourceId,
        ) -> Result<LocationDefaultView, LocationDefaultError> {
            Ok(LocationDefaultView {
                source_id,
                revision: LocationDefaultRevision::INITIAL,
                assignment: self.selected.map(|(id, _)| {
                    let business = self.asserts_business.then(|| {
                        SourceLocationEvidence::new(
                            "https://dealer.example/impressum".to_owned(),
                            SourceLocationMeaning::AssociatedBusiness,
                        )
                        .unwrap_or_else(|error| panic!("valid evidence: {error}"))
                    });
                    SourceLocationAssignment::new(id, business, None)
                        .unwrap_or_else(|error| panic!("valid assignment: {error}"))
                }),
                eligibility: self.selected.map(|(_, eligibility)| eligibility),
            })
        }
    }

    /// Answers the first `snapshot_failures` reads with a snapshot disagreement.
    #[derive(Clone)]
    struct FakeLocations {
        location: Option<PublicPartyLocation>,
        snapshot_failures: Arc<AtomicUsize>,
        reads: Arc<AtomicUsize>,
    }

    impl FakeLocations {
        fn new(location: Option<PublicPartyLocation>, snapshot_failures: usize) -> Self {
            Self {
                location,
                snapshot_failures: Arc::new(AtomicUsize::new(snapshot_failures)),
                reads: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl PublicPartyLocationReaderFactory<FakeTransaction> for FakeLocations {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl PublicPartyLocationReader + 'tx {
            self.clone()
        }
    }

    #[async_trait::async_trait]
    impl PublicPartyLocationReader for FakeLocations {
        async fn find(
            &mut self,
            location_id: PartyLocationId,
        ) -> Result<Option<PublicPartyLocation>, DiscoverPartyLocationsError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self
                .snapshot_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(DiscoverPartyLocationsError::InconsistentSnapshot);
            }
            Ok(self
                .location
                .clone()
                .filter(|location| location.location_id == location_id))
        }
    }

    fn party_location(location_id: PartyLocationId) -> PublicPartyLocation {
        PublicPartyLocation {
            party_id: PartyId::new(),
            party_name: "Operator".to_owned(),
            party_partner: false,
            location_id,
            roles: BTreeSet::from([PartyLocationRole::BusinessPremises]),
            country: Some(CountryCode::DEU),
            subdivision: None,
            position: None,
            basis: "CALLER_ASSERTED",
            derived: Default::default(),
            attribution: None,
            distance_km: None,
        }
    }

    type TestHandler = GetPublicListingSourceBySlugHandler<
        FakeUnitOfWork,
        FakeReaderFactory,
        FakeLocationDefaults,
        FakeLocations,
    >;

    fn handler(
        state: Arc<Mutex<State>>,
        outcome: Option<ReaderOutcome>,
        begin_fails: bool,
        commit_fails: bool,
    ) -> Result<TestHandler, Box<dyn std::error::Error>> {
        handler_with_location(
            state,
            outcome,
            begin_fails,
            commit_fails,
            FakeLocationDefaults {
                selected: None,
                asserts_business: false,
            },
            FakeLocations::new(None, 0),
        )
    }

    fn handler_with_location(
        state: Arc<Mutex<State>>,
        outcome: Option<ReaderOutcome>,
        begin_fails: bool,
        commit_fails: bool,
        location_defaults: FakeLocationDefaults,
        locations: FakeLocations,
    ) -> Result<TestHandler, Box<dyn std::error::Error>> {
        Ok(GetPublicListingSourceBySlugHandler::new(
            FakeUnitOfWork {
                state: Arc::clone(&state),
                begin_fails,
                commit_fails,
            },
            FakeReaderFactory {
                state,
                summary: summary()?,
                outcome,
            },
            location_defaults,
            locations,
        ))
    }

    fn located_handler(
        state: Arc<Mutex<State>>,
        eligibility: SelectedLocationEligibility,
        locations: FakeLocations,
    ) -> Result<TestHandler, Box<dyn std::error::Error>> {
        selected_handler(state, eligibility, true, locations)
    }

    fn selected_handler(
        state: Arc<Mutex<State>>,
        eligibility: SelectedLocationEligibility,
        asserts_business: bool,
        locations: FakeLocations,
    ) -> Result<TestHandler, Box<dyn std::error::Error>> {
        let location_id = locations
            .location
            .as_ref()
            .map_or_else(PartyLocationId::new, |location| location.location_id);
        handler_with_location(
            state,
            None,
            false,
            false,
            FakeLocationDefaults {
                selected: Some((location_id, eligibility)),
                asserts_business,
            },
            locations,
        )
    }

    #[tokio::test]
    async fn should_return_location_of_the_active_site_the_source_default_selects()
    -> Result<(), Box<dyn std::error::Error>> {
        let location_id = PartyLocationId::new();
        let state = Arc::new(Mutex::new(State::default()));
        let handler = located_handler(
            Arc::clone(&state),
            SelectedLocationEligibility::Active,
            FakeLocations::new(Some(party_location(location_id)), 0),
        )?;

        let profile = handler
            .execute(&context(Principal::Anonymous), request()?)
            .await?;

        let location = profile
            .location
            .ok_or("the selected site should be located")?;
        assert_eq!(Some(CountryCode::DEU), location.country);
        assert_eq!(
            BTreeSet::from([PartyLocationRole::BusinessPremises]),
            location.roles
        );
        assert_eq!(1, lock(&state).commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_pin_a_registered_address_only_for_a_dealer_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let location_id = PartyLocationId::new();
        let mut registered = party_location(location_id);
        registered.roles = BTreeSet::from([PartyLocationRole::RegisteredAddress]);
        registered.position = Some(geo::SpatialPosition::new(
            geo::GeoPoint::new(48.137, 11.575)?,
            geo::SpatialPrecision::Premises,
            None,
        )?);
        for (source_type, pinned) in [
            (ListingSourceType::Dealer, true),
            (ListingSourceType::AuctionHouse, false),
        ] {
            let mut handler = located_handler(
                Arc::new(Mutex::new(State::default())),
                SelectedLocationEligibility::Active,
                FakeLocations::new(Some(registered.clone()), 0),
            )?;
            handler.reader.summary.listing_source_type = source_type;

            let profile = handler
                .execute(&context(Principal::Anonymous), request()?)
                .await?;

            let location = profile
                .location
                .ok_or("the selected site should be located")?;
            assert_eq!(pinned, location.position.is_some(), "{source_type:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_omit_location_without_an_active_default_or_public_geography()
    -> Result<(), Box<dyn std::error::Error>> {
        let retired = FakeLocations::new(Some(party_location(PartyLocationId::new())), 0);
        let retired_reads = Arc::clone(&retired.reads);
        let unasserted = FakeLocations::new(Some(party_location(PartyLocationId::new())), 0);
        let unasserted_reads = Arc::clone(&unasserted.reads);
        let cases = [
            handler(Arc::new(Mutex::new(State::default())), None, false, false)?,
            located_handler(
                Arc::new(Mutex::new(State::default())),
                SelectedLocationEligibility::Retired,
                retired,
            )?,
            located_handler(
                Arc::new(Mutex::new(State::default())),
                SelectedLocationEligibility::Active,
                FakeLocations::new(None, 0),
            )?,
            selected_handler(
                Arc::new(Mutex::new(State::default())),
                SelectedLocationEligibility::Active,
                false,
                unasserted,
            )?,
        ];
        for handler in cases {
            let profile = handler
                .execute(&context(Principal::Anonymous), request()?)
                .await?;

            assert_eq!(None, profile.location);
        }
        assert_eq!(0, retired_reads.load(Ordering::SeqCst));
        assert_eq!(0, unasserted_reads.load(Ordering::SeqCst));
        Ok(())
    }

    #[test]
    fn should_report_transient_location_reads_as_temporarily_unavailable() {
        assert!(matches!(
            GetPublicListingSourceBySlugError::from(LocationDefaultError::TemporarilyUnavailable {
                source: static_error("pool timeout"),
            }),
            GetPublicListingSourceBySlugError::TemporarilyUnavailable { .. }
        ));
        assert!(matches!(
            GetPublicListingSourceBySlugError::from(DiscoverPartyLocationsError::Read(
                static_error("pool timeout")
            )),
            GetPublicListingSourceBySlugError::TemporarilyUnavailable { .. }
        ));
        assert!(matches!(
            GetPublicListingSourceBySlugError::from(DiscoverPartyLocationsError::InvalidState(
                static_error("corrupt roles")
            )),
            GetPublicListingSourceBySlugError::InvalidReadModel { .. }
        ));
    }

    #[tokio::test]
    async fn should_reread_once_in_a_fresh_transaction_when_location_snapshots_disagree()
    -> Result<(), Box<dyn std::error::Error>> {
        let location_id = PartyLocationId::new();
        let state = Arc::new(Mutex::new(State::default()));
        let handler = located_handler(
            Arc::clone(&state),
            SelectedLocationEligibility::Active,
            FakeLocations::new(Some(party_location(location_id)), 1),
        )?;

        let profile = handler
            .execute(&context(Principal::Anonymous), request()?)
            .await?;

        assert!(profile.location.is_some());
        let state = lock(&state);
        assert_eq!(2, state.begins);
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_fail_closed_when_location_snapshots_keep_disagreeing()
    -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(Mutex::new(State::default()));
        let handler = located_handler(
            Arc::clone(&state),
            SelectedLocationEligibility::Active,
            FakeLocations::new(Some(party_location(PartyLocationId::new())), 2),
        )?;

        let result = handler
            .execute(&context(Principal::Anonymous), request()?)
            .await;

        assert!(matches!(
            result,
            Err(GetPublicListingSourceBySlugError::InvalidReadModel { .. })
        ));
        let state = lock(&state);
        assert_eq!(2, state.begins);
        assert_eq!(0, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_allow_anonymous_and_delegated_callers_without_extra_authorization()
    -> Result<(), Box<dyn std::error::Error>> {
        for principal in [
            Principal::Anonymous,
            Principal::User(UserId::new()),
            Principal::DelegatedUser {
                user_id: UserId::new(),
                capabilities: BTreeSet::new(),
            },
        ] {
            let state = Arc::new(Mutex::new(State::default()));
            let handler = handler(Arc::clone(&state), None, false, false)?;

            let result = handler.execute(&context(principal), request()?).await;

            assert!(result.is_ok());
            let state = lock(&state);
            assert_eq!(1, state.begins);
            assert_eq!(1, state.bindings);
            assert_eq!(1, state.reads);
            assert_eq!(1, state.commits);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_missing_detail_to_not_found_after_committing_successful_read()
    -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(Mutex::new(State::default()));
        let handler = handler(
            Arc::clone(&state),
            Some(ReaderOutcome::Missing),
            false,
            false,
        )?;

        let result = handler
            .execute(&context(Principal::Anonymous), request()?)
            .await;

        assert!(matches!(
            result,
            Err(GetPublicListingSourceBySlugError::NotFound)
        ));
        assert_eq!(1, lock(&state).reads);
        assert_eq!(1, lock(&state).commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_preserve_reader_failures_without_mapping_to_not_found()
    -> Result<(), Box<dyn std::error::Error>> {
        for outcome in [
            ReaderOutcome::TemporarilyUnavailable,
            ReaderOutcome::InvalidReadModel,
            ReaderOutcome::Internal,
        ] {
            let state = Arc::new(Mutex::new(State::default()));
            let handler = handler(Arc::clone(&state), Some(outcome), false, false)?;

            let result = handler
                .execute(&context(Principal::Anonymous), request()?)
                .await;

            assert!(matches!(
                result,
                Err(GetPublicListingSourceBySlugError::TemporarilyUnavailable { .. })
                    | Err(GetPublicListingSourceBySlugError::InvalidReadModel { .. })
                    | Err(GetPublicListingSourceBySlugError::Internal { .. })
            ));
            assert_eq!(0, lock(&state).commits);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_transaction_failures() -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(Mutex::new(State::default()));
        let begin_failure = handler(Arc::clone(&state), None, true, false)?
            .execute(&context(Principal::Anonymous), request()?)
            .await;
        assert!(matches!(
            begin_failure,
            Err(GetPublicListingSourceBySlugError::BeginTransaction { .. })
        ));
        assert_eq!(0, lock(&state).reads);

        let state = Arc::new(Mutex::new(State::default()));
        let commit_failure = handler(Arc::clone(&state), None, false, true)?
            .execute(&context(Principal::Anonymous), request()?)
            .await;
        assert!(matches!(
            commit_failure,
            Err(GetPublicListingSourceBySlugError::CommitTransaction { .. })
        ));
        assert_eq!(1, lock(&state).reads);
        assert_eq!(0, lock(&state).commits);
        Ok(())
    }
}
