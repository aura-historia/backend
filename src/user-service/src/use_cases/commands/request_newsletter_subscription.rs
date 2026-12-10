use crate::ports::{
    NewNewsletterConfirmationChallenge, NewsletterConfirmationChallengeError,
    NewsletterConfirmationChallenges, NewsletterConfirmationChallengesFactory,
    NewsletterConfirmationClock, NewsletterConfirmationIssueOutcome, NewsletterProfile,
    NewsletterProfileReader,
};
use application::operation_context::{OperationContext, Principal};
use application::transaction::{Transaction, TransactionError, UnitOfWork};
use localization::Language;
use money::Currency;
use notification_core::external_email::{
    ExternalEmailContent, ExternalEmailOrigin, ExternalEmailRecipient, NewsletterConfirmation,
};
use notification_service::ports::external_email_outbox::{
    ExternalEmailOutbox, ExternalEmailOutboxError, ExternalEmailOutboxFactory, ExternalEmailRequest,
};
use serde_email::Email;
use user_core::first_name::FirstName;
use user_core::last_name::LastName;
use user_core::newsletter_confirmation::{
    NewsletterConfirmationTokenKey, RawNewsletterConfirmationToken,
};
use user_core::newsletter_confirmation_id::NewsletterConfirmationId;
use user_core::user_id::UserId;

pub struct RequestNewsletterSubscriptionCommand {
    pub email: Email,
    pub first_name: Option<FirstName>,
    pub last_name: Option<LastName>,
    pub language: Option<Language>,
    pub currency: Option<Currency>,
}

#[derive(Debug, thiserror::Error)]
pub enum RequestNewsletterSubscriptionError {
    /// The email provider cannot address the mailbox: it takes only a bare address, ASCII
    /// before the `@` (an international domain is sent in punycode). Nothing was stored.
    #[error("the confirmation email cannot be sent to this address")]
    UndeliverableEmailAddress,
    #[error("transaction failed")]
    TransactionFailed(#[source] application::error::BoxError),
    #[error("newsletter confirmation service temporarily unavailable")]
    TemporarilyUnavailable(#[source] application::error::BoxError),
    #[error("newsletter confirmation state is invalid")]
    InvalidPersistedState,
    #[error("newsletter confirmation email could not be enqueued")]
    ConfirmationEmailUnavailable(#[source] application::error::BoxError),
    #[error("persisted newsletter confirmation email state is invalid")]
    ConfirmationEmailStateInvalid(#[source] application::error::BoxError),
}

#[async_trait::async_trait]
pub trait RequestNewsletterSubscriptionUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: RequestNewsletterSubscriptionCommand,
    ) -> Result<(), RequestNewsletterSubscriptionError>;
}

pub struct RequestNewsletterSubscriptionHandler<U, C, O, R, K> {
    unit_of_work: U,
    challenges: C,
    outbox: O,
    profile_reader: R,
    token_key: NewsletterConfirmationTokenKey,
    clock: K,
}

impl<U, C, O, R, K> RequestNewsletterSubscriptionHandler<U, C, O, R, K> {
    /// `token_key` derives each challenge's token; the notification worker derives the same
    /// token with its copy when it renders the confirmation email.
    pub fn new(
        unit_of_work: U,
        challenges: C,
        outbox: O,
        profile_reader: R,
        token_key: NewsletterConfirmationTokenKey,
        clock: K,
    ) -> Self {
        Self {
            unit_of_work,
            challenges,
            outbox,
            profile_reader,
            token_key,
            clock,
        }
    }
}

#[async_trait::async_trait]
impl<U, C, O, R, K> RequestNewsletterSubscriptionUseCase
    for RequestNewsletterSubscriptionHandler<U, C, O, R, K>
where
    U: UnitOfWork,
    C: NewsletterConfirmationChallengesFactory<U::Tx>,
    O: ExternalEmailOutboxFactory<U::Tx>,
    R: NewsletterProfileReader,
    K: NewsletterConfirmationClock,
{
    #[tracing::instrument(
        name = "request_newsletter_subscription",
        skip_all,
        fields(
            principal_type = context.principal.kind(),
            actor_id = tracing::field::Empty,
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        command: RequestNewsletterSubscriptionCommand,
    ) -> Result<(), RequestNewsletterSubscriptionError> {
        // The address error repeats nothing of the address, so it is not kept as the cause.
        let recipient = ExternalEmailRecipient::from_international_address(command.email.as_str())
            .map_err(|_| RequestNewsletterSubscriptionError::UndeliverableEmailAddress)?;
        let requester = requester(&context.principal);
        if let Some(requester) = requester {
            tracing::Span::current().record("actor_id", tracing::field::display(requester));
        }
        let profile = self
            .requested_profile(
                requester,
                NewsletterProfile {
                    first_name: command.first_name,
                    last_name: command.last_name,
                    language: command.language,
                    currency: command.currency,
                },
            )
            .await;
        let challenge_id = NewsletterConfirmationId::new();
        let confirmation_email = ExternalEmailRequest {
            recipient,
            language: profile.language.unwrap_or(Language::En),
            content: ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                confirmation_id: challenge_id,
            }),
            origin: ExternalEmailOrigin::NewsletterConfirmation(challenge_id),
        };
        let draft = NewNewsletterConfirmationChallenge {
            id: challenge_id,
            token_digest: RawNewsletterConfirmationToken::derive(&self.token_key, challenge_id)
                .digest(),
            // The mailbox the proof is sent to, so consent, rate limits and the account match
            // name it rather than a spelling that maps to it.
            email: confirmation_email.recipient.as_email().clone(),
            requested_by_user_id: requester,
            profile,
            now: self.clock.now_utc(),
        };

        // A suppressed request commits the same single transaction and answers the same as an
        // issued one, so callers cannot tell them apart; only an issued challenge enqueues its
        // email, which the notification pipeline sends after commit.
        let mut tx = self
            .unit_of_work
            .begin()
            .await
            .map_err(transaction_failed)?;
        let issue = self
            .challenges
            .in_transaction(&mut tx)
            .create_if_allowed(draft)
            .await
            .map_err(map_request_challenge_error)?;
        if issue == NewsletterConfirmationIssueOutcome::Issued {
            self.outbox
                .in_transaction(&mut tx)
                .enqueue(confirmation_email)
                .await
                .map_err(enqueue_failed)?;
        }
        tx.commit().await.map_err(transaction_failed)
    }
}

impl<U, C, O, R, K> RequestNewsletterSubscriptionHandler<U, C, O, R, K>
where
    R: NewsletterProfileReader,
{
    /// Fills the fields the request left out from the requester's profile. Authentication only
    /// supplies this fallback and request metadata; it never proves ownership of the requested
    /// mailbox or skips double opt-in.
    async fn requested_profile(
        &self,
        requester: Option<UserId>,
        requested: NewsletterProfile,
    ) -> NewsletterProfile {
        let fallback = match requester {
            Some(user_id) => self
                .profile_reader
                .find_by_user_id(user_id)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let Some(fallback) = fallback else {
            return requested;
        };
        NewsletterProfile {
            first_name: requested.first_name.or(fallback.first_name),
            last_name: requested.last_name.or(fallback.last_name),
            language: requested.language.or(fallback.language),
            currency: requested.currency.or(fallback.currency),
        }
    }
}

fn requester(principal: &Principal) -> Option<UserId> {
    match principal {
        Principal::User(id) | Principal::DelegatedUser { user_id: id, .. } => Some(*id),
        Principal::Anonymous | Principal::Service(_) | Principal::System => None,
    }
}

fn transaction_failed(source: TransactionError) -> RequestNewsletterSubscriptionError {
    RequestNewsletterSubscriptionError::TransactionFailed(Box::new(source))
}

fn enqueue_failed(error: ExternalEmailOutboxError) -> RequestNewsletterSubscriptionError {
    match error {
        ExternalEmailOutboxError::OperationFailed { source } => {
            RequestNewsletterSubscriptionError::ConfirmationEmailUnavailable(source)
        }
        ExternalEmailOutboxError::InvalidPersistedState { source } => {
            RequestNewsletterSubscriptionError::ConfirmationEmailStateInvalid(source)
        }
    }
}

fn map_request_challenge_error(
    error: NewsletterConfirmationChallengeError,
) -> RequestNewsletterSubscriptionError {
    match error {
        NewsletterConfirmationChallengeError::InvalidPersistedState => {
            RequestNewsletterSubscriptionError::InvalidPersistedState
        }
        NewsletterConfirmationChallengeError::InvalidInput
        | NewsletterConfirmationChallengeError::TemporarilyUnavailable { .. } => {
            RequestNewsletterSubscriptionError::TemporarilyUnavailable(Box::new(error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{
        NewsletterConfirmationChallenge, NewsletterConfirmationRetention,
        NewsletterProfileReadError,
    };
    use application::error::static_error;
    use application::operation_context::{CorrelationId, RequestId};
    use notification_core::external_email_message_id::ExternalEmailMessageId;
    use notification_service::ports::external_email_outbox::{
        ExternalEmailEnqueueOutcome, ExternalEmailErasure,
    };
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::OffsetDateTime;
    use user_core::newsletter_confirmation::NewsletterConfirmationTokenDigest;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Clone, Copy)]
    struct FixedClock;

    impl NewsletterConfirmationClock for FixedClock {
        fn now_utc(&self) -> OffsetDateTime {
            OffsetDateTime::UNIX_EPOCH
        }
    }

    #[derive(Clone, Copy)]
    enum EnqueueError {
        Unavailable,
        StateInvalid,
    }

    struct State {
        issued: NewsletterConfirmationIssueOutcome,
        storage_unavailable: bool,
        enqueue_error: Option<EnqueueError>,
        profile: Option<NewsletterProfile>,
        begins: usize,
        commits: usize,
        /// Each enqueued request with the commits made before it.
        enqueued: Vec<(ExternalEmailRequest, usize)>,
        draft: Option<(
            NewsletterConfirmationId,
            NewsletterConfirmationTokenDigest,
            Email,
        )>,
        requester: Option<UserId>,
        stored_language: Option<Language>,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                issued: NewsletterConfirmationIssueOutcome::Issued,
                storage_unavailable: false,
                enqueue_error: None,
                profile: None,
                begins: 0,
                commits: 0,
                enqueued: Vec::new(),
                draft: None,
                requester: None,
                stored_language: None,
            }
        }
    }

    type Shared = Arc<Mutex<State>>;

    fn lock(state: &Shared) -> MutexGuard<'_, State> {
        state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct FakeTx(Shared);

    #[async_trait::async_trait]
    impl Transaction for FakeTx {
        async fn commit(self) -> Result<(), TransactionError> {
            lock(&self.0).commits += 1;
            Ok(())
        }
    }

    #[derive(Clone)]
    struct Fake(Shared);

    #[async_trait::async_trait]
    impl UnitOfWork for Fake {
        type Tx = FakeTx;

        async fn begin(&self) -> Result<Self::Tx, TransactionError> {
            lock(&self.0).begins += 1;
            Ok(FakeTx(self.0.clone()))
        }
    }

    impl NewsletterConfirmationChallengesFactory<FakeTx> for Fake {
        fn in_transaction<'tx>(
            &'tx self,
            _: &'tx mut FakeTx,
        ) -> impl NewsletterConfirmationChallenges + 'tx {
            self.clone()
        }
    }

    impl ExternalEmailOutboxFactory<FakeTx> for Fake {
        fn in_transaction<'tx>(&'tx self, _: &'tx mut FakeTx) -> impl ExternalEmailOutbox + 'tx {
            self.clone()
        }
    }

    #[async_trait::async_trait]
    impl ExternalEmailOutbox for Fake {
        async fn enqueue(
            &mut self,
            request: ExternalEmailRequest,
        ) -> Result<ExternalEmailEnqueueOutcome, ExternalEmailOutboxError> {
            let mut state = lock(&self.0);
            match state.enqueue_error {
                Some(EnqueueError::Unavailable) => {
                    return Err(ExternalEmailOutboxError::OperationFailed {
                        source: static_error("fixture enqueue rejected"),
                    });
                }
                Some(EnqueueError::StateInvalid) => {
                    return Err(ExternalEmailOutboxError::InvalidPersistedState {
                        source: static_error("fixture message state invalid"),
                    });
                }
                None => {}
            }
            let commits = state.commits;
            state.enqueued.push((request, commits));
            Ok(ExternalEmailEnqueueOutcome::Enqueued(
                ExternalEmailMessageId::new(),
            ))
        }

        async fn erase_origin(
            &mut self,
            _: ExternalEmailOrigin,
        ) -> Result<ExternalEmailErasure, ExternalEmailOutboxError> {
            unreachable!()
        }
    }

    #[async_trait::async_trait]
    impl NewsletterConfirmationChallenges for Fake {
        async fn create_if_allowed(
            &mut self,
            challenge: NewNewsletterConfirmationChallenge,
        ) -> Result<NewsletterConfirmationIssueOutcome, NewsletterConfirmationChallengeError>
        {
            let mut state = lock(&self.0);
            if state.storage_unavailable {
                return Err(
                    NewsletterConfirmationChallengeError::TemporarilyUnavailable {
                        source: static_error("fixture lock timed out"),
                    },
                );
            }
            state.draft = Some((challenge.id, challenge.token_digest, challenge.email));
            state.requester = challenge.requested_by_user_id;
            state.stored_language = challenge.profile.language;
            Ok(state.issued)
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
            _: user_core::marketing_consent_sync_intent_id::MarketingConsentSyncIntentId,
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
            _: NewsletterConfirmationRetention,
            _: OffsetDateTime,
            _: u16,
        ) -> Result<Vec<NewsletterConfirmationId>, NewsletterConfirmationChallengeError> {
            unreachable!()
        }

        async fn delete(
            &mut self,
            _: &[NewsletterConfirmationId],
        ) -> Result<u64, NewsletterConfirmationChallengeError> {
            unreachable!()
        }

        async fn defer_cleanup(
            &mut self,
            _: &[NewsletterConfirmationId],
            _: OffsetDateTime,
        ) -> Result<u64, NewsletterConfirmationChallengeError> {
            unreachable!()
        }
    }

    #[async_trait::async_trait]
    impl NewsletterProfileReader for Fake {
        async fn find_by_user_id(
            &self,
            _: UserId,
        ) -> Result<Option<NewsletterProfile>, NewsletterProfileReadError> {
            Ok(lock(&self.0).profile.clone())
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn command(email: &str, language: Option<Language>) -> RequestNewsletterSubscriptionCommand {
        RequestNewsletterSubscriptionCommand {
            email: Email::try_from(email).unwrap(),
            first_name: None,
            last_name: None,
            language,
            currency: None,
        }
    }

    fn handler(
        state: &Shared,
    ) -> RequestNewsletterSubscriptionHandler<Fake, Fake, Fake, Fake, FixedClock> {
        let fake = Fake(state.clone());
        RequestNewsletterSubscriptionHandler::new(
            fake.clone(),
            fake.clone(),
            fake.clone(),
            fake,
            NewsletterConfirmationTokenKey::new(KEY).unwrap(),
            FixedClock,
        )
    }

    fn shared(state: State) -> Shared {
        Arc::new(Mutex::new(state))
    }

    #[tokio::test]
    async fn should_enqueue_the_confirmation_email_of_an_issued_challenge_in_its_transaction() {
        let authenticated_id = UserId::new();
        for (principal, requester) in [
            (Principal::Anonymous, None),
            (Principal::User(authenticated_id), Some(authenticated_id)),
        ] {
            let state = shared(State::default());

            handler(&state)
                .execute(
                    &context(principal),
                    command("requested-target@example.test", Some(Language::De)),
                )
                .await
                .unwrap();

            let state = lock(&state);
            let (id, digest, email) = state.draft.clone().unwrap();
            let [(request, commits_before)] = state.enqueued.as_slice() else {
                panic!("an issued challenge enqueues exactly one email");
            };
            assert_eq!(0, *commits_before);
            assert_eq!((1, 1), (state.begins, state.commits));
            assert_eq!(
                &ExternalEmailRequest {
                    recipient: ExternalEmailRecipient::try_from("requested-target@example.test")
                        .unwrap(),
                    language: Language::De,
                    content: ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                        confirmation_id: id
                    }),
                    origin: ExternalEmailOrigin::NewsletterConfirmation(id),
                },
                request
            );
            assert_eq!("requested-target@example.test", email.as_str());
            assert_eq!(requester, state.requester);
            let key = NewsletterConfirmationTokenKey::new(KEY).unwrap();
            assert_eq!(
                RawNewsletterConfirmationToken::derive(&key, id).digest(),
                digest,
                "the stored digest must match the token the worker derives"
            );
        }
    }

    #[tokio::test]
    async fn should_commit_a_suppressed_request_alike_without_an_email() {
        let state = shared(State {
            issued: NewsletterConfirmationIssueOutcome::Suppressed,
            ..State::default()
        });

        handler(&state)
            .execute(
                &context(Principal::Anonymous),
                command("requested-target@example.test", None),
            )
            .await
            .unwrap();

        let state = lock(&state);
        assert!(state.enqueued.is_empty());
        assert_eq!((1, 1), (state.begins, state.commits));
    }

    #[tokio::test]
    async fn should_send_in_the_profile_language_and_otherwise_in_english() {
        let user = UserId::new();
        for (requested, profile, expected) in [
            (Some(Language::Fr), Some(Language::It), Language::Fr),
            (None, Some(Language::It), Language::It),
            (None, None, Language::En),
        ] {
            let state = shared(State {
                profile: Some(NewsletterProfile {
                    language: profile,
                    ..NewsletterProfile::default()
                }),
                ..State::default()
            });

            handler(&state)
                .execute(
                    &context(Principal::User(user)),
                    command("reader@example.test", requested),
                )
                .await
                .unwrap();

            let state = lock(&state);
            assert_eq!(expected, state.enqueued[0].0.language);
            assert_eq!(requested.or(profile), state.stored_language);
        }
    }

    /// The proof goes to the converted mailbox, so consent, rate limits and the account match
    /// must name that mailbox too, not a spelling that maps to it.
    #[tokio::test]
    async fn should_request_and_send_an_international_domain_under_its_converted_address() {
        for (requested, converted) in [
            (
                "reader@müller-antik.example",
                "reader@xn--mller-antik-thb.example",
            ),
            ("reader@ｅｘａｍｐｌｅ.com", "reader@example.com"),
        ] {
            let state = shared(State::default());

            handler(&state)
                .execute(&context(Principal::Anonymous), command(requested, None))
                .await
                .unwrap();

            let state = lock(&state);
            assert_eq!(converted, state.enqueued[0].0.recipient.as_str());
            let (_, _, challenged) = state.draft.as_ref().unwrap();
            assert_eq!(converted, challenged.as_str());
        }
    }

    #[tokio::test]
    async fn should_reject_an_address_the_email_provider_cannot_address_before_storing_anything() {
        let state = shared(State::default());

        let result = handler(&state)
            .execute(
                &context(Principal::Anonymous),
                command("dörte@example.test", None),
            )
            .await;

        assert!(matches!(
            result,
            Err(RequestNewsletterSubscriptionError::UndeliverableEmailAddress)
        ));
        assert!(!format!("{result:?}").contains("example.test"));
        assert_eq!(0, lock(&state).begins);
    }

    #[tokio::test]
    async fn should_not_commit_a_challenge_whose_email_cannot_be_enqueued_and_keep_the_cause() {
        for (enqueue_error, cause) in [
            (EnqueueError::Unavailable, "fixture enqueue rejected"),
            (EnqueueError::StateInvalid, "fixture message state invalid"),
        ] {
            let state = shared(State {
                enqueue_error: Some(enqueue_error),
                ..State::default()
            });

            let Err(error) = handler(&state)
                .execute(
                    &context(Principal::Anonymous),
                    command("requested-target@example.test", None),
                )
                .await
            else {
                panic!("a failed enqueue must fail the request");
            };

            assert!(match enqueue_error {
                EnqueueError::Unavailable => matches!(
                    error,
                    RequestNewsletterSubscriptionError::ConfirmationEmailUnavailable(_)
                ),
                EnqueueError::StateInvalid => matches!(
                    error,
                    RequestNewsletterSubscriptionError::ConfirmationEmailStateInvalid(_)
                ),
            });
            assert_eq!(
                Some(cause.to_owned()),
                std::error::Error::source(&error).map(ToString::to_string)
            );
            assert_eq!(0, lock(&state).commits);
        }
    }

    #[tokio::test]
    async fn should_keep_the_cause_when_the_challenge_storage_is_unavailable() {
        let state = shared(State {
            storage_unavailable: true,
            ..State::default()
        });

        let Err(error) = handler(&state)
            .execute(
                &context(Principal::Anonymous),
                command("requested-target@example.test", None),
            )
            .await
        else {
            panic!("an unavailable challenge store must fail the request");
        };

        assert!(matches!(
            error,
            RequestNewsletterSubscriptionError::TemporarilyUnavailable(_)
        ));
        assert!(
            application::error::error_chain(&error)
                .any(|cause| cause.to_string() == "fixture lock timed out")
        );
        assert_eq!(0, lock(&state).commits);
    }
}
