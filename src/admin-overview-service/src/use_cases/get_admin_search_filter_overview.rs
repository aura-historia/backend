use crate::{
    admin_authorization::begin_admin_overview_read,
    count_distribution::AdminCountDistribution,
    history::{AdminDailySearchFilterStatistics, AdminHistoryDays, AdminOverviewWithHistory},
    ports::{
        AdminDailyStatisticsReader, AdminDailyStatisticsReaderFactory,
        AdminSearchFilterOverviewReader, AdminSearchFilterOverviewReaderFactory,
    },
    query_error::AdminOverviewQueryError,
    tier_quotas::AdminTierQuotas,
    use_cases::get_admin_overview::AdminOverviewUserTierCounts,
    window_counts::AdminWindowCounts,
};
use application::{
    operation_context::OperationContext,
    transaction::{Transaction, UnitOfWork},
};
use localization::Language;
use time::OffsetDateTime;
use user_service::ports::UserAdminReaderFactory;

/// Saved-search counts read live, and match statistics from the latest stored calculation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AdminSearchFilterOverview {
    pub filters: AdminSearchFilterCounts,
    pub per_user: AdminSearchFiltersPerUser,
    pub composition: AdminSearchFilterComposition,
    pub matching: AdminSearchFilterMatching,
    /// `None` until the first calculation is stored.
    pub match_statistics: Option<AdminSearchFilterMatchStatistics>,
}

/// One value per matching evidence policy, so a breakdown always names every policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ByMatchingEvidencePolicy<T> {
    pub text_only: T,
    pub text_and_one_image: T,
    pub enhanced_text_and_four_images: T,
}

/// Exact counts of the current saved searches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminSearchFilterCounts {
    pub total: u64,
    pub by_state: AdminSearchFilterStateCounts,
    pub active_with_notifications: u64,
    pub active_by_matching_evidence_policy: ByMatchingEvidencePolicy<u64>,
    /// Active saved searches per language, most first.
    pub active_by_language: Vec<AdminSearchFilterLanguageCount>,
    /// Saved searches created in each window, whatever their state now.
    pub created: AdminWindowCounts,
    pub intent_translation: AdminIntentTranslationCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminSearchFilterStateCounts {
    pub active: u64,
    pub inactive_by_user: u64,
    pub inactive_by_restricted_plan: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminSearchFilterLanguageCount {
    pub language: Language,
    pub filters: u64,
}

/// Active saved searches with text to match whose English intent translation is missing or was
/// made before match requirements existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminIntentTranslationCounts {
    pub pending: u64,
    /// The pending ones whose translation failed since the saved search was last updated.
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AdminSearchFiltersPerUser {
    /// Over the users with at least one active saved search.
    pub active_filters_per_user: AdminCountDistribution,
    /// Users whose active saved searches reach their tier's limit.
    pub users_at_quota: AdminOverviewUserTierCounts,
}

/// Active saved searches using each criterion; a saved search counts for every one it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminSearchFilterComposition {
    pub text: u64,
    pub enhanced_description: u64,
    pub price: u64,
    pub availability: u64,
    pub geography: u64,
    pub shipping: u64,
    pub listing_sources: u64,
    pub excluded_listing_sources: u64,
    pub auctions: u64,
    /// Listing creation or update dates.
    pub listing_dates: u64,
    /// Lot bidding-opening or scheduled-closing dates.
    pub lot_dates: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminSearchFilterMatching {
    /// The matching run with the latest window, `None` before the first run.
    pub latest_run: Option<AdminSearchFilterMatchingRun>,
    pub last_completed_run_window_end: Option<OffsetDateTime>,
    /// Runs whose window ended in the 720 hours before the read and that were interrupted.
    pub interrupted_runs_last_30_days: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminSearchFilterMatchingRun {
    pub window_end: OffsetDateTime,
    pub status: AdminSearchFilterMatchingRunStatus,
    /// Saved searches the run matches.
    pub filters: u64,
    /// The run's saved searches with at least one failed attempt.
    pub failed_filters: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminSearchFilterMatchingRunStatus {
    Running,
    Completed,
    Interrupted,
}

/// Saved-search match statistics, exact as of `as_of`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdminSearchFilterMatchStatistics {
    pub as_of: OffsetDateTime,
    /// Matches kept at `as_of`, of saved searches in any state.
    pub total: u64,
    /// Matches kept at `as_of` by the window they were created in; matches removed with their
    /// saved search or listing are not counted.
    pub created: AdminWindowCounts,
    /// Matches created in the 168 hours before `as_of`, over the saved searches active at
    /// `as_of`, including those without matches.
    pub per_active_filter_last_7_days: AdminCountDistribution,
    pub active_filters_without_matches_last_30_days: u64,
    /// Feedback on the matches created in the 720 hours before `as_of`, by the policy of their
    /// saved search at `as_of`.
    pub feedback_last_30_days: AdminMatchFeedbackStatistics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminMatchFeedbackStatistics {
    pub all: AdminMatchFeedback,
    pub by_matching_evidence_policy: ByMatchingEvidencePolicy<AdminMatchFeedback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminMatchFeedback {
    pub positive: u64,
    pub negative: u64,
    pub none: u64,
}

/// The live overview with the history of its daily figures.
pub type AdminSearchFilterOverviewWithHistory =
    AdminOverviewWithHistory<AdminSearchFilterOverview, AdminDailySearchFilterStatistics>;

#[async_trait::async_trait]
pub trait GetAdminSearchFilterOverviewUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        history_days: AdminHistoryDays,
    ) -> Result<AdminSearchFilterOverviewWithHistory, AdminOverviewQueryError>;
}

pub struct GetAdminSearchFilterOverviewHandler<U, R, H, A> {
    unit_of_work: U,
    reader: R,
    history: H,
    admins: A,
}

impl<U, R, H, A> GetAdminSearchFilterOverviewHandler<U, R, H, A> {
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
impl<U, R, H, A> GetAdminSearchFilterOverviewUseCase
    for GetAdminSearchFilterOverviewHandler<U, R, H, A>
where
    U: UnitOfWork,
    R: AdminSearchFilterOverviewReaderFactory<U::Tx>,
    H: AdminDailyStatisticsReaderFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
{
    #[tracing::instrument(
        name = "get_admin_search_filter_overview",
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
    ) -> Result<AdminSearchFilterOverviewWithHistory, AdminOverviewQueryError> {
        let mut tx = begin_admin_overview_read(context, &self.unit_of_work, &self.admins).await?;
        let overview = self
            .reader
            .in_transaction(&mut tx)
            .read_search_filter_overview(AdminTierQuotas::active_search_filters())
            .await?;
        let history = self
            .history
            .in_transaction(&mut tx)
            .read_daily_statistics(history_days)
            .await?
            .map(|day| day.search_filters);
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

    impl AdminSearchFilterOverviewReaderFactory<FakeTransaction> for FakeReaderFactory {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl AdminSearchFilterOverviewReader + 'tx {
            lock(&self.state).reader_bindings += 1;
            FakeReader {
                state: Arc::clone(&self.state),
                quotas: Arc::clone(&self.quotas),
                fails: self.fails,
            }
        }
    }

    #[async_trait::async_trait]
    impl AdminSearchFilterOverviewReader for FakeReader {
        async fn read_search_filter_overview(
            &mut self,
            quotas: AdminTierQuotas,
        ) -> Result<AdminSearchFilterOverview, AdminOverviewReadError> {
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

    fn overview() -> AdminSearchFilterOverview {
        AdminSearchFilterOverview {
            filters: AdminSearchFilterCounts {
                total: 4,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    async fn execute(
        reader_fails: bool,
    ) -> (
        Result<AdminSearchFilterOverviewWithHistory, AdminOverviewQueryError>,
        SharedState,
        Option<AdminTierQuotas>,
    ) {
        let state = Arc::new(Mutex::new(State::default()));
        let quotas = Arc::new(Mutex::new(None));
        let result = GetAdminSearchFilterOverviewHandler::new(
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
    async fn should_read_with_the_saved_search_limits_in_admin_transaction() {
        let (result, state, quotas) = execute(false).await;

        match result {
            Ok(read) => assert_eq!(
                AdminOverviewWithHistory {
                    overview: overview(),
                    history: history().map(|day| day.search_filters),
                },
                read
            ),
            Err(error) => panic!("overview read failed: {error}"),
        }
        assert_eq!(Some(AdminTierQuotas::active_search_filters()), quotas);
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
