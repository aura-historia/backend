//! Keeps Loops' lifecycle properties current for every user with marketing consent: clears the
//! contacts of users who lost it, then pushes each changed snapshot, in bounded batches.
//! A contact that was skipped or failed keeps its record and is retried after a delay.

use crate::{
    ports::{
        MarketingLifecyclePropertyError, MarketingLifecyclePropertyWriter,
        MarketingLifecyclePushLedger, MarketingLifecycleSnapshotReader,
        MarketingLifecycleStoreError,
    },
    use_cases::commands::marketing_lifecycle_push::{
        MarketingLifecycleClearOutcome, MarketingLifecyclePushOutcome, MarketingLifecycleStepError,
        clear_withdrawal, push_snapshot,
    },
};
use std::num::NonZeroU16;
use tracing::warn;

/// How long scheduled runs leave out a contact that was skipped or gave an unusable answer, so
/// such contacts cannot use up every run's budget or fail every run.
const RETRY_DELAY: time::Duration = time::Duration::days(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleSyncLimits {
    /// Users per snapshot query.
    pub batch_size: NonZeroU16,
    /// Contacts a run sends to the provider at most; the next run continues.
    pub max_provider_contacts: u32,
}

/// Why a run stopped before it reached every user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketingLifecycleSyncStop {
    /// The run reached [`MarketingLifecycleSyncLimits::max_provider_contacts`].
    ContactLimit,
    /// The provider throttled or was unavailable.
    Provider(MarketingLifecyclePropertyError),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarketingLifecycleSyncReport {
    pub pushed: u32,
    pub unchanged: u32,
    pub skipped_missing_contact: u32,
    pub skipped_other_contact: u32,
    pub cleared: u32,
    pub forgotten_without_write: u32,
    /// Contacts the provider gave an unusable answer about.
    pub failed: u32,
    pub stopped: Option<MarketingLifecycleSyncStop>,
}

impl MarketingLifecycleSyncReport {
    /// A run that left work for the next one because of a failure, not because of its limit.
    pub fn is_success(&self) -> bool {
        self.failed == 0 && !matches!(self.stopped, Some(MarketingLifecycleSyncStop::Provider(_)))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncMarketingLifecyclePropertiesError {
    #[error("lifecycle property store failed")]
    Store(#[source] MarketingLifecycleStoreError),
}

#[async_trait::async_trait]
pub trait SyncMarketingLifecyclePropertiesUseCase: Send + Sync {
    async fn execute(
        &self,
        limits: MarketingLifecycleSyncLimits,
    ) -> Result<MarketingLifecycleSyncReport, SyncMarketingLifecyclePropertiesError>;
}

pub struct SyncMarketingLifecyclePropertiesHandler<R, L, W> {
    reader: R,
    ledger: L,
    writer: W,
}

impl<R, L, W> SyncMarketingLifecyclePropertiesHandler<R, L, W> {
    pub fn new(reader: R, ledger: L, writer: W) -> Self {
        Self {
            reader,
            ledger,
            writer,
        }
    }
}

#[async_trait::async_trait]
impl<R, L, W> SyncMarketingLifecyclePropertiesUseCase
    for SyncMarketingLifecyclePropertiesHandler<R, L, W>
where
    R: MarketingLifecycleSnapshotReader,
    L: MarketingLifecyclePushLedger,
    W: MarketingLifecyclePropertyWriter,
{
    async fn execute(
        &self,
        limits: MarketingLifecycleSyncLimits,
    ) -> Result<MarketingLifecycleSyncReport, SyncMarketingLifecyclePropertiesError> {
        let mut run = Run {
            report: MarketingLifecycleSyncReport::default(),
            remaining_contacts: limits.max_provider_contacts,
        };
        // Withdrawals first: clearing a contact matters more than refreshing one.
        self.clear_withdrawals(&mut run, limits.batch_size).await?;
        if run.report.stopped.is_none() {
            self.push_snapshots(&mut run, limits.batch_size).await?;
        }
        Ok(run.report)
    }
}

impl<R, L, W> SyncMarketingLifecyclePropertiesHandler<R, L, W>
where
    R: MarketingLifecycleSnapshotReader,
    L: MarketingLifecyclePushLedger,
    W: MarketingLifecyclePropertyWriter,
{
    async fn clear_withdrawals(
        &self,
        run: &mut Run,
        batch_size: NonZeroU16,
    ) -> Result<(), SyncMarketingLifecyclePropertiesError> {
        let mut after = None;
        loop {
            let batch = self
                .reader
                .withdrawn_after(after, batch_size)
                .await
                .map_err(SyncMarketingLifecyclePropertiesError::Store)?;
            for withdrawal in &batch {
                if !run.take_contact() {
                    return Ok(());
                }
                match clear_withdrawal(&self.writer, &self.ledger, withdrawal).await {
                    Ok(MarketingLifecycleClearOutcome::Cleared) => run.report.cleared += 1,
                    Ok(MarketingLifecycleClearOutcome::ForgottenWithoutWrite) => {
                        run.report.forgotten_without_write += 1;
                    }
                    Err(error) => {
                        let Some(failure) = run.contact_failure(error)? else {
                            return Ok(());
                        };
                        log_contact_failure(failure);
                        self.ledger
                            .defer_clear(withdrawal, RETRY_DELAY)
                            .await
                            .map_err(SyncMarketingLifecyclePropertiesError::Store)?;
                    }
                }
            }
            match batch.last() {
                Some(last) if batch.len() == usize::from(batch_size.get()) => {
                    after = Some(last.contact.user_id);
                }
                _ => return Ok(()),
            }
        }
    }

    async fn push_snapshots(
        &self,
        run: &mut Run,
        batch_size: NonZeroU16,
    ) -> Result<(), SyncMarketingLifecyclePropertiesError> {
        let mut after = None;
        loop {
            let batch = self
                .reader
                .eligible_after(after, batch_size)
                .await
                .map_err(SyncMarketingLifecyclePropertiesError::Store)?;
            for snapshot in &batch {
                if snapshot.is_pushed() {
                    run.report.unchanged += 1;
                    continue;
                }
                if !run.take_contact() {
                    return Ok(());
                }
                let deferred = match push_snapshot(&self.writer, &self.ledger, snapshot).await {
                    Ok(MarketingLifecyclePushOutcome::Pushed) => {
                        run.report.pushed += 1;
                        false
                    }
                    Ok(MarketingLifecyclePushOutcome::Unchanged) => {
                        run.report.unchanged += 1;
                        false
                    }
                    Ok(MarketingLifecyclePushOutcome::SkippedMissingContact) => {
                        run.report.skipped_missing_contact += 1;
                        true
                    }
                    Ok(MarketingLifecyclePushOutcome::SkippedOtherContact) => {
                        run.report.skipped_other_contact += 1;
                        true
                    }
                    Err(error) => {
                        let Some(failure) = run.contact_failure(error)? else {
                            return Ok(());
                        };
                        log_contact_failure(failure);
                        true
                    }
                };
                if deferred {
                    self.ledger
                        .defer(snapshot.target.user_id, RETRY_DELAY)
                        .await
                        .map_err(SyncMarketingLifecyclePropertiesError::Store)?;
                }
            }
            match batch.last() {
                Some(last) if batch.len() == usize::from(batch_size.get()) => {
                    after = Some(last.target.user_id);
                }
                _ => return Ok(()),
            }
        }
    }
}

struct Run {
    report: MarketingLifecycleSyncReport,
    remaining_contacts: u32,
}

impl Run {
    /// Takes one contact from the run's budget, or stops the run when it is spent.
    fn take_contact(&mut self) -> bool {
        if self.remaining_contacts == 0 {
            self.report.stopped = Some(MarketingLifecycleSyncStop::ContactLimit);
            return false;
        }
        self.remaining_contacts -= 1;
        true
    }

    /// Classifies a failed step. A store failure ends the run with an error; a provider failure
    /// that would repeat for every contact stops it (`None`); one about this contact counts as
    /// failed and is returned, so the caller defers the contact.
    fn contact_failure(
        &mut self,
        error: MarketingLifecycleStepError,
    ) -> Result<Option<MarketingLifecyclePropertyError>, SyncMarketingLifecyclePropertiesError>
    {
        match error {
            MarketingLifecycleStepError::Store(source) => {
                Err(SyncMarketingLifecyclePropertiesError::Store(source))
            }
            MarketingLifecycleStepError::Provider(error) if error.concerns_one_contact() => {
                self.report.failed += 1;
                Ok(Some(error))
            }
            MarketingLifecycleStepError::Provider(error) => {
                self.report.stopped = Some(MarketingLifecycleSyncStop::Provider(error));
                Ok(None)
            }
        }
    }
}

fn log_contact_failure(error: MarketingLifecyclePropertyError) {
    warn!(
        error_category = error.diagnostic_category(),
        http_status = error.http_status(),
        "Lifecycle properties of a contact were not synchronized; retried after a delay"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{
        MarketingLifecycleContactWrite, MarketingLifecycleSnapshot, MarketingLifecycleWithdrawal,
    };
    use crate::use_cases::commands::marketing_lifecycle_push::test_support::*;
    use std::sync::Mutex;
    use user_core::{
        marketing_consent_sync_intent_id::MarketingConsentSyncIntentId, user_id::UserId,
    };

    #[derive(Default)]
    struct FakeReader {
        eligible: Vec<MarketingLifecycleSnapshot>,
        withdrawn: Vec<MarketingLifecycleWithdrawal>,
        pages: Mutex<Vec<(&'static str, Option<UserId>)>>,
    }

    impl FakeReader {
        fn page<T: Clone>(
            &self,
            kind: &'static str,
            items: &[T],
            id: impl Fn(&T) -> UserId,
            after: Option<UserId>,
            limit: NonZeroU16,
        ) -> Vec<T> {
            self.pages.lock().unwrap().push((kind, after));
            items
                .iter()
                .filter(|item| after.is_none_or(|after| id(item) > after))
                .take(usize::from(limit.get()))
                .cloned()
                .collect()
        }
    }

    #[async_trait::async_trait]
    impl MarketingLifecycleSnapshotReader for FakeReader {
        async fn eligible_after(
            &self,
            after: Option<UserId>,
            limit: NonZeroU16,
        ) -> Result<Vec<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
            Ok(self.page(
                "eligible",
                &self.eligible,
                |snapshot| snapshot.target.user_id,
                after,
                limit,
            ))
        }

        async fn eligible_by_grant(
            &self,
            _: MarketingConsentSyncIntentId,
        ) -> Result<Option<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
            unreachable!("the run reads batches")
        }

        async fn withdrawn_after(
            &self,
            after: Option<UserId>,
            limit: NonZeroU16,
        ) -> Result<Vec<MarketingLifecycleWithdrawal>, MarketingLifecycleStoreError> {
            Ok(self.page(
                "withdrawn",
                &self.withdrawn,
                |withdrawal| withdrawal.contact.user_id,
                after,
                limit,
            ))
        }
    }

    fn limits(batch_size: u16, max_provider_contacts: u32) -> MarketingLifecycleSyncLimits {
        MarketingLifecycleSyncLimits {
            batch_size: NonZeroU16::new(batch_size).unwrap(),
            max_provider_contacts,
        }
    }

    fn users(count: usize) -> Vec<UserId> {
        let mut users: Vec<_> = (0..count).map(|_| UserId::new()).collect();
        users.sort();
        users
    }

    type Handler = SyncMarketingLifecyclePropertiesHandler<FakeReader, FakeLedger, FakeWriter>;

    async fn run(
        reader: FakeReader,
        writer: FakeWriter,
        ledger: FakeLedger,
        limits: MarketingLifecycleSyncLimits,
    ) -> (
        Result<MarketingLifecycleSyncReport, SyncMarketingLifecyclePropertiesError>,
        Handler,
    ) {
        let handler = SyncMarketingLifecyclePropertiesHandler::new(reader, ledger, writer);
        (handler.execute(limits).await, handler)
    }

    #[tokio::test]
    async fn should_clear_withdrawals_before_pushing_changed_snapshots_across_batches() {
        let ids = users(4);
        let reader = FakeReader {
            withdrawn: vec![withdrawal(ids[0])],
            eligible: vec![snapshot(ids[1]), pushed(snapshot(ids[2])), snapshot(ids[3])],
            ..FakeReader::default()
        };
        let (report, handler) = run(
            reader,
            FakeWriter::default(),
            FakeLedger::default(),
            limits(2, 10),
        )
        .await;
        let report = report.unwrap();

        assert_eq!(
            MarketingLifecycleSyncReport {
                cleared: 1,
                pushed: 2,
                unchanged: 1,
                ..MarketingLifecycleSyncReport::default()
            },
            report
        );
        assert_eq!(
            vec![
                ProviderCall::Clear(ids[0]),
                ProviderCall::Write(ids[1], snapshot(ids[1]).properties()),
                ProviderCall::Write(ids[3], snapshot(ids[3]).properties()),
            ],
            handler.writer.calls()
        );
        assert!(report.is_success());
    }

    #[tokio::test]
    async fn should_page_after_the_last_user_of_a_full_batch() {
        let ids = users(3);
        let reader = FakeReader {
            eligible: ids.iter().map(|id| pushed(snapshot(*id))).collect(),
            ..FakeReader::default()
        };

        let (report, handler) = run(
            reader,
            FakeWriter::default(),
            FakeLedger::default(),
            limits(2, 10),
        )
        .await;
        report.unwrap();

        assert_eq!(
            vec![
                ("withdrawn", None),
                ("eligible", None),
                ("eligible", Some(ids[1])),
            ],
            *handler.reader.pages.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn should_stop_at_the_contact_limit_without_counting_unchanged_users() {
        let ids = users(3);
        let reader = FakeReader {
            eligible: vec![pushed(snapshot(ids[0])), snapshot(ids[1]), snapshot(ids[2])],
            ..FakeReader::default()
        };
        let (report, handler) = run(
            reader,
            FakeWriter::default(),
            FakeLedger::default(),
            limits(10, 1),
        )
        .await;
        let report = report.unwrap();

        assert_eq!(1, report.pushed);
        assert_eq!(1, report.unchanged);
        assert_eq!(
            Some(MarketingLifecycleSyncStop::ContactLimit),
            report.stopped
        );
        assert!(report.is_success());
        assert_eq!(1, handler.writer.calls().len());
    }

    #[tokio::test]
    async fn should_stop_without_deferring_on_a_failure_every_contact_would_share() {
        for error in [
            MarketingLifecyclePropertyError::Throttled { status: Some(429) },
            MarketingLifecyclePropertyError::Unavailable,
            MarketingLifecyclePropertyError::Protocol { status: Some(401) },
            MarketingLifecyclePropertyError::Rejected { status: Some(400) },
        ] {
            let ids = users(2);
            let reader = FakeReader {
                withdrawn: vec![withdrawal(ids[0])],
                eligible: vec![snapshot(ids[1])],
                ..FakeReader::default()
            };

            let (report, handler) = run(
                reader,
                FakeWriter::answering([Err(error)]),
                FakeLedger::default(),
                limits(10, 10),
            )
            .await;
            let report = report.unwrap();

            assert_eq!(
                Some(MarketingLifecycleSyncStop::Provider(error)),
                report.stopped
            );
            assert_eq!(1, handler.writer.calls().len(), "{error:?}");
            assert!(handler.ledger.calls().is_empty(), "{error:?}");
            assert!(!report.is_success());
        }
    }

    #[tokio::test]
    async fn should_defer_a_contact_with_an_unusable_answer_and_continue() {
        let ids = users(3);
        let reader = FakeReader {
            withdrawn: vec![withdrawal(ids[0])],
            eligible: vec![snapshot(ids[1]), snapshot(ids[2])],
            ..FakeReader::default()
        };
        let unusable = Err(MarketingLifecyclePropertyError::UnusableContact);

        let (report, handler) = run(
            reader,
            FakeWriter::answering([unusable.clone(), unusable]),
            FakeLedger::default(),
            limits(10, 10),
        )
        .await;
        let report = report.unwrap();

        assert_eq!(2, report.failed);
        assert_eq!(1, report.pushed);
        assert!(!report.is_success());
        assert_eq!(
            vec![
                LedgerCall::DeferClear(ids[0]),
                LedgerCall::Defer(ids[1]),
                LedgerCall::Record(contact(ids[2]), snapshot(ids[2]).properties()),
            ],
            handler.ledger.calls()
        );
    }

    #[tokio::test]
    async fn should_defer_a_skipped_contact_and_still_succeed() {
        let user = UserId::new();
        let reader = FakeReader {
            eligible: vec![snapshot(user)],
            ..FakeReader::default()
        };

        let (report, handler) = run(
            reader,
            FakeWriter::answering([Ok(MarketingLifecycleContactWrite::ContactMissing)]),
            FakeLedger::default(),
            limits(10, 10),
        )
        .await;
        let report = report.unwrap();

        assert_eq!(1, report.skipped_missing_contact);
        assert!(report.is_success());
        assert_eq!(vec![LedgerCall::Defer(user)], handler.ledger.calls());
    }

    #[tokio::test]
    async fn should_end_the_run_when_the_ledger_fails() {
        let reader = FakeReader {
            eligible: vec![snapshot(UserId::new())],
            ..FakeReader::default()
        };
        let ledger = FakeLedger {
            fail: true,
            ..FakeLedger::default()
        };

        let (result, _) = run(reader, FakeWriter::default(), ledger, limits(10, 10)).await;
        let error = result.unwrap_err();

        assert!(matches!(
            error,
            SyncMarketingLifecyclePropertiesError::Store(_)
        ));
    }
}
