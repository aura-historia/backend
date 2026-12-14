use crate::{
    admin_authorization::begin_admin_overview_read,
    count_distribution::AdminCountDistribution,
    history::{AdminDailyListingSourceStatistics, AdminHistoryDays, AdminOverviewWithHistory},
    listing_source_type_breakdown::ByListingSourceType,
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory,
        AdminListingSourceOverviewReader, AdminListingSourceOverviewReaderFactory,
    },
    query_error::AdminOverviewQueryError,
    use_cases::{
        get_admin_overview::AdminOverviewListingSourceMethodAssignmentCounts,
        get_admin_product_listing_overview::AdminProductListingMeasurement,
    },
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use geo::CountryCode;
use listing_source_core::PlatformTechnology;
use time::OffsetDateTime;
use user_service::ports::UserAdminReaderFactory;

/// ListingSource counts read live, and per-source ProductListing statistics from the latest
/// stored calculation.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminListingSourceOverview {
    pub sources: AdminListingSourceCounts,
    /// `None` until the first calculation is stored.
    pub listing_statistics: Option<AdminListingSourceListingStatistics>,
}

/// Exact counts of the current ListingSources.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminListingSourceCounts {
    pub total: u64,
    pub by_type: ByListingSourceType<u64>,
    /// Located sources per country, most sources first.
    pub by_country: Vec<AdminListingSourceCountryCount>,
    pub without_country: u64,
    /// Sources per platform technology, most sources first.
    pub by_platform_technology: Vec<AdminListingSourcePlatformTechnologyCount>,
    pub without_platform_technology: u64,
    pub without_ingestion_method: u64,
    /// Source-method assignments: a source with several ingestion methods counts for each.
    pub method_assignments: AdminOverviewListingSourceMethodAssignmentCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminListingSourceCountryCount {
    pub country: CountryCode,
    pub sources: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminListingSourcePlatformTechnologyCount {
    pub platform_technology: PlatformTechnology,
    pub sources: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdminListingSourceListingStatistics {
    /// When the stored calculation's snapshot was taken.
    pub as_of: OffsetDateTime,
    /// Whether [`AdminListingSourceGroupStatistics::listings_per_source`] counted every listing
    /// or was estimated from a sample; presence and activity are always exact.
    pub listings_per_source_measurement: AdminProductListingMeasurement,
    pub all: AdminListingSourceGroupStatistics,
    pub by_type: ByListingSourceType<AdminListingSourceGroupStatistics>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminListingSourceGroupStatistics {
    pub presence: AdminListingSourcePresence,
    /// Over the sources with at least one listing: `with_active_listings` plus
    /// `only_withdrawn_listings` of [`Self::presence`].
    pub listings_per_source: AdminListingsPerSource,
    pub activity: AdminListingSourceActivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminListingSourcePresence {
    pub with_active_listings: u64,
    pub only_withdrawn_listings: u64,
    /// Current sources without a listing in the calculation, including sources created since.
    pub without_listings: u64,
}

/// How many listings the sources of a group have; all zero for a group without sources.
/// Estimated per source from a sample when the measurement says so: a source with few listings
/// can then count zero, so the median and p90 are rough while the mean stays unbiased.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminListingsPerSource {
    pub total: AdminCountDistribution,
    pub active: AdminCountDistribution,
    pub withdrawn: AdminCountDistribution,
    /// Active listings whose availability is sold out, unavailable or out of stock.
    pub active_sold_or_unavailable: AdminCountDistribution,
    /// The other active listings, including reserved ones and those without availability.
    pub active_other: AdminCountDistribution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminListingSourceActivity {
    pub listings_created_last_7_days: u64,
    pub sources_with_new_listings_last_7_days: u64,
    /// Sources with active listings whose newest listing is older than 30 days.
    pub quiet_sources: u64,
}

/// The live overview with the history of its daily figures.
pub type AdminListingSourceOverviewWithHistory =
    AdminOverviewWithHistory<AdminListingSourceOverview, AdminDailyListingSourceStatistics>;

#[async_trait::async_trait]
pub trait GetAdminListingSourceOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        history_days: AdminHistoryDays,
    ) -> Result<AdminListingSourceOverviewWithHistory, AdminOverviewQueryError>;
}

pub struct GetAdminListingSourceOverviewHandler<U, R, H, A> {
    unit_of_work: U,
    reader: R,
    history: H,
    admins: A,
}

impl<U, R, H, A> GetAdminListingSourceOverviewHandler<U, R, H, A> {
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
impl<U, R, H, A> GetAdminListingSourceOverviewUseCase
    for GetAdminListingSourceOverviewHandler<U, R, H, A>
where
    U: UnitOfWork,
    R: AdminListingSourceOverviewReaderFactory<U::Tx>,
    H: AdminDailyStatisticsReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_listing_source_overview",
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
    ) -> Result<AdminListingSourceOverviewWithHistory, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self
            .reader
            .in_transaction(&mut tx)
            .read_listing_source_overview()
            .await?;
        let history = self
            .history
            .in_transaction(&mut tx)
            .read_daily_statistics(history_days)
            .await?
            .map(|day| day.listing_sources);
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
        fails: bool,
    }

    struct FakeReader {
        state: SharedState,
        fails: bool,
    }

    impl AdminListingSourceOverviewReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminListingSourceOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminListingSourceOverviewReader for FakeReader {
        async fn read_listing_source_overview(
            &mut self,
        ) -> Result<AdminListingSourceOverview, AdminOverviewReadError> {
            lock(&self.state).reads += 1;
            if self.fails {
                return Err(AdminOverviewReadError::InvalidReadModel {
                    source: static_error("invalid statistics"),
                });
            }
            Ok(overview())
        }
    }

    fn overview() -> AdminListingSourceOverview {
        AdminListingSourceOverview {
            sources: AdminListingSourceCounts {
                total: 2,
                ..Default::default()
            },
            listing_statistics: None,
        }
    }

    async fn execute(
        reader_fails: bool,
    ) -> (
        Result<AdminListingSourceOverviewWithHistory, AdminOverviewQueryError>,
        SharedState,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let result = GetAdminListingSourceOverviewHandler::new(
            FakeUnitOfWork::new(&state),
            FakeReaderFactory {
                state: Arc::clone(&state),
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
        (result, state)
    }

    #[tokio::test]
    async fn should_read_listing_source_overview_in_admin_transaction() {
        let (result, state) = execute(false).await;

        match result {
            Ok(read) => assert_eq!(
                AdminOverviewWithHistory {
                    overview: overview(),
                    history: history().map(|day| day.listing_sources),
                },
                read
            ),
            Err(error) => panic!("overview read failed: {error}"),
        }
        let state = lock(&state);
        assert_eq!(1, state.begins);
        assert_eq!(1, state.admin_reads);
        assert_eq!(1, state.reads);
        assert_eq!(vec![AdminHistoryDays::DEFAULT.get()], state.history_reads);
        assert_eq!(1, state.commits);
    }

    #[tokio::test]
    async fn should_preserve_reader_failure_without_committing() {
        let (result, state) = execute(true).await;

        assert!(matches!(
            result,
            Err(AdminOverviewQueryError::ReaderInvalidReadModel { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
