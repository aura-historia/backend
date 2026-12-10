use application::{
    error::BoxError,
    operation_context::OperationContext,
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use geo::{CountryCode, SubdivisionCode};
use listing_source_core::{EstimatedEligibleByType, ListingSourceType};
use std::collections::BTreeMap;
use time::OffsetDateTime;

use crate::ports::{
    PublicListingSourceCoverageReadError, PublicListingSourceCoverageReader,
    PublicListingSourceCoverageReaderFactory,
};

/// Sources per ListingSourceType; every source has exactly one type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListingSourceCountsByType {
    pub dealers: u64,
    pub auction_houses: u64,
    pub marketplaces: u64,
    pub auction_platforms: u64,
}

impl ListingSourceCountsByType {
    fn add(&mut self, listing_source_type: ListingSourceType, sources: u64) {
        let count = match listing_source_type {
            ListingSourceType::Dealer => &mut self.dealers,
            ListingSourceType::AuctionHouse => &mut self.auction_houses,
            ListingSourceType::Marketplace => &mut self.marketplaces,
            ListingSourceType::AuctionPlatform => &mut self.auction_platforms,
        };
        *count += sources;
    }
}

/// Where coverage counts a source, by the facts the public search's `country` and `subdivision`
/// filters match. A subdivision belongs to its country. A source whose location default gives a
/// subdivision but no country is unlocated here, because no `country` filter matches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicListingSourceCoverageLocation {
    Unlocated,
    Country(CountryCode),
    Subdivision(SubdivisionCode),
}

/// The number of monitored sources of one type at one location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicListingSourceCoverageGroup {
    pub listing_source_type: ListingSourceType,
    pub location: PublicListingSourceCoverageLocation,
    pub sources: u64,
}

/// A country's estimated number of eligible sources per type, as the public sees it: without
/// the administrators' note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicListingSourceCoverageEstimate {
    pub country: CountryCode,
    pub estimated_eligible: EstimatedEligibleByType,
    pub estimated_at: OffsetDateTime,
}

/// Monitored ListingSources, those with at least one ingestion method configured, counted by
/// type and by where they are located at `as_of`, next to each country's estimate. The counts
/// add up by construction: the countries plus `without_country` make `total`, and within each
/// country its subdivisions plus `without_subdivision` make its `sources`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicListingSourceCoverage {
    as_of: OffsetDateTime,
    total: ListingSourceCountsByType,
    without_country: ListingSourceCountsByType,
    by_country: Vec<PublicListingSourceCountryCoverage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicListingSourceCountryCoverage {
    country: CountryCode,
    sources: ListingSourceCountsByType,
    without_subdivision: ListingSourceCountsByType,
    by_subdivision: Vec<PublicListingSourceSubdivisionCoverage>,
    estimate: Option<PublicListingSourceCoverageEstimate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicListingSourceSubdivisionCoverage {
    subdivision: SubdivisionCode,
    sources: ListingSourceCountsByType,
}

impl PublicListingSourceCoverage {
    /// Adds up the groups and attaches each country's estimate; countries and their
    /// subdivisions are ordered by code. Groups may repeat a type and location. A country with
    /// an estimate is listed even without a monitored source.
    pub fn tally(
        as_of: OffsetDateTime,
        groups: impl IntoIterator<Item = PublicListingSourceCoverageGroup>,
        estimates: impl IntoIterator<Item = PublicListingSourceCoverageEstimate>,
    ) -> Self {
        let mut total = ListingSourceCountsByType::default();
        let mut without_country = ListingSourceCountsByType::default();
        let mut by_country = BTreeMap::<&'static str, PublicListingSourceCountryCoverage>::new();
        for group in groups {
            total.add(group.listing_source_type, group.sources);
            let (country, subdivision) = match group.location {
                PublicListingSourceCoverageLocation::Unlocated => {
                    without_country.add(group.listing_source_type, group.sources);
                    continue;
                }
                PublicListingSourceCoverageLocation::Country(country) => (country, None),
                PublicListingSourceCoverageLocation::Subdivision(subdivision) => {
                    (subdivision.country(), Some(subdivision))
                }
            };
            by_country
                .entry(country.alpha2())
                .or_insert_with(|| PublicListingSourceCountryCoverage::empty(country))
                .add(group.listing_source_type, subdivision, group.sources);
        }
        for estimate in estimates {
            by_country
                .entry(estimate.country.alpha2())
                .or_insert_with(|| PublicListingSourceCountryCoverage::empty(estimate.country))
                .estimate = Some(estimate);
        }

        Self {
            as_of,
            total,
            without_country,
            by_country: by_country.into_values().collect(),
        }
    }

    pub const fn as_of(&self) -> OffsetDateTime {
        self.as_of
    }

    pub const fn total(&self) -> ListingSourceCountsByType {
        self.total
    }

    /// Sources without a location default that gives a country.
    pub const fn without_country(&self) -> ListingSourceCountsByType {
        self.without_country
    }

    /// Countries with at least one source or an estimate, ordered by code.
    pub fn by_country(&self) -> &[PublicListingSourceCountryCoverage] {
        &self.by_country
    }
}

impl PublicListingSourceCountryCoverage {
    fn empty(country: CountryCode) -> Self {
        Self {
            country,
            sources: ListingSourceCountsByType::default(),
            without_subdivision: ListingSourceCountsByType::default(),
            by_subdivision: Vec::new(),
            estimate: None,
        }
    }

    fn add(
        &mut self,
        listing_source_type: ListingSourceType,
        subdivision: Option<SubdivisionCode>,
        sources: u64,
    ) {
        self.sources.add(listing_source_type, sources);
        let Some(subdivision) = subdivision else {
            self.without_subdivision.add(listing_source_type, sources);
            return;
        };
        let position = self
            .by_subdivision
            .binary_search_by_key(&subdivision.as_str(), |entry| entry.subdivision.as_str());
        let entry = match position {
            Ok(index) => &mut self.by_subdivision[index],
            Err(index) => {
                self.by_subdivision.insert(
                    index,
                    PublicListingSourceSubdivisionCoverage {
                        subdivision,
                        sources: ListingSourceCountsByType::default(),
                    },
                );
                &mut self.by_subdivision[index]
            }
        };
        entry.sources.add(listing_source_type, sources);
    }

    pub const fn country(&self) -> CountryCode {
        self.country
    }

    pub const fn sources(&self) -> ListingSourceCountsByType {
        self.sources
    }

    /// Sources in the country without a location default that gives a subdivision.
    pub const fn without_subdivision(&self) -> ListingSourceCountsByType {
        self.without_subdivision
    }

    /// Subdivisions with at least one source, ordered by code.
    pub fn by_subdivision(&self) -> &[PublicListingSourceSubdivisionCoverage] {
        &self.by_subdivision
    }

    /// The country's estimated eligible sources; `None` when no type is estimated.
    pub const fn estimate(&self) -> Option<PublicListingSourceCoverageEstimate> {
        self.estimate
    }
}

impl PublicListingSourceSubdivisionCoverage {
    pub const fn subdivision(&self) -> SubdivisionCode {
        self.subdivision
    }

    pub const fn sources(&self) -> ListingSourceCountsByType {
        self.sources
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GetPublicListingSourceCoverageError {
    #[error("temporary public listing source coverage failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid public listing source coverage read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin public listing source coverage transaction")]
    BeginTransaction {
        #[source]
        source: TransactionError,
    },
    #[error("failed to commit public listing source coverage transaction")]
    CommitTransaction {
        #[source]
        source: TransactionError,
    },
}

#[async_trait::async_trait]
pub trait GetPublicListingSourceCoverageUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
    ) -> Result<PublicListingSourceCoverage, GetPublicListingSourceCoverageError>;
}

pub struct GetPublicListingSourceCoverageHandler<U, R> {
    unit_of_work: U,
    reader: R,
}

impl<U, R> GetPublicListingSourceCoverageHandler<U, R> {
    pub fn new(unit_of_work: U, reader: R) -> Self {
        Self {
            unit_of_work,
            reader,
        }
    }
}

#[async_trait::async_trait]
impl<U, R> GetPublicListingSourceCoverageUseCase for GetPublicListingSourceCoverageHandler<U, R>
where
    U: UnitOfWork,
    R: PublicListingSourceCoverageReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_public_listing_source_coverage",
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
    ) -> Result<PublicListingSourceCoverage, GetPublicListingSourceCoverageError> {
        let mut tx =
            self.unit_of_work.begin().await.map_err(|source| {
                GetPublicListingSourceCoverageError::BeginTransaction { source }
            })?;
        let coverage = self.reader.in_transaction(&mut tx).read_coverage().await?;
        tx.commit()
            .await
            .map_err(|source| GetPublicListingSourceCoverageError::CommitTransaction { source })?;

        Ok(coverage)
    }
}

impl From<PublicListingSourceCoverageReadError> for GetPublicListingSourceCoverageError {
    fn from(value: PublicListingSourceCoverageReadError) -> Self {
        match value {
            PublicListingSourceCoverageReadError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            PublicListingSourceCoverageReadError::InvalidReadModel { source } => {
                Self::InvalidReadModel { source }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::{
        error::static_error,
        operation_context::{CorrelationId, Principal, RequestId},
    };
    use geo::reference::ReferenceRelease;
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::macros::datetime;

    const AS_OF: OffsetDateTime = datetime!(2026-12-08 12:00 UTC);

    fn subdivision(code: &str) -> SubdivisionCode {
        SubdivisionCode::from_code(code, ReferenceRelease::CURRENT)
            .unwrap_or_else(|error| panic!("valid test subdivision: {error}"))
    }

    fn group(
        listing_source_type: ListingSourceType,
        location: PublicListingSourceCoverageLocation,
        sources: u64,
    ) -> PublicListingSourceCoverageGroup {
        PublicListingSourceCoverageGroup {
            listing_source_type,
            location,
            sources,
        }
    }

    fn counts(
        dealers: u64,
        auction_houses: u64,
        marketplaces: u64,
        auction_platforms: u64,
    ) -> ListingSourceCountsByType {
        ListingSourceCountsByType {
            dealers,
            auction_houses,
            marketplaces,
            auction_platforms,
        }
    }

    fn sum(
        values: impl IntoIterator<Item = ListingSourceCountsByType>,
    ) -> ListingSourceCountsByType {
        values
            .into_iter()
            .fold(ListingSourceCountsByType::default(), |sum, value| {
                counts(
                    sum.dealers + value.dealers,
                    sum.auction_houses + value.auction_houses,
                    sum.marketplaces + value.marketplaces,
                    sum.auction_platforms + value.auction_platforms,
                )
            })
    }

    #[test]
    fn should_nest_subdivisions_in_their_country_and_add_up_every_level() {
        use ListingSourceType::{AuctionHouse, AuctionPlatform, Dealer, Marketplace};
        use PublicListingSourceCoverageLocation::{Country, Subdivision, Unlocated};

        let coverage = PublicListingSourceCoverage::tally(
            AS_OF,
            [
                group(Dealer, Subdivision(subdivision("DE-BY")), 3),
                group(AuctionHouse, Country(CountryCode::DEU), 2),
                group(Dealer, Subdivision(subdivision("DE-BE")), 1),
                group(Marketplace, Unlocated, 4),
                group(AuctionPlatform, Country(CountryCode::AUT), 1),
                group(Dealer, Subdivision(subdivision("DE-BY")), 2),
            ],
            [],
        );

        assert_eq!(AS_OF, coverage.as_of());
        assert_eq!(counts(6, 2, 4, 1), coverage.total());
        assert_eq!(counts(0, 0, 4, 0), coverage.without_country());
        let countries = coverage.by_country();
        assert_eq!(
            vec!["AT", "DE"],
            countries
                .iter()
                .map(|country| country.country().alpha2())
                .collect::<Vec<_>>()
        );
        let germany = &countries[1];
        assert_eq!(counts(6, 2, 0, 0), germany.sources());
        assert_eq!(counts(0, 2, 0, 0), germany.without_subdivision());
        assert_eq!(
            vec![("DE-BE", counts(1, 0, 0, 0)), ("DE-BY", counts(5, 0, 0, 0))],
            germany
                .by_subdivision()
                .iter()
                .map(|entry| (entry.subdivision().as_str(), entry.sources()))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            coverage.total(),
            sum(countries
                .iter()
                .map(PublicListingSourceCountryCoverage::sources)
                .chain([coverage.without_country()]))
        );
        for country in countries {
            assert_eq!(
                country.sources(),
                sum(country
                    .by_subdivision()
                    .iter()
                    .map(PublicListingSourceSubdivisionCoverage::sources)
                    .chain([country.without_subdivision()]))
            );
        }
    }

    #[test]
    fn should_attach_estimates_and_list_estimated_countries_without_sources() {
        use listing_source_core::EstimatedEligible;
        let estimated = |dealers| PublicListingSourceCoverageEstimate {
            country: CountryCode::CHE,
            estimated_eligible: EstimatedEligibleByType::default().with(
                ListingSourceType::Dealer,
                Some(
                    EstimatedEligible::new(dealers)
                        .unwrap_or_else(|error| panic!("valid estimate: {error}")),
                ),
            ),
            estimated_at: AS_OF,
        };
        let germany = PublicListingSourceCoverageEstimate {
            country: CountryCode::DEU,
            ..estimated(2_000)
        };

        let coverage = PublicListingSourceCoverage::tally(
            AS_OF,
            [group(
                ListingSourceType::Dealer,
                PublicListingSourceCoverageLocation::Country(CountryCode::DEU),
                3,
            )],
            [estimated(200), germany],
        );

        let countries = coverage.by_country();
        assert_eq!(
            vec![
                (
                    "CH",
                    ListingSourceCountsByType::default(),
                    Some(estimated(200))
                ),
                ("DE", counts(3, 0, 0, 0), Some(germany)),
            ],
            countries
                .iter()
                .map(|country| (
                    country.country().alpha2(),
                    country.sources(),
                    country.estimate()
                ))
                .collect::<Vec<_>>()
        );
        let switzerland = &countries[0];
        assert_eq!(
            ListingSourceCountsByType::default(),
            switzerland.without_subdivision()
        );
        assert!(switzerland.by_subdivision().is_empty());
        assert_eq!(counts(3, 0, 0, 0), coverage.total());
    }

    #[test]
    fn should_report_zero_for_every_type_without_sources() {
        let coverage = PublicListingSourceCoverage::tally(AS_OF, [], []);

        assert_eq!(ListingSourceCountsByType::default(), coverage.total());
        assert_eq!(
            ListingSourceCountsByType::default(),
            coverage.without_country()
        );
        assert!(coverage.by_country().is_empty());
    }

    #[derive(Default)]
    struct State {
        begins: usize,
        reads: usize,
        commits: usize,
    }

    #[derive(Clone, Copy, Default)]
    struct Failures {
        begin: bool,
        read: bool,
        commit: bool,
    }

    struct FakeUnitOfWork {
        state: Arc<Mutex<State>>,
        failures: Failures,
    }

    struct FakeTransaction {
        state: Arc<Mutex<State>>,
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
            if self.failures.begin {
                return Err(TransactionError::BeginFailed(static_error(
                    "test transaction failure",
                )));
            }
            lock(&self.state).begins += 1;
            Ok(FakeTransaction {
                state: Arc::clone(&self.state),
                commit_fails: self.failures.commit,
            })
        }
    }

    struct FakeReaderFactory {
        state: Arc<Mutex<State>>,
        fails: bool,
    }

    struct FakeReader {
        state: Arc<Mutex<State>>,
        fails: bool,
    }

    impl PublicListingSourceCoverageReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl PublicListingSourceCoverageReader + 'tx {
            FakeReader {
                state: Arc::clone(&self.state),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl PublicListingSourceCoverageReader for FakeReader {
        async fn read_coverage(
            &mut self,
        ) -> Result<PublicListingSourceCoverage, PublicListingSourceCoverageReadError> {
            lock(&self.state).reads += 1;
            if self.fails {
                return Err(
                    PublicListingSourceCoverageReadError::TemporarilyUnavailable {
                        source: static_error("reader unavailable"),
                    },
                );
            }
            Ok(coverage())
        }
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        match value.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn coverage() -> PublicListingSourceCoverage {
        PublicListingSourceCoverage::tally(
            AS_OF,
            [group(
                ListingSourceType::Dealer,
                PublicListingSourceCoverageLocation::Country(CountryCode::DEU),
                1,
            )],
            [],
        )
    }

    async fn execute(
        state: &Arc<Mutex<State>>,
        failures: Failures,
    ) -> Result<PublicListingSourceCoverage, GetPublicListingSourceCoverageError> {
        GetPublicListingSourceCoverageHandler::new(
            FakeUnitOfWork {
                state: Arc::clone(state),
                failures,
            },
            FakeReaderFactory {
                state: Arc::clone(state),
                fails: failures.read,
            },
        )
        .execute(&OperationContext {
            principal: Principal::Anonymous,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        })
        .await
    }

    #[tokio::test]
    async fn should_read_coverage_in_one_committed_transaction() {
        let state = Arc::new(Mutex::new(State::default()));

        let result = execute(&state, Failures::default()).await;

        assert_eq!(coverage(), result.unwrap_or_else(|error| panic!("{error}")));
        let state = lock(&state);
        assert_eq!((1, 1, 1), (state.begins, state.reads, state.commits));
    }

    #[tokio::test]
    async fn should_preserve_reader_failure_without_committing() {
        let state = Arc::new(Mutex::new(State::default()));

        let result = execute(
            &state,
            Failures {
                read: true,
                ..Failures::default()
            },
        )
        .await;

        assert!(matches!(
            result,
            Err(GetPublicListingSourceCoverageError::TemporarilyUnavailable { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }

    #[tokio::test]
    async fn should_preserve_transaction_failures() {
        let state = Arc::new(Mutex::new(State::default()));

        let begin = execute(
            &state,
            Failures {
                begin: true,
                ..Failures::default()
            },
        )
        .await;
        let commit = execute(
            &state,
            Failures {
                commit: true,
                ..Failures::default()
            },
        )
        .await;

        assert!(matches!(
            begin,
            Err(GetPublicListingSourceCoverageError::BeginTransaction { .. })
        ));
        assert!(matches!(
            commit,
            Err(GetPublicListingSourceCoverageError::CommitTransaction { .. })
        ));
        let state = lock(&state);
        assert_eq!((1, 1, 0), (state.begins, state.reads, state.commits));
    }
}
