use crate::ports::{
    NewsletterConfirmationChallengeError, NewsletterConfirmationChallenges,
    NewsletterConfirmationChallengesFactory, NewsletterConfirmationClock,
    NewsletterConfirmationRetention,
    consent_workflow_cleanup::{
        ConsentWorkflowCleanup, ConsentWorkflowCleanupError, ConsentWorkflowCleanupFactory,
    },
};
use application::error::{BoxError, box_error};
use application::transaction::{Transaction, TransactionError, UnitOfWork};
use notification_core::external_email::ExternalEmailOrigin;
use notification_service::ports::external_email_outbox::{
    ExternalEmailOutbox, ExternalEmailOutboxError, ExternalEmailOutboxFactory,
};
use std::fmt;
use time::{Duration, OffsetDateTime};
use user_core::newsletter_confirmation_id::NewsletterConfirmationId;

/// How long cleanup skips a challenge whose confirmation email was still being delivered. An
/// email still in flight when its challenge expires has waited a day already, so its delivery
/// is most likely in custody, waiting for an operator.
const IN_FLIGHT_EMAIL_CLEANUP_DEFERRAL: Duration = Duration::days(1);

#[derive(Debug, thiserror::Error)]
pub enum CleanupConsentWorkflowError {
    #[error("consent workflow cleanup transaction for {target} failed")]
    TransactionFailed {
        target: ConsentWorkflowCleanupTarget,
        #[source]
        source: BoxError,
    },
    #[error("cleanup batch size must be between 1 and 1000")]
    InvalidBatchSize,
    #[error("consent workflow cleanup of {target} unavailable")]
    TemporarilyUnavailable {
        target: ConsentWorkflowCleanupTarget,
        #[source]
        source: BoxError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsentWorkflowCleanupCounts {
    pub unconfirmed_challenges_deleted: u64,
    pub confirmed_challenges_deleted: u64,
    pub completed_intents_deleted: u64,
    pub webhook_receipts_deleted: u64,
}

#[async_trait::async_trait]
pub trait CleanupConsentWorkflowUseCase: Send + Sync {
    async fn execute(
        &self,
        batch_size: u16,
    ) -> Result<ConsentWorkflowCleanupCounts, CleanupConsentWorkflowError>;
}

pub struct CleanupConsentWorkflowHandler<U, C, O, M, K> {
    unit_of_work: U,
    challenges: C,
    outbox: O,
    maintenance: M,
    clock: K,
}

/// The record set one bounded cleanup batch deletes from, each in its own transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentWorkflowCleanupTarget {
    UnconfirmedChallenges,
    ConfirmedChallenges,
    CompletedIntents,
    WebhookReceipts,
}

impl ConsentWorkflowCleanupTarget {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::UnconfirmedChallenges => "unconfirmed_challenges",
            Self::ConfirmedChallenges => "confirmed_challenges",
            Self::CompletedIntents => "completed_intents",
            Self::WebhookReceipts => "webhook_receipts",
        }
    }
}

impl fmt::Display for ConsentWorkflowCleanupTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

impl<U, C, O, M, K> CleanupConsentWorkflowHandler<U, C, O, M, K> {
    pub fn new(unit_of_work: U, challenges: C, outbox: O, maintenance: M, clock: K) -> Self {
        Self {
            unit_of_work,
            challenges,
            outbox,
            maintenance,
            clock,
        }
    }
}

#[async_trait::async_trait]
impl<U, C, O, M, K> CleanupConsentWorkflowUseCase for CleanupConsentWorkflowHandler<U, C, O, M, K>
where
    U: UnitOfWork,
    C: NewsletterConfirmationChallengesFactory<U::Tx>,
    O: ExternalEmailOutboxFactory<U::Tx>,
    M: ConsentWorkflowCleanupFactory<U::Tx>,
    K: NewsletterConfirmationClock,
{
    async fn execute(
        &self,
        batch_size: u16,
    ) -> Result<ConsentWorkflowCleanupCounts, CleanupConsentWorkflowError> {
        use ConsentWorkflowCleanupTarget as Target;

        if !(1..=1_000).contains(&batch_size) {
            return Err(CleanupConsentWorkflowError::InvalidBatchSize);
        }
        let now = self.clock.now_utc();
        let unconfirmed_challenges_deleted = self
            .cleanup_target(now, batch_size, Target::UnconfirmedChallenges)
            .await?;
        let confirmed_challenges_deleted = self
            .cleanup_target(now, batch_size, Target::ConfirmedChallenges)
            .await?;
        let completed_intents_deleted = self
            .cleanup_target(now, batch_size, Target::CompletedIntents)
            .await?;
        let webhook_receipts_deleted = self
            .cleanup_target(now, batch_size, Target::WebhookReceipts)
            .await?;
        Ok(ConsentWorkflowCleanupCounts {
            unconfirmed_challenges_deleted,
            confirmed_challenges_deleted,
            completed_intents_deleted,
            webhook_receipts_deleted,
        })
    }
}

impl<U, C, O, M, K> CleanupConsentWorkflowHandler<U, C, O, M, K>
where
    U: UnitOfWork,
    C: NewsletterConfirmationChallengesFactory<U::Tx>,
    O: ExternalEmailOutboxFactory<U::Tx>,
    M: ConsentWorkflowCleanupFactory<U::Tx>,
{
    /// Deletes one bounded batch of `target` in its own transaction, so a later target's
    /// failure never rolls back batches that already committed.
    async fn cleanup_target(
        &self,
        now: OffsetDateTime,
        batch_size: u16,
        target: ConsentWorkflowCleanupTarget,
    ) -> Result<u64, CleanupConsentWorkflowError> {
        let transaction_failed =
            |source: TransactionError| CleanupConsentWorkflowError::TransactionFailed {
                target,
                source: box_error(source),
            };
        let mut tx = self
            .unit_of_work
            .begin()
            .await
            .map_err(transaction_failed)?;
        let deleted = self.delete_batch(&mut tx, now, batch_size, target).await?;
        tx.commit().await.map_err(transaction_failed)?;
        tracing::info!(
            event = "consent_workflow.cleanup_target",
            target = target.label(),
            outcome = "success",
            deleted,
        );
        Ok(deleted)
    }

    async fn delete_batch(
        &self,
        tx: &mut U::Tx,
        now: OffsetDateTime,
        batch_size: u16,
        target: ConsentWorkflowCleanupTarget,
    ) -> Result<u64, CleanupConsentWorkflowError> {
        let maintenance_failed =
            |error: ConsentWorkflowCleanupError| maintenance_cleanup_error(target, error);
        match target {
            ConsentWorkflowCleanupTarget::UnconfirmedChallenges => {
                self.delete_challenges(
                    tx,
                    NewsletterConfirmationRetention::ExpiredUnconfirmed,
                    now,
                    batch_size,
                    target,
                )
                .await
            }
            ConsentWorkflowCleanupTarget::ConfirmedChallenges => {
                self.delete_challenges(
                    tx,
                    NewsletterConfirmationRetention::ConfirmedPastReplayWindow,
                    now,
                    batch_size,
                    target,
                )
                .await
            }
            ConsentWorkflowCleanupTarget::CompletedIntents => self
                .maintenance
                .in_transaction(tx)
                .cleanup_completed_intents(now, batch_size)
                .await
                .map_err(maintenance_failed),
            ConsentWorkflowCleanupTarget::WebhookReceipts => self
                .maintenance
                .in_transaction(tx)
                .cleanup_webhook_receipts(now, batch_size)
                .await
                .map_err(maintenance_failed),
        }
    }

    /// Deletes one batch of challenges past `retention`, each after erasing its confirmation
    /// email by origin, so the email's personal data never outlives the challenge. A challenge
    /// whose email is still being delivered stays, with its email, and is deferred by
    /// [`IN_FLIGHT_EMAIL_CLEANUP_DEFERRAL`] so it does not take a place in every later batch.
    async fn delete_challenges(
        &self,
        tx: &mut U::Tx,
        retention: NewsletterConfirmationRetention,
        now: OffsetDateTime,
        batch_size: u16,
        target: ConsentWorkflowCleanupTarget,
    ) -> Result<u64, CleanupConsentWorkflowError> {
        let challenge_failed =
            |error: NewsletterConfirmationChallengeError| challenge_cleanup_error(target, error);
        let locked = self
            .challenges
            .in_transaction(tx)
            .lock_past_retention(retention, now, batch_size)
            .await
            .map_err(challenge_failed)?;
        let erased = self.erase_confirmation_emails(tx, &locked, target).await?;
        let retained = locked
            .iter()
            .filter(|id| !erased.contains(id))
            .copied()
            .collect::<Vec<_>>();
        if !retained.is_empty() {
            tracing::info!(
                event = "consent_workflow.cleanup_retained",
                target = target.label(),
                reason = "confirmation_email_in_flight",
                retained = retained.len(),
            );
            self.challenges
                .in_transaction(tx)
                .defer_cleanup(&retained, now + IN_FLIGHT_EMAIL_CLEANUP_DEFERRAL)
                .await
                .map_err(challenge_failed)?;
        }
        self.challenges
            .in_transaction(tx)
            .delete(&erased)
            .await
            .map_err(challenge_failed)
    }

    /// Erases the confirmation emails of `challenges` and returns the challenges with no email
    /// left. One query per challenge, bounded by the cleanup batch size.
    async fn erase_confirmation_emails(
        &self,
        tx: &mut U::Tx,
        challenges: &[NewsletterConfirmationId],
        target: ConsentWorkflowCleanupTarget,
    ) -> Result<Vec<NewsletterConfirmationId>, CleanupConsentWorkflowError> {
        let mut outbox = self.outbox.in_transaction(tx);
        let mut erased = Vec::with_capacity(challenges.len());
        for &id in challenges {
            let erasure = outbox
                .erase_origin(ExternalEmailOrigin::NewsletterConfirmation(id))
                .await
                .map_err(|error| outbox_cleanup_error(target, error))?;
            if erasure.in_flight == 0 {
                erased.push(id);
            }
        }
        Ok(erased)
    }
}

fn challenge_cleanup_error(
    target: ConsentWorkflowCleanupTarget,
    error: NewsletterConfirmationChallengeError,
) -> CleanupConsentWorkflowError {
    match error {
        NewsletterConfirmationChallengeError::InvalidInput => {
            CleanupConsentWorkflowError::InvalidBatchSize
        }
        NewsletterConfirmationChallengeError::TemporarilyUnavailable { source } => {
            CleanupConsentWorkflowError::TemporarilyUnavailable { target, source }
        }
        // Retention cleanup reads no persisted state; should the adapter ever report it, keep
        // that report as the cause instead of inventing a narrower outcome.
        error @ NewsletterConfirmationChallengeError::InvalidPersistedState => {
            CleanupConsentWorkflowError::TemporarilyUnavailable {
                target,
                source: box_error(error),
            }
        }
    }
}

/// Both outbox failures keep the challenge and its email for a later run.
fn outbox_cleanup_error(
    target: ConsentWorkflowCleanupTarget,
    error: ExternalEmailOutboxError,
) -> CleanupConsentWorkflowError {
    CleanupConsentWorkflowError::TemporarilyUnavailable {
        target,
        source: box_error(error),
    }
}

fn maintenance_cleanup_error(
    target: ConsentWorkflowCleanupTarget,
    error: ConsentWorkflowCleanupError,
) -> CleanupConsentWorkflowError {
    match error {
        ConsentWorkflowCleanupError::InvalidBatchSize => {
            CleanupConsentWorkflowError::InvalidBatchSize
        }
        ConsentWorkflowCleanupError::TemporarilyUnavailable { source } => {
            CleanupConsentWorkflowError::TemporarilyUnavailable { target, source }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{
        NewNewsletterConfirmationChallenge, NewsletterConfirmationChallenge,
        NewsletterConfirmationIssueOutcome,
    };
    use application::error::static_error;
    use notification_service::ports::external_email_outbox::{
        ExternalEmailEnqueueOutcome, ExternalEmailErasure, ExternalEmailRequest,
    };
    use serde_email::Email;
    use std::sync::{Arc, Mutex};
    use user_core::marketing_consent_sync_intent_id::MarketingConsentSyncIntentId;
    use user_core::newsletter_confirmation::NewsletterConfirmationTokenDigest;
    use user_core::user_id::UserId;

    /// In execution order: the index of a target equals the commits made before it runs.
    const TARGETS: [ConsentWorkflowCleanupTarget; 4] = [
        ConsentWorkflowCleanupTarget::UnconfirmedChallenges,
        ConsentWorkflowCleanupTarget::ConfirmedChallenges,
        ConsentWorkflowCleanupTarget::CompletedIntents,
        ConsentWorkflowCleanupTarget::WebhookReceipts,
    ];

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Failure {
        Unavailable,
        BatchRejected,
        CommitRejected,
        EraseRejected,
    }

    #[derive(Default)]
    struct State {
        failing: Option<(ConsentWorkflowCleanupTarget, Failure)>,
        commits: usize,
        /// The challenges each retention locks.
        locked: Vec<NewsletterConfirmationId>,
        /// The challenges whose confirmation email is still being delivered.
        in_flight: Vec<NewsletterConfirmationId>,
        /// The outbox and challenge calls in order.
        calls: Vec<String>,
    }

    #[derive(Clone)]
    struct Fake(Arc<Mutex<State>>);
    struct FakeTx(Arc<Mutex<State>>);
    struct FakeMaintenance(Arc<Mutex<State>>);

    impl Fake {
        fn new(state: State) -> Self {
            Self(Arc::new(Mutex::new(state)))
        }

        fn failing(failing: ConsentWorkflowCleanupTarget, failure: Failure) -> Self {
            Self::new(State {
                failing: Some((failing, failure)),
                locked: vec![NewsletterConfirmationId::new()],
                ..State::default()
            })
        }

        fn commits(&self) -> usize {
            self.0.lock().unwrap().commits
        }

        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().calls.clone()
        }
    }

    fn handler(fake: &Fake) -> CleanupConsentWorkflowHandler<Fake, Fake, Fake, Fake, Fake> {
        CleanupConsentWorkflowHandler::new(
            fake.clone(),
            fake.clone(),
            fake.clone(),
            fake.clone(),
            fake.clone(),
        )
    }

    /// Returns `Some(failure)` when `target` is the configured failing target.
    fn failure_for(
        state: &Arc<Mutex<State>>,
        target: ConsentWorkflowCleanupTarget,
    ) -> Option<Failure> {
        let state = state.lock().unwrap();
        state
            .failing
            .and_then(|(failing, failure)| (failing == target).then_some(failure))
    }

    fn retention_target(
        retention: NewsletterConfirmationRetention,
    ) -> ConsentWorkflowCleanupTarget {
        match retention {
            NewsletterConfirmationRetention::ExpiredUnconfirmed => {
                ConsentWorkflowCleanupTarget::UnconfirmedChallenges
            }
            NewsletterConfirmationRetention::ConfirmedPastReplayWindow => {
                ConsentWorkflowCleanupTarget::ConfirmedChallenges
            }
        }
    }

    fn maintenance_result(
        state: &Arc<Mutex<State>>,
        target: ConsentWorkflowCleanupTarget,
    ) -> Result<u64, ConsentWorkflowCleanupError> {
        match failure_for(state, target) {
            None | Some(Failure::CommitRejected | Failure::EraseRejected) => Ok(1),
            Some(Failure::BatchRejected) => Err(ConsentWorkflowCleanupError::InvalidBatchSize),
            Some(Failure::Unavailable) => {
                Err(ConsentWorkflowCleanupError::TemporarilyUnavailable {
                    source: static_error("fixture delete rejected"),
                })
            }
        }
    }

    #[async_trait::async_trait]
    impl Transaction for FakeTx {
        async fn commit(self) -> Result<(), TransactionError> {
            let mut state = self.0.lock().unwrap();
            if state.failing == Some((TARGETS[state.commits], Failure::CommitRejected)) {
                return Err(TransactionError::CommitFailed(static_error(
                    "fixture commit rejected",
                )));
            }
            state.commits += 1;
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl UnitOfWork for Fake {
        type Tx = FakeTx;

        async fn begin(&self) -> Result<FakeTx, TransactionError> {
            Ok(FakeTx(self.0.clone()))
        }
    }

    impl NewsletterConfirmationClock for Fake {
        fn now_utc(&self) -> OffsetDateTime {
            OffsetDateTime::UNIX_EPOCH
        }
    }

    impl NewsletterConfirmationChallengesFactory<FakeTx> for Fake {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTx,
        ) -> impl NewsletterConfirmationChallenges + 'tx {
            self.clone()
        }
    }

    impl ExternalEmailOutboxFactory<FakeTx> for Fake {
        fn in_transaction<'tx>(&'tx self, _tx: &'tx mut FakeTx) -> impl ExternalEmailOutbox + 'tx {
            self.clone()
        }
    }

    impl ConsentWorkflowCleanupFactory<FakeTx> for Fake {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTx,
        ) -> impl ConsentWorkflowCleanup + 'tx {
            FakeMaintenance(self.0.clone())
        }
    }

    #[async_trait::async_trait]
    impl ConsentWorkflowCleanup for FakeMaintenance {
        async fn cleanup_completed_intents(
            &mut self,
            _now: OffsetDateTime,
            _batch_size: u16,
        ) -> Result<u64, ConsentWorkflowCleanupError> {
            maintenance_result(&self.0, ConsentWorkflowCleanupTarget::CompletedIntents)
        }

        async fn cleanup_webhook_receipts(
            &mut self,
            _now: OffsetDateTime,
            _batch_size: u16,
        ) -> Result<u64, ConsentWorkflowCleanupError> {
            maintenance_result(&self.0, ConsentWorkflowCleanupTarget::WebhookReceipts)
        }
    }

    #[async_trait::async_trait]
    impl ExternalEmailOutbox for Fake {
        async fn enqueue(
            &mut self,
            _: ExternalEmailRequest,
        ) -> Result<ExternalEmailEnqueueOutcome, ExternalEmailOutboxError> {
            unreachable!()
        }

        async fn erase_origin(
            &mut self,
            origin: ExternalEmailOrigin,
        ) -> Result<ExternalEmailErasure, ExternalEmailOutboxError> {
            let ExternalEmailOrigin::NewsletterConfirmation(id) = origin else {
                panic!("the cleanup erases only newsletter confirmation emails");
            };
            let mut state = self.0.lock().unwrap();
            state.calls.push(format!("erase {id}"));
            if state
                .failing
                .is_some_and(|(_, failure)| failure == Failure::EraseRejected)
            {
                return Err(ExternalEmailOutboxError::OperationFailed {
                    source: static_error("fixture erase rejected"),
                });
            }
            Ok(if state.in_flight.contains(&id) {
                ExternalEmailErasure {
                    erased: 0,
                    in_flight: 1,
                }
            } else {
                ExternalEmailErasure {
                    erased: 1,
                    in_flight: 0,
                }
            })
        }
    }

    #[async_trait::async_trait]
    impl NewsletterConfirmationChallenges for Fake {
        async fn create_if_allowed(
            &mut self,
            _: NewNewsletterConfirmationChallenge,
        ) -> Result<NewsletterConfirmationIssueOutcome, NewsletterConfirmationChallengeError>
        {
            unreachable!()
        }

        async fn find_by_token_digest(
            &mut self,
            _: NewsletterConfirmationTokenDigest,
        ) -> Result<Option<NewsletterConfirmationChallenge>, NewsletterConfirmationChallengeError>
        {
            unreachable!()
        }

        async fn lock_for_confirmation(
            &mut self,
            _: NewsletterConfirmationId,
            _: NewsletterConfirmationTokenDigest,
        ) -> Result<Option<NewsletterConfirmationChallenge>, NewsletterConfirmationChallengeError>
        {
            unreachable!()
        }

        async fn invalidate(
            &mut self,
            _: NewsletterConfirmationId,
            _: OffsetDateTime,
        ) -> Result<(), NewsletterConfirmationChallengeError> {
            unreachable!()
        }

        async fn complete_confirmation(
            &mut self,
            _: NewsletterConfirmationId,
            _: Option<UserId>,
            _: MarketingConsentSyncIntentId,
            _: OffsetDateTime,
        ) -> Result<(), NewsletterConfirmationChallengeError> {
            unreachable!()
        }

        async fn invalidate_pending_for_email(
            &mut self,
            _: &Email,
            _: OffsetDateTime,
        ) -> Result<(), NewsletterConfirmationChallengeError> {
            unreachable!()
        }

        async fn lock_past_retention(
            &mut self,
            retention: NewsletterConfirmationRetention,
            _now: OffsetDateTime,
            _batch_size: u16,
        ) -> Result<Vec<NewsletterConfirmationId>, NewsletterConfirmationChallengeError> {
            match failure_for(&self.0, retention_target(retention)) {
                Some(Failure::BatchRejected) => {
                    Err(NewsletterConfirmationChallengeError::InvalidInput)
                }
                Some(Failure::Unavailable) => Err(
                    NewsletterConfirmationChallengeError::TemporarilyUnavailable {
                        source: static_error("fixture delete rejected"),
                    },
                ),
                None | Some(Failure::CommitRejected | Failure::EraseRejected) => {
                    let mut state = self.0.lock().unwrap();
                    state.calls.push(format!("lock {retention:?}"));
                    Ok(state.locked.clone())
                }
            }
        }

        async fn delete(
            &mut self,
            ids: &[NewsletterConfirmationId],
        ) -> Result<u64, NewsletterConfirmationChallengeError> {
            let mut state = self.0.lock().unwrap();
            let ids = ids.iter().map(ToString::to_string).collect::<Vec<_>>();
            state.calls.push(format!("delete [{}]", ids.join(", ")));
            Ok(ids.len() as u64)
        }

        async fn defer_cleanup(
            &mut self,
            ids: &[NewsletterConfirmationId],
            until: OffsetDateTime,
        ) -> Result<u64, NewsletterConfirmationChallengeError> {
            let mut state = self.0.lock().unwrap();
            let ids = ids.iter().map(ToString::to_string).collect::<Vec<_>>();
            state
                .calls
                .push(format!("defer [{}] until {until}", ids.join(", ")));
            Ok(ids.len() as u64)
        }
    }

    fn root_cause(error: &CleanupConsentWorkflowError) -> String {
        let mut cause: &dyn std::error::Error = error;
        while let Some(source) = cause.source() {
            cause = source;
        }
        cause.to_string()
    }

    #[tokio::test]
    async fn should_erase_each_confirmation_email_before_deleting_its_challenge()
    -> Result<(), CleanupConsentWorkflowError> {
        let (first, second) = (
            NewsletterConfirmationId::new(),
            NewsletterConfirmationId::new(),
        );
        let fake = Fake::new(State {
            locked: vec![first, second],
            ..State::default()
        });

        let counts = handler(&fake).execute(10).await?;

        assert_eq!(2, counts.unconfirmed_challenges_deleted);
        assert_eq!(2, counts.confirmed_challenges_deleted);
        let per_retention = |retention: &str| {
            vec![
                format!("lock {retention}"),
                format!("erase {first}"),
                format!("erase {second}"),
                format!("delete [{first}, {second}]"),
            ]
        };
        assert_eq!(
            [
                per_retention("ExpiredUnconfirmed"),
                per_retention("ConfirmedPastReplayWindow"),
            ]
            .concat(),
            fake.calls()
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_keep_and_defer_a_challenge_whose_confirmation_email_is_in_flight()
    -> Result<(), CleanupConsentWorkflowError> {
        let (sent, sending) = (
            NewsletterConfirmationId::new(),
            NewsletterConfirmationId::new(),
        );
        let fake = Fake::new(State {
            locked: vec![sent, sending],
            in_flight: vec![sending],
            ..State::default()
        });

        let counts = handler(&fake).execute(10).await?;

        assert_eq!(1, counts.unconfirmed_challenges_deleted);
        assert_eq!(1, counts.confirmed_challenges_deleted);
        assert!(fake.calls().contains(&format!("delete [{sent}]")));
        assert!(fake.calls().contains(&format!(
            "defer [{sending}] until {}",
            OffsetDateTime::UNIX_EPOCH + Duration::days(1)
        )));
        Ok(())
    }

    #[tokio::test]
    async fn should_keep_challenges_and_cause_when_erasing_their_emails_fails() {
        let fake = Fake::failing(
            ConsentWorkflowCleanupTarget::UnconfirmedChallenges,
            Failure::EraseRejected,
        );

        let Err(error) = handler(&fake).execute(10).await else {
            panic!("a failed erasure must fail the cleanup");
        };

        assert!(matches!(
            error,
            CleanupConsentWorkflowError::TemporarilyUnavailable {
                target: ConsentWorkflowCleanupTarget::UnconfirmedChallenges,
                ..
            }
        ));
        assert_eq!("fixture erase rejected", root_cause(&error));
        assert_eq!(0, fake.commits());
        assert!(!fake.calls().iter().any(|call| call.starts_with("delete")));
    }

    #[tokio::test]
    async fn should_keep_cause_and_target_and_skip_commit_when_a_cleanup_batch_fails() {
        for (committed_before_failure, target) in TARGETS.into_iter().enumerate() {
            let fake = Fake::failing(target, Failure::Unavailable);

            let Err(error) = handler(&fake).execute(10).await else {
                panic!("a failed {target} batch must fail the cleanup");
            };

            assert!(matches!(
                error,
                CleanupConsentWorkflowError::TemporarilyUnavailable { target: failed, .. }
                    if failed == target
            ));
            assert_eq!("fixture delete rejected", root_cause(&error));
            assert_eq!(committed_before_failure, fake.commits());
        }
    }

    #[tokio::test]
    async fn should_keep_cause_and_target_when_a_cleanup_commit_fails() {
        for (committed_before_failure, target) in TARGETS.into_iter().enumerate() {
            let fake = Fake::failing(target, Failure::CommitRejected);

            let Err(error) = handler(&fake).execute(10).await else {
                panic!("a failed {target} commit must fail the cleanup");
            };

            assert!(matches!(
                error,
                CleanupConsentWorkflowError::TransactionFailed { target: failed, .. }
                    if failed == target
            ));
            assert_eq!("fixture commit rejected", root_cause(&error));
            assert_eq!(committed_before_failure, fake.commits());
        }
    }

    #[tokio::test]
    async fn should_report_adapter_batch_rejection_as_invalid_batch_size() {
        for target in TARGETS {
            let fake = Fake::failing(target, Failure::BatchRejected);

            let result = handler(&fake).execute(10).await;

            assert!(matches!(
                result,
                Err(CleanupConsentWorkflowError::InvalidBatchSize)
            ));
        }
    }
}
