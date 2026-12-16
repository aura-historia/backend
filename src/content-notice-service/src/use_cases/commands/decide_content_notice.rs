use crate::{
    admin_authorization::{AdminAuthorizationError, authorize_admin},
    ports::{
        ContentNoticeClock, ContentNoticeRemoval, ContentNoticeRepository,
        ContentNoticeRepositoryError, ContentNoticeRepositoryFactory, ContentNoticeStorageVersion,
        ContentNoticeTargetRemoval, ContentNoticeTargetRemovalError,
        ContentNoticeTargetRemovalFactory,
    },
};
use application::{
    error::{BoxError, box_error, static_error},
    operation_context::{CredentialCapability, OperationContext, Principal},
    transaction::{Transaction, UnitOfWork},
};
use content_notice_core::{
    content_notice::ContentNotice,
    content_notice_decision::{ContentNoticeDecision, ContentNoticeDecisionOutcome},
    content_notice_id::ContentNoticeId,
    content_notice_state::ContentNoticeState,
    rejection_reason::RejectionReason,
};
use notification_core::external_email::{
    ExternalEmailContent, ExternalEmailOrigin, ExternalEmailRecipient,
};
use notification_service::ports::external_email_outbox::{
    ExternalEmailOutbox, ExternalEmailOutboxError, ExternalEmailOutboxFactory, ExternalEmailRequest,
};
use time::OffsetDateTime;
use user_core::user_id::UserId;
use user_service::ports::UserAdminReaderFactory;

/// What the deciding administrator chose. Only a rejection carries a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentNoticeVerdict {
    Approve,
    Reject { reason: RejectionReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideContentNoticeCommand {
    pub content_notice_id: ContentNoticeId,
    pub expected_version: ContentNoticeStorageVersion,
    pub verdict: ContentNoticeVerdict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideContentNoticeResult {
    pub content_notice_id: ContentNoticeId,
    pub state: ContentNoticeState,
    pub version: ContentNoticeStorageVersion,
    pub decision: ContentNoticeDecision,
}

#[derive(Debug, thiserror::Error)]
pub enum DecideContentNoticeError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("content notice not found")]
    NotFound,
    /// A decision is final.
    #[error("content notice is already decided")]
    AlreadyDecided,
    /// The notice changed since the caller read the version it sent.
    #[error("content notice version is stale")]
    ConcurrencyConflict,
    /// The target the approval removes changed while the decision ran; deciding again may
    /// succeed.
    #[error("content notice target changed concurrently")]
    TargetChanged,
    #[error("temporary content notice failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted content notice state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal content notice failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin decide content notice transaction")]
    BeginTransactionFailed(#[source] BoxError),
    #[error("failed to commit decide content notice transaction")]
    CommitTransactionFailed(#[source] BoxError),
}

/// Records an administrator's final decision on a submitted notice. An approval removes the
/// target, and every decision tells a notifier who gave an email address, all in one transaction
/// (`docs/content-notices.md`, States).
#[async_trait::async_trait]
pub trait DecideContentNoticeUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: DecideContentNoticeCommand,
    ) -> Result<DecideContentNoticeResult, DecideContentNoticeError>;
}

pub struct DecideContentNoticeHandler<U, R, A, T, O, C> {
    unit_of_work: U,
    notices: R,
    admins: A,
    removals: T,
    emails: O,
    clock: C,
}

impl<U, R, A, T, O, C> DecideContentNoticeHandler<U, R, A, T, O, C> {
    pub fn new(unit_of_work: U, notices: R, admins: A, removals: T, emails: O, clock: C) -> Self {
        Self {
            unit_of_work,
            notices,
            admins,
            removals,
            emails,
            clock,
        }
    }
}

#[async_trait::async_trait]
impl<U, R, A, T, O, C> DecideContentNoticeUseCase for DecideContentNoticeHandler<U, R, A, T, O, C>
where
    U: UnitOfWork,
    R: ContentNoticeRepositoryFactory<U::Tx>,
    A: UserAdminReaderFactory<U::Tx>,
    T: ContentNoticeTargetRemovalFactory<U::Tx>,
    O: ExternalEmailOutboxFactory<U::Tx>,
    C: ContentNoticeClock,
{
    // The rejection reason is never in the span or the log: it can quote personal data.
    #[tracing::instrument(
        name = "decide_content_notice",
        skip_all,
        fields(
            content_notice_id = %command.content_notice_id,
            principal_type = context.principal.kind(),
            actor_id = tracing::field::Empty,
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        command: DecideContentNoticeCommand,
    ) -> Result<DecideContentNoticeResult, DecideContentNoticeError> {
        context
            .principal
            .require_credential_capability(CredentialCapability::ContentNoticesWrite)
            .map_err(|_| DecideContentNoticeError::Forbidden)?;
        let decided_by = deciding_admin(&context.principal)?;
        tracing::Span::current().record("actor_id", tracing::field::display(decided_by));

        let mut tx =
            self.unit_of_work.begin().await.map_err(|source| {
                DecideContentNoticeError::BeginTransactionFailed(Box::new(source))
            })?;
        authorize_admin(context, &mut tx, &self.admins).await?;
        let stored = self
            .notices
            .in_transaction(&mut tx)
            .find_by_id_for_update(command.content_notice_id)
            .await?
            .ok_or(DecideContentNoticeError::NotFound)?;
        let mut notice = stored.value;
        // A decided notice stays decided whichever version the caller saw.
        if notice.decision().is_some() {
            return Err(DecideContentNoticeError::AlreadyDecided);
        }
        if stored.version != command.expected_version {
            return Err(DecideContentNoticeError::ConcurrencyConflict);
        }
        let decided_at = self.clock.now_utc();
        let outcome = self
            .outcome(&mut tx, &notice, command.verdict, decided_at, decided_by)
            .await?;
        notice
            .decide(ContentNoticeDecision {
                outcome,
                decided_at,
                decided_by,
            })
            .map_err(|_| DecideContentNoticeError::AlreadyDecided)?;
        // The stored notice carries the decision time at storage precision, so the email and the
        // answer show what a later read shows.
        let recorded = self
            .notices
            .in_transaction(&mut tx)
            .record_decision(&notice, stored.version)
            .await?;
        self.enqueue_decision_email(&mut tx, &recorded.value)
            .await?;
        tx.commit().await.map_err(|source| {
            DecideContentNoticeError::CommitTransactionFailed(Box::new(source))
        })?;

        let result = decided(&recorded.value, recorded.version)?;
        log_decided(context, &recorded.value, &result);
        Ok(result)
    }
}

impl<U, R, A, T, O, C> DecideContentNoticeHandler<U, R, A, T, O, C>
where
    U: UnitOfWork,
    T: ContentNoticeTargetRemovalFactory<U::Tx>,
    O: ExternalEmailOutboxFactory<U::Tx>,
{
    /// The decision's outcome. An approval removes the target first, so the outcome records what
    /// the removal found.
    async fn outcome(
        &self,
        tx: &mut U::Tx,
        notice: &ContentNotice,
        verdict: ContentNoticeVerdict,
        decided_at: OffsetDateTime,
        decided_by: UserId,
    ) -> Result<ContentNoticeDecisionOutcome, DecideContentNoticeError> {
        Ok(match verdict {
            ContentNoticeVerdict::Approve => ContentNoticeDecisionOutcome::Approved {
                effect: self
                    .removals
                    .in_transaction(tx)
                    .remove(ContentNoticeRemoval {
                        content_notice_id: notice.id(),
                        target: notice.target(),
                        decided_at,
                        decided_by,
                    })
                    .await?,
            },
            ContentNoticeVerdict::Reject { reason } => {
                ContentNoticeDecisionOutcome::Rejected { reason }
            }
        })
    }

    /// Enqueues the decision email to the address the notifier gave, in the language they chose
    /// (`docs/content-notices.md`, Decision email). Without an address there is no one to tell.
    async fn enqueue_decision_email(
        &self,
        tx: &mut U::Tx,
        notice: &ContentNotice,
    ) -> Result<(), DecideContentNoticeError> {
        let Some(email) = &notice.submitter().email else {
            return Ok(());
        };
        let recipient = ExternalEmailRecipient::try_from(email.as_str()).map_err(|source| {
            DecideContentNoticeError::Internal {
                source: box_error(source),
            }
        })?;
        let content = ExternalEmailContent::content_notice_decision(notice).ok_or_else(|| {
            DecideContentNoticeError::Internal {
                source: static_error("decided content notice has no decision"),
            }
        })?;
        self.emails
            .in_transaction(tx)
            .enqueue(ExternalEmailRequest {
                recipient,
                language: notice.submitter().language,
                content,
                origin: ExternalEmailOrigin::ContentNotice(notice.id()),
            })
            .await?;
        Ok(())
    }
}

/// A person decides every notice, recorded with their identity; internal principals have none.
fn deciding_admin(principal: &Principal) -> Result<UserId, DecideContentNoticeError> {
    match principal {
        Principal::User(user_id) | Principal::DelegatedUser { user_id, .. } => Ok(*user_id),
        Principal::Service(_) | Principal::System => Err(DecideContentNoticeError::Forbidden),
        Principal::Anonymous => Err(DecideContentNoticeError::AuthenticatedActorRequired),
    }
}

fn decided(
    notice: &ContentNotice,
    version: ContentNoticeStorageVersion,
) -> Result<DecideContentNoticeResult, DecideContentNoticeError> {
    let decision =
        notice
            .decision()
            .cloned()
            .ok_or_else(|| DecideContentNoticeError::Internal {
                source: static_error("decided content notice has no decision"),
            })?;
    Ok(DecideContentNoticeResult {
        content_notice_id: notice.id(),
        state: notice.state(),
        version,
        decision,
    })
}

/// Logs a committed decision without the reason or any personal data.
fn log_decided(
    context: &OperationContext,
    notice: &ContentNotice,
    result: &DecideContentNoticeResult,
) {
    let target = notice.target();
    tracing::info!(
        event = "content_notice.decided",
        content_notice_id = %result.content_notice_id,
        state = result.state.as_str(),
        removal_effect = match &result.decision.outcome {
            ContentNoticeDecisionOutcome::Approved { effect } => Some(effect.as_str()),
            ContentNoticeDecisionOutcome::Rejected { .. } => None,
        },
        target_type = target.type_code(),
        listing_source_id = %target.listing_source_id(),
        product_listing_id = target.product_listing_id().map(tracing::field::display),
        result_version = %result.version,
        decision_email = notice.submitter().email.is_some(),
        actor_type = context.principal.kind(),
        actor_id = %result.decision.decided_by,
        request_id = %context.request_id,
        correlation_id = %context.correlation_id,
        outcome = "success",
    );
}

impl From<AdminAuthorizationError> for DecideContentNoticeError {
    fn from(error: AdminAuthorizationError) -> Self {
        match error {
            AdminAuthorizationError::Forbidden => Self::Forbidden,
            AdminAuthorizationError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            AdminAuthorizationError::InvalidReadModel { source } => {
                Self::InvalidPersistedState { source }
            }
            AdminAuthorizationError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<ContentNoticeRepositoryError> for DecideContentNoticeError {
    fn from(error: ContentNoticeRepositoryError) -> Self {
        match error {
            ContentNoticeRepositoryError::ConcurrencyConflict => Self::ConcurrencyConflict,
            ContentNoticeRepositoryError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ContentNoticeRepositoryError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
            ContentNoticeRepositoryError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<ContentNoticeTargetRemovalError> for DecideContentNoticeError {
    fn from(error: ContentNoticeTargetRemovalError) -> Self {
        match error {
            ContentNoticeTargetRemovalError::ConcurrencyConflict => Self::TargetChanged,
            ContentNoticeTargetRemovalError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ContentNoticeTargetRemovalError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
            ContentNoticeTargetRemovalError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<ExternalEmailOutboxError> for DecideContentNoticeError {
    fn from(error: ExternalEmailOutboxError) -> Self {
        match error {
            ExternalEmailOutboxError::OperationFailed { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ExternalEmailOutboxError::InvalidPersistedState { source } => {
                Self::InvalidPersistedState { source }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::VersionedContentNotice;
    use application::{
        operation_context::{CorrelationId, RequestId},
        transaction::TransactionError,
    };
    use content_notice_core::{
        additional_url::AdditionalUrls,
        content_notice::NewContentNotice,
        content_notice_decision::ContentNoticeRemovalEffect,
        content_notice_target::{ContentNoticeTarget, ListingSourceSnapshot, TargetSnapshot},
        good_faith_statement_version::GoodFaithStatementVersion,
        reason_category::ReasonCategory,
        submitter::{Submitter, SubmitterEmail},
        submitter_role::SubmitterRole,
    };
    use domain_primitives::versioned::Versioned;
    use listing_source_core::{ListingSourceId, ListingSourceName};
    use localization::Language;
    use notification_core::external_email_message_id::ExternalEmailMessageId;
    use notification_service::ports::external_email_outbox::{
        ExternalEmailEnqueueOutcome, ExternalEmailErasure,
    };
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex, MutexGuard},
    };
    use time::macros::datetime;
    use user_core::role::UserRole;
    use user_service::ports::{UserAdminActorView, UserAdminReadError, UserAdminReader};

    const NOW: OffsetDateTime = datetime!(2026-12-16 09:15:00 UTC);

    #[derive(Default)]
    struct State {
        role: Option<UserRole>,
        notice: Option<VersionedContentNotice>,
        removal_effect: Option<ContentNoticeRemovalEffect>,
        removal_error: Option<ContentNoticeTargetRemovalError>,
        record_error: Option<ContentNoticeRepositoryError>,
        enqueue_error: Option<ExternalEmailOutboxError>,
        begins: usize,
        commits: usize,
        removals: Vec<ContentNoticeRemoval>,
        recorded: Vec<(ContentNotice, ContentNoticeStorageVersion)>,
        enqueued: Vec<ExternalEmailRequest>,
    }

    type Shared = Arc<Mutex<State>>;

    fn lock(state: &Shared) -> MutexGuard<'_, State> {
        state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct FakeUnitOfWork(Shared);
    struct FakeTransaction(Shared);
    struct FakeNotices(Shared);
    struct FakeAdmins(Shared);
    struct FakeRemovals(Shared);
    struct FakeOutboxes(Shared);
    struct FixedClock;

    #[async_trait::async_trait]
    impl UnitOfWork for FakeUnitOfWork {
        type Tx = FakeTransaction;

        async fn begin(&self) -> Result<Self::Tx, TransactionError> {
            lock(&self.0).begins += 1;
            Ok(FakeTransaction(Arc::clone(&self.0)))
        }
    }

    #[async_trait::async_trait]
    impl Transaction for FakeTransaction {
        async fn commit(self) -> Result<(), TransactionError> {
            lock(&self.0).commits += 1;
            Ok(())
        }
    }

    impl ContentNoticeRepositoryFactory<FakeTransaction> for FakeNotices {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl ContentNoticeRepository + 'tx {
            FakeNotices(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl ContentNoticeRepository for FakeNotices {
        async fn insert(
            &mut self,
            _notice: &ContentNotice,
            _fingerprint: crate::ports::ContentNoticeSubmissionFingerprint,
            _created: OffsetDateTime,
        ) -> Result<VersionedContentNotice, ContentNoticeRepositoryError> {
            unreachable!("a decision never inserts a notice")
        }

        async fn find_by_id(
            &mut self,
            _id: ContentNoticeId,
        ) -> Result<Option<VersionedContentNotice>, ContentNoticeRepositoryError> {
            unreachable!("a decision reads the notice locked")
        }

        async fn find_by_id_for_update(
            &mut self,
            id: ContentNoticeId,
        ) -> Result<Option<VersionedContentNotice>, ContentNoticeRepositoryError> {
            Ok(lock(&self.0)
                .notice
                .clone()
                .filter(|stored| stored.value.id() == id))
        }

        async fn record_decision(
            &mut self,
            notice: &ContentNotice,
            expected: ContentNoticeStorageVersion,
        ) -> Result<VersionedContentNotice, ContentNoticeRepositoryError> {
            let mut state = lock(&self.0);
            if let Some(error) = state.record_error.take() {
                return Err(error);
            }
            state.recorded.push((notice.clone(), expected));
            Ok(Versioned::new(notice.clone(), expected.next()))
        }
    }

    impl UserAdminReaderFactory<FakeTransaction> for FakeAdmins {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl UserAdminReader + 'tx {
            FakeAdmins(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl UserAdminReader for FakeAdmins {
        async fn find_admin_actor(
            &mut self,
            user_id: UserId,
        ) -> Result<Option<UserAdminActorView>, UserAdminReadError> {
            Ok(lock(&self.0)
                .role
                .map(|role| UserAdminActorView { user_id, role }))
        }
    }

    impl ContentNoticeTargetRemovalFactory<FakeTransaction> for FakeRemovals {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl ContentNoticeTargetRemoval + 'tx {
            FakeRemovals(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl ContentNoticeTargetRemoval for FakeRemovals {
        async fn remove(
            &mut self,
            removal: ContentNoticeRemoval,
        ) -> Result<ContentNoticeRemovalEffect, ContentNoticeTargetRemovalError> {
            let mut state = lock(&self.0);
            if let Some(error) = state.removal_error.take() {
                return Err(error);
            }
            state.removals.push(removal);
            Ok(state
                .removal_effect
                .unwrap_or(ContentNoticeRemovalEffect::Removed))
        }
    }

    impl ExternalEmailOutboxFactory<FakeTransaction> for FakeOutboxes {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut FakeTransaction,
        ) -> impl ExternalEmailOutbox + 'tx {
            FakeOutboxes(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl ExternalEmailOutbox for FakeOutboxes {
        async fn enqueue(
            &mut self,
            request: ExternalEmailRequest,
        ) -> Result<ExternalEmailEnqueueOutcome, ExternalEmailOutboxError> {
            let mut state = lock(&self.0);
            if let Some(error) = state.enqueue_error.take() {
                return Err(error);
            }
            state.enqueued.push(request);
            Ok(ExternalEmailEnqueueOutcome::Enqueued(
                ExternalEmailMessageId::new(),
            ))
        }

        async fn erase_origin(
            &mut self,
            _origin: ExternalEmailOrigin,
        ) -> Result<ExternalEmailErasure, ExternalEmailOutboxError> {
            unreachable!("a decision never erases emails")
        }
    }

    impl ContentNoticeClock for FixedClock {
        fn now_utc(&self) -> OffsetDateTime {
            NOW
        }
    }

    fn handler(state: &Shared) -> impl DecideContentNoticeUseCase {
        DecideContentNoticeHandler::new(
            FakeUnitOfWork(Arc::clone(state)),
            FakeNotices(Arc::clone(state)),
            FakeAdmins(Arc::clone(state)),
            FakeRemovals(Arc::clone(state)),
            FakeOutboxes(Arc::clone(state)),
            FixedClock,
        )
    }

    fn notice(email: Option<&str>) -> ContentNotice {
        ContentNotice::submit(NewContentNotice {
            id: ContentNoticeId::new(),
            target: ContentNoticeTarget::ListingSource {
                listing_source_id: ListingSourceId::new(),
            },
            target_snapshot: TargetSnapshot {
                listing_source: ListingSourceSnapshot {
                    name: ListingSourceName::try_from("Antik Shop")
                        .unwrap_or_else(|error| panic!("invalid test name: {error}")),
                    url: None,
                    partner: false,
                },
                product_listing: None,
            },
            submitter_role: SubmitterRole::IllegalContentReporter,
            reason_category: ReasonCategory::IllegalContent,
            explanation: Some(
                content_notice_core::notice_explanation::NoticeExplanation::try_from("Why")
                    .unwrap_or_else(|error| panic!("invalid test explanation: {error}")),
            ),
            additional_urls: AdditionalUrls::default(),
            submitter: Submitter {
                name: None,
                email: email.map(|email| {
                    SubmitterEmail::try_from(email)
                        .unwrap_or_else(|error| panic!("invalid test email: {error}"))
                }),
                language: Language::Fr,
            },
            good_faith_statement_version: GoodFaithStatementVersion::GoodFaithV1,
        })
        .unwrap_or_else(|error| panic!("invalid test notice: {error}"))
    }

    /// A submitted notice at the initial version, decided by an administrator.
    fn state_with(notice: ContentNotice) -> Shared {
        Arc::new(Mutex::new(State {
            role: Some(UserRole::Admin),
            notice: Some(Versioned::new(notice, ContentNoticeStorageVersion::INITIAL)),
            ..State::default()
        }))
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn command(
        notice: &ContentNotice,
        verdict: ContentNoticeVerdict,
    ) -> DecideContentNoticeCommand {
        DecideContentNoticeCommand {
            content_notice_id: notice.id(),
            expected_version: ContentNoticeStorageVersion::INITIAL,
            verdict,
        }
    }

    fn reject() -> ContentNoticeVerdict {
        ContentNoticeVerdict::Reject {
            reason: RejectionReason::try_from("The listing is lawful.")
                .unwrap_or_else(|error| panic!("invalid test reason: {error}")),
        }
    }

    #[tokio::test]
    async fn should_remove_the_target_record_the_approval_and_email_the_notifier_in_one_commit()
    -> Result<(), DecideContentNoticeError> {
        let notice = notice(Some("notifier@example.test"));
        let state = state_with(notice.clone());
        let admin = UserId::new();

        let result = handler(&state)
            .execute(
                &context(Principal::User(admin)),
                command(&notice, ContentNoticeVerdict::Approve),
            )
            .await?;

        let decision = ContentNoticeDecision {
            outcome: ContentNoticeDecisionOutcome::Approved {
                effect: ContentNoticeRemovalEffect::Removed,
            },
            decided_at: NOW,
            decided_by: admin,
        };
        assert_eq!(
            DecideContentNoticeResult {
                content_notice_id: notice.id(),
                state: ContentNoticeState::Approved,
                version: ContentNoticeStorageVersion::INITIAL.next(),
                decision: decision.clone(),
            },
            result
        );
        let state = lock(&state);
        assert_eq!((1, 1), (state.begins, state.commits));
        assert_eq!(
            vec![ContentNoticeRemoval {
                content_notice_id: notice.id(),
                target: notice.target(),
                decided_at: NOW,
                decided_by: admin,
            }],
            state.removals
        );
        assert_eq!(1, state.recorded.len());
        assert_eq!(Some(&decision), state.recorded[0].0.decision());
        assert_eq!(ContentNoticeStorageVersion::INITIAL, state.recorded[0].1);
        let [email] = state.enqueued.as_slice() else {
            panic!("one decision email expected");
        };
        assert_eq!("notifier@example.test", email.recipient.as_str());
        assert_eq!(Language::Fr, email.language);
        assert_eq!(
            ExternalEmailOrigin::ContentNotice(notice.id()),
            email.origin
        );
        assert_eq!(
            ExternalEmailContent::content_notice_decision(&state.recorded[0].0),
            Some(email.content.clone())
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_record_what_the_removal_found_when_the_target_was_already_gone()
    -> Result<(), DecideContentNoticeError> {
        for effect in [
            ContentNoticeRemovalEffect::AlreadyRemoved,
            ContentNoticeRemovalEffect::TargetNotFound,
        ] {
            let notice = notice(None);
            let state = state_with(notice.clone());
            lock(&state).removal_effect = Some(effect);

            let result = handler(&state)
                .execute(
                    &context(Principal::User(UserId::new())),
                    command(&notice, ContentNoticeVerdict::Approve),
                )
                .await?;

            assert_eq!(
                ContentNoticeDecisionOutcome::Approved { effect },
                result.decision.outcome
            );
            assert_eq!(1, lock(&state).commits);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_without_removing_anything_and_send_the_reason()
    -> Result<(), DecideContentNoticeError> {
        let notice = notice(Some("notifier@example.test"));
        let state = state_with(notice.clone());

        let result = handler(&state)
            .execute(
                &context(Principal::User(UserId::new())),
                command(&notice, reject()),
            )
            .await?;

        assert_eq!(ContentNoticeState::Rejected, result.state);
        let state = lock(&state);
        assert!(state.removals.is_empty());
        let [email] = state.enqueued.as_slice() else {
            panic!("one decision email expected");
        };
        let ExternalEmailContent::ContentNoticeRejected(rejection) = &email.content else {
            panic!("a rejection email expected");
        };
        assert_eq!(
            "The listing is lawful.",
            rejection.rejection_reason.as_str()
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_record_the_decision_without_an_email_when_the_notifier_gave_no_address()
    -> Result<(), DecideContentNoticeError> {
        let notice = notice(None);
        let state = state_with(notice.clone());

        handler(&state)
            .execute(
                &context(Principal::User(UserId::new())),
                command(&notice, reject()),
            )
            .await?;

        let state = lock(&state);
        assert_eq!((1, 1), (state.recorded.len(), state.commits));
        assert!(state.enqueued.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn should_refuse_a_second_decision_whichever_version_the_caller_saw() {
        let mut decided = notice(None);
        let decided_by = UserId::new();
        decided
            .decide(ContentNoticeDecision {
                outcome: ContentNoticeDecisionOutcome::Approved {
                    effect: ContentNoticeRemovalEffect::Removed,
                },
                decided_at: NOW,
                decided_by,
            })
            .unwrap_or_else(|error| panic!("first decision refused: {error}"));
        for expected_version in [
            ContentNoticeStorageVersion::INITIAL,
            ContentNoticeStorageVersion::INITIAL.next(),
        ] {
            let state = state_with(decided.clone());
            let mut command = command(&decided, reject());
            command.expected_version = expected_version;

            let result = handler(&state)
                .execute(&context(Principal::User(UserId::new())), command)
                .await;

            assert!(matches!(
                result,
                Err(DecideContentNoticeError::AlreadyDecided)
            ));
            let state = lock(&state);
            assert_eq!(0, state.commits);
            assert!(state.removals.is_empty() && state.recorded.is_empty());
        }
    }

    #[tokio::test]
    async fn should_refuse_a_stale_version_before_removing_anything() {
        let notice = notice(None);
        let state = state_with(notice.clone());
        let mut command = command(&notice, ContentNoticeVerdict::Approve);
        command.expected_version = ContentNoticeStorageVersion::INITIAL.next();

        let result = handler(&state)
            .execute(&context(Principal::User(UserId::new())), command)
            .await;

        assert!(matches!(
            result,
            Err(DecideContentNoticeError::ConcurrencyConflict)
        ));
        let state = lock(&state);
        assert_eq!(0, state.commits);
        assert!(state.removals.is_empty() && state.recorded.is_empty());
    }

    #[tokio::test]
    async fn should_answer_not_found_for_an_unknown_notice() {
        let state = state_with(notice(None));

        let result = handler(&state)
            .execute(
                &context(Principal::User(UserId::new())),
                command(&notice(None), reject()),
            )
            .await;

        assert!(matches!(result, Err(DecideContentNoticeError::NotFound)));
    }

    #[tokio::test]
    async fn should_not_commit_when_the_removal_the_record_or_the_email_fails() {
        let failures: [fn(&mut State); 4] = [
            |state| {
                state.removal_error = Some(ContentNoticeTargetRemovalError::ConcurrencyConflict)
            },
            |state| {
                state.removal_error = Some(ContentNoticeTargetRemovalError::Internal {
                    source: static_error("removal failed"),
                })
            },
            |state| state.record_error = Some(ContentNoticeRepositoryError::ConcurrencyConflict),
            |state| {
                state.enqueue_error = Some(ExternalEmailOutboxError::OperationFailed {
                    source: static_error("enqueue failed"),
                })
            },
        ];
        for (index, fail) in failures.into_iter().enumerate() {
            let notice = notice(Some("notifier@example.test"));
            let state = state_with(notice.clone());
            fail(&mut lock(&state));

            let result = handler(&state)
                .execute(
                    &context(Principal::User(UserId::new())),
                    command(&notice, ContentNoticeVerdict::Approve),
                )
                .await;

            match index {
                0 => assert!(matches!(
                    result,
                    Err(DecideContentNoticeError::TargetChanged)
                )),
                2 => assert!(matches!(
                    result,
                    Err(DecideContentNoticeError::ConcurrencyConflict)
                )),
                1 => assert!(matches!(
                    result,
                    Err(DecideContentNoticeError::Internal { .. })
                )),
                _ => assert!(matches!(
                    result,
                    Err(DecideContentNoticeError::TemporarilyUnavailable { .. })
                )),
            }
            assert_eq!(0, lock(&state).commits, "failure {index}");
        }
    }

    #[tokio::test]
    async fn should_let_only_an_administrator_with_the_write_scope_decide() {
        let user = UserId::new();
        let delegated = |capabilities: &[CredentialCapability]| Principal::DelegatedUser {
            user_id: user,
            capabilities: capabilities.iter().copied().collect::<BTreeSet<_>>(),
        };
        let cases = [
            (Principal::User(user), Some(UserRole::Admin), true),
            (
                delegated(&[CredentialCapability::ContentNoticesWrite]),
                Some(UserRole::Admin),
                true,
            ),
            (
                delegated(&[CredentialCapability::ContentNoticesRead]),
                Some(UserRole::Admin),
                false,
            ),
            (Principal::User(user), Some(UserRole::User), false),
            (Principal::User(user), None, false),
            (
                Principal::Service("content-notice-service".to_owned()),
                None,
                false,
            ),
            (Principal::System, None, false),
            (Principal::Anonymous, None, false),
        ];
        for (principal, role, allowed) in cases {
            let notice = notice(None);
            let state = state_with(notice.clone());
            lock(&state).role = role;

            let result = handler(&state)
                .execute(&context(principal.clone()), command(&notice, reject()))
                .await;

            assert_eq!(allowed, result.is_ok(), "{principal:?}");
            if !allowed {
                assert!(matches!(
                    result,
                    Err(DecideContentNoticeError::Forbidden
                        | DecideContentNoticeError::AuthenticatedActorRequired)
                ));
                assert!(lock(&state).recorded.is_empty());
            }
        }
    }
}
