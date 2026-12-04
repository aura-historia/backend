use crate::{
    admin_authorization::begin_admin_overview_read,
    history::{AdminDailyProductListingStatistics, AdminHistoryDays, AdminOverviewWithHistory},
    listing_source_type_breakdown::ByListingSourceType,
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory,
        AdminProductListingOverviewReader, AdminProductListingOverviewReaderFactory,
    },
    query_error::AdminOverviewQueryError,
    use_cases::get_admin_overview::AdminOverviewProductListings,
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use user_service::ports::UserAdminReaderFactory;

/// ProductListing counts, the same as the admin overview's, and content statistics of the
/// active ProductListings, overall and by the type of their source.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminProductListingOverview {
    pub counts: AdminOverviewProductListings,
    /// How [`Self::all`] and [`Self::by_type`] were measured.
    pub measurement: AdminProductListingMeasurement,
    pub all: AdminProductListingContentStatistics,
    pub by_type: ByListingSourceType<AdminProductListingContentStatistics>,
}

/// Whether the statistics cover every active listing or a random sample of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminProductListingMeasurement {
    Exact,
    Sample,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminProductListingContentStatistics {
    /// The active listings measured: all of them, or those in the sample.
    pub listings: u64,
    /// Characters, over the listings with a title.
    pub title_length: AdminValueDistribution,
    /// Characters, over the listings with a description.
    pub description_length: AdminValueDistribution,
    /// Over every measured listing, including those without images.
    pub image_count: AdminValueDistribution,
    pub coverage: AdminProductListingCoverage,
}

/// All zero when no measured listing has the value.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminValueDistribution {
    pub mean: f64,
    pub p10: f64,
    pub median: f64,
    pub p90: f64,
}

/// Shares of the measured listings, each between zero and one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminProductListingCoverage {
    pub title: f64,
    pub description: f64,
    pub images: f64,
    pub availability: f64,
    /// Shares by availability; they add up to [`Self::availability`].
    pub by_availability: AdminAvailabilityShares,
    pub embedding: f64,
    pub price: AdminPriceKindShares,
}

/// Shares of the measured listings per current source availability.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminAvailabilityShares {
    pub available: f64,
    pub in_stock: f64,
    pub limited_availability: f64,
    pub back_order: f64,
    pub made_to_order: f64,
    pub pre_order: f64,
    pub pre_sale: f64,
    pub unavailable: f64,
    pub reserved: f64,
    pub out_of_stock: f64,
    pub sold_out: f64,
}

/// Shares of the measured listings by asking-price kind; they add up to one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminPriceKindShares {
    pub monetary: f64,
    pub range: f64,
    pub on_request: f64,
    pub none: f64,
}

/// The live overview with the history of its daily figures.
pub type AdminProductListingOverviewWithHistory =
    AdminOverviewWithHistory<AdminProductListingOverview, AdminDailyProductListingStatistics>;

#[async_trait::async_trait]
pub trait GetAdminProductListingOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        history_days: AdminHistoryDays,
    ) -> Result<AdminProductListingOverviewWithHistory, AdminOverviewQueryError>;
}

pub struct GetAdminProductListingOverviewHandler<U, R, H, A> {
    unit_of_work: U,
    reader: R,
    history: H,
    admins: A,
}

impl<U, R, H, A> GetAdminProductListingOverviewHandler<U, R, H, A> {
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
impl<U, R, H, A> GetAdminProductListingOverviewUseCase
    for GetAdminProductListingOverviewHandler<U, R, H, A>
where
    U: UnitOfWork,
    R: AdminProductListingOverviewReaderFactory<U::Tx>,
    H: AdminDailyStatisticsReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_product_listing_overview",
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
    ) -> Result<AdminProductListingOverviewWithHistory, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self
            .reader
            .in_transaction(&mut tx)
            .read_product_listing_overview()
            .await?;
        let history = self
            .history
            .in_transaction(&mut tx)
            .read_daily_statistics(history_days)
            .await?
            .map(|day| day.product_listings);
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

    impl AdminProductListingOverviewReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminProductListingOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminProductListingOverviewReader for FakeReader {
        async fn read_product_listing_overview(
            &mut self,
        ) -> Result<AdminProductListingOverview, AdminOverviewReadError> {
            lock(&self.state).reads += 1;
            if self.fails {
                return Err(AdminOverviewReadError::TemporarilyUnavailable {
                    source: static_error("sample unavailable"),
                });
            }
            Ok(overview())
        }
    }

    fn overview() -> AdminProductListingOverview {
        AdminProductListingOverview {
            counts: AdminOverviewProductListings {
                total: 9,
                ..Default::default()
            },
            measurement: AdminProductListingMeasurement::Sample,
            all: AdminProductListingContentStatistics {
                listings: 7,
                ..Default::default()
            },
            by_type: ByListingSourceType::default(),
        }
    }

    async fn execute(
        reader_fails: bool,
    ) -> (
        Result<AdminProductListingOverviewWithHistory, AdminOverviewQueryError>,
        SharedState,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let result = GetAdminProductListingOverviewHandler::new(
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
    async fn should_read_product_listing_overview_in_admin_transaction() {
        let (result, state) = execute(false).await;

        match result {
            Ok(read) => assert_eq!(
                AdminOverviewWithHistory {
                    overview: overview(),
                    history: history().map(|day| day.product_listings),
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
            Err(AdminOverviewQueryError::ReaderTemporarilyUnavailable { .. })
        ));
        assert_eq!(0, lock(&state).commits);
    }
}
