use application::transaction::{Transaction, UnitOfWork};
use localization::Language;
use notification_core::external_email::{
    ExternalEmailContent, ExternalEmailOrigin, ExternalEmailRecipient, NewsletterConfirmation,
};
use notification_postgres::SqlxExternalEmailOutboxFactory;
use notification_service::ports::external_email_outbox::{
    ExternalEmailOutbox, ExternalEmailOutboxFactory, ExternalEmailRequest,
};
use platform_postgres::SqlxUnitOfWork;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Duration, OffsetDateTime};
use user_core::marketing_consent_sync_intent_id::MarketingConsentSyncIntentId;
use user_core::newsletter_confirmation_id::NewsletterConfirmationId;
use user_postgres::{
    SqlxConsentWorkflowCleanup, SqlxMarketingConsentIntentWorker,
    SqlxNewsletterConfirmationChallengesRepository,
};
use user_service::ports::marketing_consent_intents::{
    ConsentWorkerClaimOutcome, MarketingConsentIntentWorker,
};
use user_service::ports::{
    ConsentWorkflowCleanup, ConsentWorkflowCleanupFactory, NewsletterConfirmationClock,
};
use user_service::use_cases::{
    CleanupConsentWorkflowError, CleanupConsentWorkflowHandler, CleanupConsentWorkflowUseCase,
};
use uuid::Uuid;

const BUSINESS_SCHEMA: Postgres = Postgres::new_schema_once("migrations");

#[derive(Clone, Copy)]
struct FixedClock(OffsetDateTime);

impl NewsletterConfirmationClock for FixedClock {
    fn now_utc(&self) -> OffsetDateTime {
        self.0
    }
}

async fn seed_intent(
    pool: &sqlx::PgPool,
    status: &str,
    source: &str,
    desired: bool,
    changed_at: OffsetDateTime,
    completed_at: Option<OffsetDateTime>,
) -> Uuid {
    let id = Uuid::now_v7();
    let completed_token = completed_at.map(|_| Uuid::now_v7());
    let lease_token = (status == "IN_PROGRESS").then(Uuid::now_v7);
    let lease_expiry = lease_token.map(|_| changed_at + Duration::hours(1));
    sqlx::query(
        "INSERT INTO marketing_email_consent_sync_intents \
         (intent_id, source_key, subject_type, source, email, recipient_key, desired, \
          changed_at, status, lease_token, lease_expires_at, completed_lease_token, completed_at, \
          completion_status, not_after) \
         VALUES ($1, $2, 'EMAIL_ONLY', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(id)
    .bind(format!("cleanup-{id}"))
    .bind(source)
    .bind(format!("cleanup-{id}@example.test"))
    .bind("a".repeat(64))
    .bind(desired)
    .bind(changed_at)
    .bind(status)
    .bind(lease_token)
    .bind(lease_expiry)
    .bind(completed_token)
    .bind(completed_at)
    .bind(completed_at.map(|_| status))
    .bind(desired.then_some(changed_at + Duration::days(7)))
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_challenge(
    pool: &sqlx::PgPool,
    created_at: OffsetDateTime,
    confirmed_at: Option<OffsetDateTime>,
    intent_id: Option<Uuid>,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO newsletter_subscription_confirmations \
         (confirmation_id, token_digest, email, recipient_key, created_at, expires_at, confirmed_at, resulting_intent_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(id.as_bytes().repeat(2))
    .bind(format!("challenge-{id}@example.test"))
    .bind("b".repeat(64))
    .bind(created_at)
    .bind(created_at + Duration::hours(24))
    .bind(confirmed_at)
    .bind(intent_id)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_receipt(
    pool: &sqlx::PgPool,
    processed_at: OffsetDateTime,
    retention_days: i64,
) -> String {
    let id = format!("cleanup-{}", Uuid::now_v7());
    sqlx::query(
        "INSERT INTO loops_webhook_receipts \
         (delivery_id, raw_body_sha256, provider_event_name, event_time, disposition, processed_at, expires_at) \
         VALUES ($1, $2, 'email.unsubscribed', $3, 'APPLIED_WITHDRAWAL', $3, $4)",
    )
    .bind(&id)
    .bind(vec![0_u8; 32])
    .bind(processed_at)
    .bind(processed_at + Duration::days(retention_days))
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn exists(pool: &sqlx::PgPool, table: &str, column: &str, id: Uuid) -> bool {
    let query = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE {column} = $1)");
    sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], exclusive = true)]
async fn bounded_cleanup_respects_equality_replay_and_unfinished_work() {
    let pool = get_postgres_client().await;
    let replica_identity: String = sqlx::query_scalar(
        "SELECT relreplident::text FROM pg_class WHERE oid = 'marketing_email_consent_sync_intents'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!("d", replica_identity);
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    let old = now - Duration::days(121);
    let completed = seed_intent(
        &pool,
        "APPLIED",
        "AURA_DOUBLE_OPT_IN",
        true,
        old,
        Some(now - Duration::days(120)),
    )
    .await;
    let second_completed = seed_intent(
        &pool,
        "SUPERSEDED",
        "PROVIDER_RACE_REPAIR",
        false,
        old,
        Some(now - Duration::days(120)),
    )
    .await;
    let recent_completed = seed_intent(
        &pool,
        "APPLIED",
        "AURA_DOUBLE_OPT_IN",
        true,
        old,
        Some(now - Duration::days(120) + Duration::seconds(1)),
    )
    .await;
    let pending = seed_intent(&pool, "PENDING", "AURA_DOUBLE_OPT_IN", true, old, None).await;
    let in_progress = seed_intent(
        &pool,
        "IN_PROGRESS",
        "PROVIDER_RACE_REPAIR",
        false,
        old,
        None,
    )
    .await;
    let blocked = seed_intent(&pool, "BLOCKED", "AURA_DOUBLE_OPT_IN", true, old, Some(old)).await;
    let failed = seed_intent(
        &pool,
        "FAILED",
        "PROVIDER_RACE_REPAIR",
        false,
        old,
        Some(old),
    )
    .await;

    let confirmed = seed_challenge(
        &pool,
        now - Duration::days(8),
        Some(now - Duration::days(7) - Duration::seconds(1)),
        Some(completed),
    )
    .await;
    let second_confirmed = seed_challenge(
        &pool,
        now - Duration::days(8),
        Some(now - Duration::days(7)),
        Some(second_completed),
    )
    .await;
    let recent_confirmed = seed_challenge(
        &pool,
        now - Duration::days(8),
        Some(now - Duration::days(7) + Duration::seconds(1)),
        Some(recent_completed),
    )
    .await;
    let unconfirmed = seed_challenge(&pool, now - Duration::hours(24), None, None).await;
    let recent_unconfirmed = seed_challenge(
        &pool,
        now - Duration::hours(24) + Duration::seconds(1),
        None,
        None,
    )
    .await;
    let old_receipt = seed_receipt(&pool, now - Duration::days(120), 35).await;
    let second_receipt = seed_receipt(&pool, now - Duration::days(120), 120).await;
    let recent_receipt =
        seed_receipt(&pool, now - Duration::days(120) + Duration::seconds(1), 35).await;

    let handler = CleanupConsentWorkflowHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxNewsletterConfirmationChallengesRepository::new(),
        SqlxExternalEmailOutboxFactory::new(),
        SqlxConsentWorkflowCleanup::new(),
        FixedClock(now),
    );
    assert!(handler.execute(0).await.is_err());
    assert!(handler.execute(1001).await.is_err());
    let first = handler.execute(1).await.unwrap();
    assert_eq!(1, first.unconfirmed_challenges_deleted);
    assert_eq!(1, first.confirmed_challenges_deleted);
    assert_eq!(1, first.completed_intents_deleted);
    assert_eq!(1, first.webhook_receipts_deleted);
    assert!(
        !exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            unconfirmed
        )
        .await
    );
    assert!(
        !exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            confirmed
        )
        .await
    );
    assert!(
        !exists(
            &pool,
            "marketing_email_consent_sync_intents",
            "intent_id",
            completed
        )
        .await
    );
    assert!(
        exists(
            &pool,
            "marketing_email_consent_sync_intents",
            "intent_id",
            second_completed
        )
        .await
    );
    assert!(
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            second_confirmed
        )
        .await
    );
    assert!(
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            recent_confirmed
        )
        .await
    );
    assert!(
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            recent_unconfirmed
        )
        .await
    );
    for id in [recent_completed, pending, in_progress, blocked, failed] {
        assert!(
            exists(
                &pool,
                "marketing_email_consent_sync_intents",
                "intent_id",
                id
            )
            .await
        );
    }
    let deleted_receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM loops_webhook_receipts WHERE delivery_id = ANY($1) AND processed_at <= $2")
        .bind(vec![old_receipt, second_receipt])
        .bind(now - Duration::days(120))
        .fetch_one(&pool).await.unwrap();
    assert_eq!(1, deleted_receipts);
    let recent_receipt_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM loops_webhook_receipts WHERE delivery_id = $1)",
    )
    .bind(recent_receipt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(recent_receipt_exists);

    let missing = SqlxMarketingConsentIntentWorker::new();
    let mut tx = SqlxUnitOfWork::new(pool.clone()).begin().await.unwrap();
    let outcome = missing
        .claim_by_id(
            &mut tx,
            MarketingConsentSyncIntentId::try_from(completed).unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(outcome, ConsentWorkerClaimOutcome::Missing));
    tx.commit().await.unwrap();
    assert_eq!(
        0,
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM marketing_email_consent_sync_intents WHERE intent_id = $1"
        )
        .bind(completed)
        .fetch_one(&pool)
        .await
        .unwrap()
    );

    let second = handler.execute(1).await.unwrap();
    assert_eq!(1, second.confirmed_challenges_deleted);
    assert_eq!(1, second.completed_intents_deleted);
    assert!(
        !exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            second_confirmed
        )
        .await
    );
    assert!(
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            recent_confirmed
        )
        .await
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], exclusive = true)]
async fn adapter_rejects_invalid_batches_before_deletion() {
    let pool = get_postgres_client().await;
    let now = OffsetDateTime::now_utc();
    let uow = SqlxUnitOfWork::new(pool);
    let repo = SqlxConsentWorkflowCleanup::new();
    let mut tx = uow.begin().await.unwrap();
    let mut cleanup = repo.in_transaction(&mut tx);
    for batch in [0, 1001] {
        assert!(cleanup.cleanup_completed_intents(now, batch).await.is_err());
        assert!(cleanup.cleanup_webhook_receipts(now, batch).await.is_err());
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], exclusive = true)]
async fn later_failure_preserves_committed_batches_for_safe_retry() {
    let pool = get_postgres_client().await;
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    let challenge = seed_challenge(&pool, now - Duration::days(2), None, None).await;
    let receipt = seed_receipt(&pool, now - Duration::days(121), 120).await;
    sqlx::query("CREATE FUNCTION reject_consent_receipt_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture failure'; END $$")
        .execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_consent_receipt_delete BEFORE DELETE ON loops_webhook_receipts FOR EACH ROW EXECUTE FUNCTION reject_consent_receipt_delete()")
        .execute(&pool).await.unwrap();

    let handler = CleanupConsentWorkflowHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxNewsletterConfirmationChallengesRepository::new(),
        SqlxExternalEmailOutboxFactory::new(),
        SqlxConsentWorkflowCleanup::new(),
        FixedClock(now),
    );
    let Err(error @ CleanupConsentWorkflowError::TemporarilyUnavailable { .. }) =
        handler.execute(1).await
    else {
        panic!("a rejected receipt delete must make the cleanup unavailable");
    };
    let Some(sqlx::Error::Database(database_error)) =
        std::error::Error::source(&error).and_then(|source| source.downcast_ref::<sqlx::Error>())
    else {
        panic!("the cleanup failure must keep its SQL cause");
    };
    assert_eq!("fixture failure", database_error.message());
    assert!(
        !exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            challenge
        )
        .await
    );
    let receipt_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM loops_webhook_receipts WHERE delivery_id = $1)",
    )
    .bind(&receipt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(receipt_exists);

    sqlx::query("DROP TRIGGER reject_consent_receipt_delete ON loops_webhook_receipts")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION reject_consent_receipt_delete()")
        .execute(&pool)
        .await
        .unwrap();
    let retry = handler.execute(1).await.unwrap();
    assert_eq!(0, retry.unconfirmed_challenges_deleted);
    assert_eq!(1, retry.webhook_receipts_deleted);
}

/// Enqueues the confirmation email of `challenge` and moves its delivery to `status`.
async fn seed_confirmation_email(pool: &sqlx::PgPool, challenge: Uuid, status: &str) {
    let id = NewsletterConfirmationId::try_from(challenge).unwrap();
    let mut tx = SqlxUnitOfWork::new(pool.clone()).begin().await.unwrap();
    let message = SqlxExternalEmailOutboxFactory::new()
        .in_transaction(&mut tx)
        .enqueue(ExternalEmailRequest {
            recipient: ExternalEmailRecipient::try_from("reader@example.test").unwrap(),
            language: Language::En,
            content: ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                confirmation_id: id,
            }),
            origin: ExternalEmailOrigin::NewsletterConfirmation(id),
        })
        .await
        .unwrap()
        .external_email_message_id();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE notification_deliveries SET status = $2, \
         provider_message_id = CASE WHEN $2 = 'DELIVERED' THEN 'sent' END, \
         delivered_at = CASE WHEN $2 = 'DELIVERED' THEN now() END, \
         lease_token = CASE WHEN $2 = 'PROCESSING' THEN gen_random_uuid() END, \
         lease_expires_at = CASE WHEN $2 = 'PROCESSING' THEN now() + interval '5 minutes' END \
         WHERE external_email_message_id = $1",
    )
    .bind(message.into_uuid())
    .bind(status)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("move delivery to {status}: {error}"));
}

async fn confirmation_emails(pool: &sqlx::PgPool, challenge: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM external_email_messages \
         WHERE origin_type = 'NEWSLETTER_CONFIRMATION' AND origin_id = $1",
    )
    .bind(challenge)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], exclusive = true)]
async fn should_erase_finished_confirmation_emails_with_their_challenges_and_keep_those_in_flight()
{
    let pool = get_postgres_client().await;
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    let delivered = seed_challenge(&pool, now - Duration::days(2), None, None).await;
    let failed = seed_challenge(&pool, now - Duration::days(2), None, None).await;
    let sending = seed_challenge(&pool, now - Duration::days(2), None, None).await;
    seed_confirmation_email(&pool, delivered, "DELIVERED").await;
    seed_confirmation_email(&pool, failed, "FAILED").await;
    seed_confirmation_email(&pool, sending, "PROCESSING").await;
    let handler = CleanupConsentWorkflowHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxNewsletterConfirmationChallengesRepository::new(),
        SqlxExternalEmailOutboxFactory::new(),
        SqlxConsentWorkflowCleanup::new(),
        FixedClock(now),
    );

    let counts = handler.execute(10).await.unwrap();

    assert_eq!(2, counts.unconfirmed_challenges_deleted);
    for erased in [delivered, failed] {
        assert!(
            !exists(
                &pool,
                "newsletter_subscription_confirmations",
                "confirmation_id",
                erased
            )
            .await
        );
        assert_eq!(0, confirmation_emails(&pool, erased).await);
    }
    assert!(
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            sending
        )
        .await
    );
    assert_eq!(1, confirmation_emails(&pool, sending).await);
}

/// A delivery can stay pending until an operator redrives its job from custody; the challenge
/// it keeps must not hold back the challenges after it, confirmed or not.
#[aura_integration_test(services = [BUSINESS_SCHEMA], exclusive = true)]
async fn should_defer_a_challenge_whose_email_is_stuck_so_later_challenges_are_still_deleted() {
    let pool = get_postgres_client().await;
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    let db = &pool;
    let confirmed = |days| async move {
        // An unfinished intent, which no cleanup target removes.
        let intent = seed_intent(
            db,
            "BLOCKED",
            "AURA_DOUBLE_OPT_IN",
            true,
            now - Duration::days(days),
            Some(now - Duration::days(days)),
        )
        .await;
        seed_challenge(
            db,
            now - Duration::days(days + 1),
            Some(now - Duration::days(days)),
            Some(intent),
        )
        .await
    };
    // Older than any challenge another test leaves behind, so each batch of one takes these.
    let stuck = [
        seed_challenge(&pool, now - Duration::days(40), None, None).await,
        confirmed(40).await,
    ];
    let later = [
        seed_challenge(&pool, now - Duration::days(30), None, None).await,
        confirmed(30).await,
    ];
    for challenge in stuck {
        seed_confirmation_email(&pool, challenge, "PENDING").await;
    }
    let deleted = |now| async move {
        let counts = CleanupConsentWorkflowHandler::new(
            SqlxUnitOfWork::new(db.clone()),
            SqlxNewsletterConfirmationChallengesRepository::new(),
            SqlxExternalEmailOutboxFactory::new(),
            SqlxConsentWorkflowCleanup::new(),
            FixedClock(now),
        )
        .execute(1)
        .await
        .unwrap();
        (
            counts.unconfirmed_challenges_deleted,
            counts.confirmed_challenges_deleted,
        )
    };
    let challenge_exists = |id| {
        exists(
            &pool,
            "newsletter_subscription_confirmations",
            "confirmation_id",
            id,
        )
    };

    assert_eq!((0, 0), deleted(now).await);
    assert_eq!((1, 1), deleted(now).await);

    for challenge in later {
        assert!(!challenge_exists(challenge).await);
    }
    for challenge in stuck {
        assert!(challenge_exists(challenge).await);
        assert_eq!(1, confirmation_emails(&pool, challenge).await);
        sqlx::query(
            "UPDATE notification_deliveries SET status = 'FAILED' \
             WHERE external_email_message_id = \
             (SELECT external_email_message_id FROM external_email_messages WHERE origin_id = $1)",
        )
        .bind(challenge)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(
        (1, 1),
        deleted(now + Duration::days(1) + Duration::seconds(1)).await
    );
    for challenge in stuck {
        assert!(!challenge_exists(challenge).await);
        assert_eq!(0, confirmation_emails(&pool, challenge).await);
    }
}
