//! A decision, its removal and its email commit or roll back together
//! (`docs/content-notices.md`, States and Decision email).

mod support;

use application::transaction::{Transaction, UnitOfWork};
use application::{
    error::static_error,
    operation_context::{CorrelationId, OperationContext, Principal, RequestId},
};
use content_notice_core::{
    additional_url::AdditionalUrls,
    content_notice_decision::ContentNoticeRemovalEffect,
    content_notice_id::ContentNoticeId,
    content_notice_state::ContentNoticeState,
    good_faith_statement_version::GoodFaithStatementVersion,
    reason_category::ReasonCategory,
    rejection_reason::RejectionReason,
    submitter::{Submitter, SubmitterEmail, SubmitterName},
    submitter_role::SubmitterRole,
};
use content_notice_postgres::{
    SqlxContentNoticeDetailsReaderFactory, SqlxContentNoticeRepositoryFactory,
    SqlxContentNoticeSubmissionHistoryFactory, SqlxContentNoticeTargetReaderFactory,
};
use content_notice_service::{
    ports::{
        ContentNoticeClock, ContentNoticeDetailsReader, ContentNoticeDetailsReaderFactory,
        ContentNoticeStorageVersion,
    },
    target_removal::ContentNoticeTargetRemovals,
    use_cases::commands::{
        decide_content_notice::{
            ContentNoticeVerdict, DecideContentNoticeCommand, DecideContentNoticeError,
            DecideContentNoticeHandler, DecideContentNoticeResult, DecideContentNoticeUseCase,
        },
        submit_content_notice::{
            ContentNoticeTargetReference, SubmitContentNoticeCommand, SubmitContentNoticeHandler,
            SubmitContentNoticeResult, SubmitContentNoticeUseCase,
        },
    },
    use_cases::queries::get_admin_content_notice::{
        AdminContentNoticeDetails, ContentNoticeEmailStatus, ContentNoticeRemovalStatus,
    },
};
use listing_source_core::{ListingSourceId, ListingSourceLifecycle};
use listing_source_postgres::SqlxListingSourceRepositoryFactory;
use localization::Language;
use notification_core::external_email::ExternalEmailOrigin;
use notification_postgres::SqlxExternalEmailOutboxFactory;
use notification_service::ports::external_email_outbox::{
    ExternalEmailEnqueueOutcome, ExternalEmailErasure, ExternalEmailOutbox,
    ExternalEmailOutboxError, ExternalEmailOutboxFactory, ExternalEmailRequest,
};
use platform_postgres::{SqlxTransaction, SqlxUnitOfWork};
use product_listing_core::{
    listing_lifecycle::ListingLifecycle, product_listing_id::ProductListingId,
};
use product_listing_postgres::{
    SqlxListingSourceListingJobsFactory, SqlxProductListingEventAppenderFactory,
    SqlxProductListingRepositoryFactory,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{seed_listing_source, seed_product_listing};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{OffsetDateTime, macros::datetime};
use user_core::user_id::UserId;
use user_postgres::SqlxUserAdminReaderFactory;

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

/// Finer than PostgreSQL stores, so the tests prove that results and emails carry the stored time.
const NOW: OffsetDateTime = datetime!(2026-12-16 09:15:00.000000789 UTC);
const STORED_NOW: OffsetDateTime = datetime!(2026-12-16 09:15:00 UTC);

struct FixedClock;

impl ContentNoticeClock for FixedClock {
    fn now_utc(&self) -> OffsetDateTime {
        NOW
    }
}

fn decide<O>(pool: &PgPool, emails: O) -> impl DecideContentNoticeUseCase
where
    O: ExternalEmailOutboxFactory<SqlxTransaction> + 'static,
{
    DecideContentNoticeHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxContentNoticeRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
        ContentNoticeTargetRemovals::new(
            SqlxListingSourceRepositoryFactory::new(),
            SqlxListingSourceListingJobsFactory::new(),
            SqlxProductListingRepositoryFactory::new(),
            SqlxProductListingEventAppenderFactory::new(),
        ),
        emails,
        FixedClock,
    )
}

fn context(principal: Principal) -> OperationContext {
    OperationContext {
        principal,
        request_id: RequestId::new("request"),
        correlation_id: CorrelationId::new("correlation"),
    }
}

async fn seed_admin(pool: &PgPool) -> UserId {
    let user_id = UserId::new();
    sqlx::query("INSERT INTO users (user_id, email, tier, role) VALUES ($1, $2, 'FREE', 'ADMIN')")
        .bind(user_id.into_uuid())
        .bind(format!("{}@admin.test", user_id.as_uuid().simple()))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert admin: {error}"));
    user_id
}

/// Submits a notice through the submission use case, as the public endpoint does.
async fn submit(
    pool: &PgPool,
    target: ContentNoticeTargetReference,
    email: Option<&str>,
) -> ContentNoticeId {
    let result = SubmitContentNoticeHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxContentNoticeTargetReaderFactory::new(),
        SqlxContentNoticeRepositoryFactory::new(),
        SqlxContentNoticeSubmissionHistoryFactory::new(),
        SqlxExternalEmailOutboxFactory::new(),
        FixedClock,
    )
    .execute(
        &context(Principal::Anonymous),
        SubmitContentNoticeCommand {
            target,
            submitter_role: SubmitterRole::RightsHolder,
            reason_category: ReasonCategory::RightsInfringement,
            explanation: Some("Mein Foto".try_into().unwrap()),
            additional_urls: AdditionalUrls::default(),
            submitter: Submitter {
                name: Some(SubmitterName::try_from("Erika Mustermann").unwrap()),
                email: email.map(|email| SubmitterEmail::try_from(email).unwrap()),
                language: Language::It,
            },
            good_faith_statement_version: GoodFaithStatementVersion::GoodFaithV1,
        },
    )
    .await
    .unwrap_or_else(|error| panic!("submit notice: {error}"));
    match result {
        SubmitContentNoticeResult::Stored { content_notice_id } => content_notice_id,
        SubmitContentNoticeResult::Duplicate => panic!("the notice is new"),
    }
}

async fn source_notice(pool: &PgPool) -> (ListingSourceId, ContentNoticeId) {
    let source = seed_listing_source(pool, "Antik Shop", None, None).await;
    let notice = submit(
        pool,
        ContentNoticeTargetReference::ListingSource {
            listing_source_id: source,
        },
        Some("erika@example.test"),
    )
    .await;
    (source, notice)
}

fn command(notice: ContentNoticeId, verdict: ContentNoticeVerdict) -> DecideContentNoticeCommand {
    DecideContentNoticeCommand {
        content_notice_id: notice,
        expected_version: ContentNoticeStorageVersion::INITIAL,
        verdict,
    }
}

fn reject() -> ContentNoticeVerdict {
    ContentNoticeVerdict::Reject {
        reason: RejectionReason::try_from("Das Foto ist gemeinfrei.\nDas Angebot bleibt.").unwrap(),
    }
}

/// The notice's stored decision columns.
async fn stored_decision(pool: &PgPool, notice: ContentNoticeId) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('state', business_state, 'decided_at', decided_at,
             'decided_by', decided_by, 'effect', decision_effect, 'reason', rejection_reason,
             'updated', updated, 'version', version)
         FROM content_notices WHERE content_notice_id = $1",
    )
    .bind(notice.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The source's lifecycle with its withdrawal record and whether its listing job is scheduled.
async fn stored_source(pool: &PgPool, source: ListingSourceId) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('lifecycle', s.lifecycle, 'reason', s.withdrawal_reason,
             'notice', s.withdrawal_content_notice_id, 'withdrawn_by', s.withdrawn_by,
             'job', j.listing_source_id IS NOT NULL)
         FROM listing_sources s
         LEFT JOIN listing_source_listing_jobs j USING (listing_source_id)
         WHERE s.listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The decision emails of `notice`, without its receipt.
async fn decision_emails(pool: &PgPool, notice: ContentNoticeId) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('recipient_email', m.recipient_email, 'language', m.language,
             'template', m.template, 'payload', m.payload, 'status', d.status)
         FROM external_email_messages m
         JOIN notification_deliveries d USING (external_email_message_id)
         WHERE m.origin_type = 'CONTENT_NOTICE' AND m.origin_id = $1
             AND m.template <> 'CONTENT_NOTICE_RECEIPT'
         ORDER BY m.created",
    )
    .bind(notice.into_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_withdraw_the_source_record_the_approval_and_enqueue_its_email_in_one_commit() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;

    let result = decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap();

    assert_eq!(ContentNoticeState::Approved, result.state);
    assert_eq!(ContentNoticeStorageVersion::INITIAL.next(), result.version);
    assert_eq!(STORED_NOW, result.decision.decided_at);
    assert_eq!(
        json!({
            "state": "APPROVED", "decided_at": "2026-12-16T09:15:00+00:00",
            "decided_by": admin.into_uuid(), "effect": "REMOVED", "reason": null,
            "updated": "2026-12-16T09:15:00+00:00", "version": 2,
        }),
        stored_decision(&pool, notice).await
    );
    assert_eq!(
        json!({
            "lifecycle": "WITHDRAWN", "reason": "CONTENT_NOTICE", "notice": notice.into_uuid(),
            "withdrawn_by": admin.into_uuid(), "job": true,
        }),
        stored_source(&pool, source).await
    );
    assert_eq!(
        vec![json!({
            "recipient_email": "erika@example.test", "language": "it",
            "template": "CONTENT_NOTICE_APPROVED", "status": "PENDING",
            "payload": {
                "content_notice_id": notice.into_uuid(),
                "decided_at": "2026-12-16T09:15:00Z",
                "provider_name": "Antik Shop",
                "target_type": "LISTING_SOURCE",
                "listing_title": null,
            },
        })],
        decision_emails(&pool, notice).await
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_roll_the_withdrawal_and_the_decision_back_when_the_email_fails() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;
    let before = (
        stored_decision(&pool, notice).await,
        stored_source(&pool, source).await,
    );

    let result = decide(
        &pool,
        FailingAfterEnqueue(SqlxExternalEmailOutboxFactory::new()),
    )
    .execute(
        &context(Principal::User(admin)),
        command(notice, ContentNoticeVerdict::Approve),
    )
    .await;

    assert!(matches!(
        result,
        Err(DecideContentNoticeError::TemporarilyUnavailable { .. })
    ));
    assert_eq!(
        before,
        (
            stored_decision(&pool, notice).await,
            stored_source(&pool, source).await
        )
    );
    assert_eq!(json!("ACTIVE"), before.1["lifecycle"]);
    assert!(decision_emails(&pool, notice).await.is_empty());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_a_rejection_with_its_reason_and_leave_the_target_alone() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;
    let source_before = stored_source(&pool, source).await;

    decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(&context(Principal::User(admin)), command(notice, reject()))
        .await
        .unwrap();

    let stored = stored_decision(&pool, notice).await;
    assert_eq!(json!("REJECTED"), stored["state"]);
    assert_eq!(
        json!("Das Foto ist gemeinfrei.\nDas Angebot bleibt."),
        stored["reason"]
    );
    assert_eq!(json!(null), stored["effect"]);
    assert_eq!(source_before, stored_source(&pool, source).await);
    let emails = decision_emails(&pool, notice).await;
    assert_eq!(1, emails.len());
    assert_eq!(json!("CONTENT_NOTICE_REJECTED"), emails[0]["template"]);
    assert_eq!(
        json!("Das Foto ist gemeinfrei.\nDas Angebot bleibt."),
        emails[0]["payload"]["rejection_reason"]
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_an_earlier_withdrawal_and_record_that_the_source_was_already_removed() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;
    let earlier_admin = UserId::new();
    sqlx::query(
        "UPDATE listing_sources SET lifecycle = 'WITHDRAWN', withdrawal_reason = 'ADMIN',
             withdrawn_at = now(), withdrawn_by = $2, version = version + 1
         WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .bind(earlier_admin.into_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap();

    assert_eq!(
        json!("ALREADY_REMOVED"),
        stored_decision(&pool, notice).await["effect"]
    );
    assert_effect(&result, ContentNoticeRemovalEffect::AlreadyRemoved);
    assert_eq!(
        json!({
            "lifecycle": "WITHDRAWN", "reason": "ADMIN", "notice": null,
            "withdrawn_by": earlier_admin.into_uuid(), "job": false,
        }),
        stored_source(&pool, source).await
    );
    assert_eq!(1, decision_emails(&pool, notice).await.len());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_the_approval_without_an_effect_when_the_source_no_longer_exists() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;
    sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
        .bind(source.into_uuid())
        .execute(&pool)
        .await
        .unwrap();

    let result = decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap();

    assert_effect(&result, ContentNoticeRemovalEffect::TargetNotFound);
    assert_eq!(
        json!("TARGET_NOT_FOUND"),
        stored_decision(&pool, notice).await["effect"]
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_take_the_listing_down_and_name_it_in_the_email() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let source = seed_listing_source(&pool, "Antik Shop", None, None).await;
    let listing = seed_product_listing(
        &pool,
        source,
        ListingLifecycle::Active,
        Some("Jugendstil-Vase"),
    )
    .await;
    let notice = submit(
        &pool,
        ContentNoticeTargetReference::ProductListing {
            product_listing_id: listing,
        },
        Some("erika@example.test"),
    )
    .await;

    let result = decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap();

    assert_effect(&result, ContentNoticeRemovalEffect::Removed);
    let takedown: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('lifecycle', lifecycle, 'reason', takedown_reason,
             'notice', takedown_content_notice_id, 'by', taken_down_by)
         FROM product_listings WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        json!({
            "lifecycle": "WITHDRAWN", "reason": "CONTENT_NOTICE", "notice": notice.into_uuid(),
            "by": admin.into_uuid(),
        }),
        takedown
    );
    let emails = decision_emails(&pool, notice).await;
    assert_eq!(1, emails.len());
    assert_eq!(
        json!("PRODUCT_LISTING"),
        emails[0]["payload"]["target_type"]
    );
    assert_eq!(
        json!("Jugendstil-Vase"),
        emails[0]["payload"]["listing_title"]
    );
}

/// A notice about an active listing of a new source.
async fn listing_notice(pool: &PgPool) -> (ProductListingId, ContentNoticeId) {
    let source = seed_listing_source(pool, "Antik Shop", None, None).await;
    let listing = seed_product_listing(
        pool,
        source,
        ListingLifecycle::Active,
        Some("Jugendstil-Vase"),
    )
    .await;
    let notice = submit(
        pool,
        ContentNoticeTargetReference::ProductListing {
            product_listing_id: listing,
        },
        Some("erika@example.test"),
    )
    .await;
    (listing, notice)
}

/// The listing's lifecycle with its takedown record.
async fn stored_listing(pool: &PgPool, listing: ProductListingId) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('lifecycle', lifecycle, 'reason', takedown_reason,
             'notice', takedown_content_notice_id, 'by', taken_down_by, 'version', version)
         FROM product_listings WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn approve(
    pool: &PgPool,
    admin: UserId,
    notice: ContentNoticeId,
) -> DecideContentNoticeResult {
    decide(pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap()
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_an_earlier_takedown_and_record_that_the_listing_was_already_removed() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (listing, notice) = listing_notice(&pool).await;
    let earlier_admin = UserId::new();
    sqlx::query(
        "UPDATE product_listings SET lifecycle = 'WITHDRAWN', takedown_reason = 'ADMIN',
             taken_down_at = now(), taken_down_by = $2, version = version + 1
         WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .bind(earlier_admin.into_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let before = stored_listing(&pool, listing).await;

    let result = approve(&pool, admin, notice).await;

    assert_effect(&result, ContentNoticeRemovalEffect::AlreadyRemoved);
    assert_eq!(
        json!("ALREADY_REMOVED"),
        stored_decision(&pool, notice).await["effect"]
    );
    assert_eq!(
        before,
        stored_listing(&pool, listing).await,
        "the earlier takedown stays as it was"
    );
    assert_eq!(
        Some(ContentNoticeRemovalStatus {
            in_force: false,
            listing_job: None,
        }),
        details(&pool, notice).await.removal
    );
    assert_eq!(1, decision_emails(&pool, notice).await.len());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_the_approval_without_an_effect_when_the_listing_no_longer_exists() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (listing, notice) = listing_notice(&pool).await;
    sqlx::query("DELETE FROM product_listings WHERE product_listing_id = $1")
        .bind(listing.into_uuid())
        .execute(&pool)
        .await
        .unwrap();

    let result = approve(&pool, admin, notice).await;

    assert_effect(&result, ContentNoticeRemovalEffect::TargetNotFound);
    assert_eq!(
        json!("TARGET_NOT_FOUND"),
        stored_decision(&pool, notice).await["effect"]
    );
    assert_eq!(1, decision_emails(&pool, notice).await.len());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_take_down_a_listing_its_provider_withdrew_and_show_the_takedown_in_force() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (listing, notice) = listing_notice(&pool).await;
    sqlx::query(
        "UPDATE product_listings SET lifecycle = 'WITHDRAWN', version = version + 1
         WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = approve(&pool, admin, notice).await;

    assert_effect(&result, ContentNoticeRemovalEffect::Removed);
    let stored = stored_listing(&pool, listing).await;
    assert_eq!(
        json!({
            "lifecycle": "WITHDRAWN", "reason": "CONTENT_NOTICE", "notice": notice.into_uuid(),
            "by": admin.into_uuid(),
        }),
        json!({
            "lifecycle": stored["lifecycle"], "reason": stored["reason"],
            "notice": stored["notice"], "by": stored["by"],
        }),
        "a withdrawn listing keeps its lifecycle and gains the takedown"
    );
    assert_eq!(
        Some(ContentNoticeRemovalStatus {
            in_force: true,
            listing_job: None,
        }),
        details(&pool, notice).await.removal
    );

    sqlx::query(
        "UPDATE product_listings SET takedown_reason = NULL, takedown_content_notice_id = NULL,
             taken_down_at = NULL, taken_down_by = NULL
         WHERE product_listing_id = $1",
    )
    .bind(listing.into_uuid())
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        Some(false),
        details(&pool, notice)
            .await
            .removal
            .map(|removal| removal.in_force),
        "a lifted takedown is no longer in force"
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_let_only_one_of_two_concurrent_decisions_commit() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (_, notice) = source_notice(&pool).await;
    let approve = decide(&pool, SqlxExternalEmailOutboxFactory::new());
    let reject_handler = decide(&pool, SqlxExternalEmailOutboxFactory::new());
    let approve_context = context(Principal::User(admin));
    let reject_context = context(Principal::User(admin));
    // Both decisions start while the notice's row is locked, so they overlap for certain.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM content_notices WHERE content_notice_id = $1 FOR UPDATE")
        .bind(notice.into_uuid())
        .execute(&mut *holder)
        .await
        .unwrap();
    let release = async {
        wait_for_lock_waiters(&pool, 2).await;
        holder.rollback().await.unwrap();
    };

    let ((approved, rejected), ()) = tokio::join!(
        async {
            tokio::join!(
                approve.execute(
                    &approve_context,
                    command(notice, ContentNoticeVerdict::Approve)
                ),
                reject_handler.execute(&reject_context, command(notice, reject())),
            )
        },
        release,
    );

    let outcomes = [approved.is_ok(), rejected.is_ok()];
    assert_eq!(1, outcomes.iter().filter(|ok| **ok).count(), "{outcomes:?}");
    for result in [approved, rejected] {
        if let Err(error) = result {
            assert!(
                matches!(error, DecideContentNoticeError::AlreadyDecided),
                "the loser waits for the winner and sees a decided notice: {error:?}"
            );
        }
    }
    assert_eq!(1, decision_emails(&pool, notice).await.len());
}

/// Waits until `count` sessions of this database wait for a lock.
async fn wait_for_lock_waiters(pool: &PgPool, count: i64) {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{count} decisions never waited for the notice's lock");
}

async fn details(pool: &PgPool, notice: ContentNoticeId) -> AdminContentNoticeDetails {
    let mut tx = SqlxUnitOfWork::new(pool.clone()).begin().await.unwrap();
    let details = SqlxContentNoticeDetailsReaderFactory::new()
        .in_transaction(&mut tx)
        .find_by_id(notice)
        .await
        .unwrap()
        .expect("stored notice");
    tx.commit().await.unwrap();
    details
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_show_the_approval_with_its_removal_in_force_until_the_source_is_reinstated() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (source, notice) = source_notice(&pool).await;
    decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(
            &context(Principal::User(admin)),
            command(notice, ContentNoticeVerdict::Approve),
        )
        .await
        .unwrap();

    let approved = details(&pool, notice).await;

    assert_eq!(ContentNoticeState::Approved, approved.notice.state);
    assert_eq!(
        Some(admin),
        approved.notice.decision.as_ref().map(|d| d.decided_by)
    );
    assert_eq!(STORED_NOW, approved.updated);
    let removal = approved.removal.expect("an approval has a removal status");
    assert!(removal.in_force);
    let job = removal
        .listing_job
        .expect("the withdrawal scheduled its job");
    assert_eq!(
        (None, 0, 0, None),
        (job.total, job.processed, job.changed, job.completed)
    );
    assert_eq!(
        Some(ContentNoticeEmailStatus::Pending),
        approved.decision_email.map(|email| email.status)
    );
    assert_eq!(
        Some(ContentNoticeEmailStatus::Pending),
        approved.receipt.map(|email| email.status),
        "the receipt stays its own delivery"
    );
    assert_eq!(
        Some(ListingSourceLifecycle::Withdrawn),
        approved
            .current_target
            .listing_source
            .map(|source| source.lifecycle)
    );

    sqlx::query(
        "UPDATE listing_sources SET lifecycle = 'ACTIVE', withdrawal_reason = NULL,
             withdrawal_content_notice_id = NULL, withdrawn_at = NULL, withdrawn_by = NULL
         WHERE listing_source_id = $1",
    )
    .bind(source.into_uuid())
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        Some(ContentNoticeRemovalStatus {
            in_force: false,
            listing_job: None,
        }),
        details(&pool, notice).await.removal
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_show_a_rejection_with_its_reason_and_no_removal() {
    let pool = get_postgres_client().await;
    let admin = seed_admin(&pool).await;
    let (_, notice) = source_notice(&pool).await;
    decide(&pool, SqlxExternalEmailOutboxFactory::new())
        .execute(&context(Principal::User(admin)), command(notice, reject()))
        .await
        .unwrap();

    let rejected = details(&pool, notice).await;

    assert_eq!(ContentNoticeState::Rejected, rejected.notice.state);
    assert_eq!(None, rejected.removal);
    assert!(matches!(
        rejected.notice.decision.map(|decision| decision.outcome),
        Some(content_notice_core::content_notice_decision::ContentNoticeDecisionOutcome::Rejected { reason })
            if reason.as_str() == "Das Foto ist gemeinfrei.\nDas Angebot bleibt."
    ));
    assert_eq!(
        Some(ContentNoticeEmailStatus::Pending),
        rejected.decision_email.map(|email| email.status)
    );
}

fn assert_effect(result: &DecideContentNoticeResult, effect: ContentNoticeRemovalEffect) {
    assert_eq!(
        content_notice_core::content_notice_decision::ContentNoticeDecisionOutcome::Approved {
            effect
        },
        result.decision.outcome
    );
}

struct FailingAfterEnqueue(SqlxExternalEmailOutboxFactory);

struct FailingOutbox<O>(O);

impl ExternalEmailOutboxFactory<SqlxTransaction> for FailingAfterEnqueue {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ExternalEmailOutbox + 'tx {
        FailingOutbox(self.0.in_transaction(tx))
    }
}

#[async_trait::async_trait]
impl<O: ExternalEmailOutbox> ExternalEmailOutbox for FailingOutbox<O> {
    async fn enqueue(
        &mut self,
        request: ExternalEmailRequest,
    ) -> Result<ExternalEmailEnqueueOutcome, ExternalEmailOutboxError> {
        self.0.enqueue(request).await?;
        Err(ExternalEmailOutboxError::OperationFailed {
            source: static_error("enqueue failed after the insert"),
        })
    }

    async fn erase_origin(
        &mut self,
        origin: ExternalEmailOrigin,
    ) -> Result<ExternalEmailErasure, ExternalEmailOutboxError> {
        self.0.erase_origin(origin).await
    }
}
