use std::num::NonZeroU16;

use localization::Language;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Date, Duration};
use user_core::{
    marketing_consent_sync_intent_id::MarketingConsentSyncIntentId, tier::UserTier, user_id::UserId,
};
use user_postgres::{SqlxMarketingLifecyclePushLedger, SqlxMarketingLifecycleSnapshotReader};
use user_service::ports::{
    LifecycleEngagement, MarketingLifecycleContact, MarketingLifecyclePushLedger,
    MarketingLifecycleSnapshot, MarketingLifecycleSnapshotReader,
};
use uuid::Uuid;

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

fn limit(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).unwrap()
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_read_counts_of_consenting_users_whose_latest_grant_was_applied() {
    let pool = get_postgres_client().await;
    let listing_source = seed_listing_source(&pool).await;
    let counted = seed_user(&pool, true, Some("de"), "PRO").await;
    let grant = seed_intent(&pool, counted, true, "APPLIED", Some("contact-counted")).await;
    let alerts = seed_filter(&pool, counted, "ACTIVE", true).await;
    seed_filter(&pool, counted, "ACTIVE", false).await;
    let inactive = seed_filter(&pool, counted, "INACTIVE_BY_USER", true).await;
    for (filter, feedback) in [
        (alerts, Some(true)),
        (alerts, Some(false)),
        (alerts, None),
        (inactive, Some(true)),
    ] {
        let (listing, event) = seed_listing(&pool, listing_source).await;
        seed_match(&pool, counted, filter, listing, event, feedback).await;
    }
    for state in ["ACTIVE", "ACTIVE", "INACTIVE_BY_USER"] {
        let (listing, _) = seed_listing(&pool, listing_source).await;
        seed_watchlist_entry(&pool, counted, listing, state).await;
    }
    let without_language = seed_user(&pool, true, None, "FREE").await;
    seed_intent(
        &pool,
        without_language,
        true,
        "APPLIED",
        Some("contact-plain"),
    )
    .await;
    let pending = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, pending, true, "APPLIED", Some("contact-old")).await;
    seed_intent(&pool, pending, true, "PENDING", None).await;
    let revoked = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, revoked, true, "APPLIED", Some("contact-revoked")).await;
    seed_intent(&pool, revoked, false, "APPLIED", Some("contact-revoked")).await;
    let blocked = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, blocked, true, "BLOCKED", None).await;
    let withdrawn = seed_user(&pool, false, None, "FREE").await;
    seed_intent(&pool, withdrawn, true, "APPLIED", Some("contact-withdrawn")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());

    let snapshots = reader.eligible_after(None, limit(10)).await.unwrap();

    let mut expected = vec![counted, without_language];
    expected.sort();
    assert_eq!(
        expected,
        snapshots
            .iter()
            .map(|snapshot| snapshot.target.user_id)
            .collect::<Vec<_>>()
    );
    let snapshot = find(&snapshots, counted);
    assert_eq!(
        Some("contact-counted"),
        snapshot.target.contact_id.as_deref()
    );
    assert_eq!(email(counted), snapshot.target.email.to_string());
    assert!(snapshot.grant_applied_at.is_some());
    assert_eq!(Some(Language::De), snapshot.language);
    assert_eq!(UserTier::Pro, snapshot.tier);
    assert_eq!(
        (1, 3, 2),
        (
            snapshot.search_alert_count,
            snapshot.rated_match_count,
            snapshot.watchlist_count
        )
    );
    assert_eq!(None, snapshot.last_push);
    let plain = find(&snapshots, without_language);
    assert_eq!(None, plain.language);
    assert_eq!(
        (0, 0, 0),
        (
            plain.search_alert_count,
            plain.rated_match_count,
            plain.watchlist_count
        )
    );

    assert_eq!(
        Some(counted),
        reader
            .eligible_by_grant(grant)
            .await
            .unwrap()
            .map(|snapshot| snapshot.target.user_id)
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_page_eligible_users_in_user_id_order() {
    let pool = get_postgres_client().await;
    let mut users = Vec::new();
    for index in 0..3 {
        let user = seed_user(&pool, true, None, "FREE").await;
        seed_intent(
            &pool,
            user,
            true,
            "APPLIED",
            Some(&format!("contact-{index}")),
        )
        .await;
        users.push(user);
    }
    users.sort();
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());

    let first = reader.eligible_after(None, limit(2)).await.unwrap();
    let rest = reader
        .eligible_after(Some(first[1].target.user_id), limit(2))
        .await
        .unwrap();

    assert_eq!(
        users,
        first
            .iter()
            .chain(&rest)
            .map(|snapshot| snapshot.target.user_id)
            .collect::<Vec<_>>()
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_find_a_grant_only_while_it_is_the_users_latest_applied_intent() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    let older = seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let latest = seed_intent(&pool, user, true, "APPLIED", Some("contact-2")).await;
    let other = seed_user(&pool, true, None, "FREE").await;
    let pending = seed_intent(&pool, other, true, "PENDING", None).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());

    let found = reader.eligible_by_grant(latest).await.unwrap();

    assert_eq!(
        Some("contact-2"),
        found
            .as_ref()
            .and_then(|snapshot| snapshot.target.contact_id.as_deref())
    );
    assert_eq!(None, reader.eligible_by_grant(older).await.unwrap());
    assert_eq!(None, reader.eligible_by_grant(pending).await.unwrap());
    assert_eq!(
        None,
        reader
            .eligible_by_grant(MarketingConsentSyncIntentId::new())
            .await
            .unwrap()
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_report_a_recorded_push_until_the_snapshot_changes() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, Some("ja"), "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let snapshot = only(reader.eligible_after(None, limit(10)).await.unwrap());

    ledger
        .record(&recorded_contact(&snapshot), &snapshot.properties())
        .await
        .unwrap();
    let recorded = only(reader.eligible_after(None, limit(10)).await.unwrap());
    set_tier(&pool, user, "PRO").await;
    let changed = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert!(!snapshot.is_pushed());
    assert!(recorded.is_pushed());
    assert!(!changed.is_pushed());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_list_the_pushes_of_users_without_consent_until_forgotten() {
    let pool = get_postgres_client().await;
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let mut pushed = Vec::new();
    for _ in 0..3 {
        let user = seed_user(&pool, true, None, "FREE").await;
        seed_intent(
            &pool,
            user,
            true,
            "APPLIED",
            Some(&format!("contact-{user}")),
        )
        .await;
        pushed.push(user);
    }
    for snapshot in reader.eligible_after(None, limit(10)).await.unwrap() {
        ledger
            .record(&recorded_contact(&snapshot), &snapshot.properties())
            .await
            .unwrap();
    }
    let (consenting, withdrawing, deleted) = (pushed[0], pushed[1], pushed[2]);
    set_consent(&pool, withdrawing, false).await;
    delete_user(&pool, deleted).await;

    let withdrawals = reader.withdrawn_after(None, limit(10)).await.unwrap();

    let mut expected = vec![withdrawing, deleted];
    expected.sort();
    assert_eq!(
        expected,
        withdrawals
            .iter()
            .map(|withdrawal| withdrawal.contact.user_id)
            .collect::<Vec<_>>()
    );
    let deleted_record = withdrawals
        .iter()
        .find(|withdrawal| withdrawal.contact.user_id == deleted)
        .unwrap();
    assert_eq!(email(deleted), deleted_record.contact.email.to_string());
    assert_eq!(
        format!("contact-{deleted}"),
        deleted_record.contact.contact_id
    );
    assert!(!expected.contains(&consenting));

    let mut stale = deleted_record.clone();
    stale.pushed_at -= time::Duration::seconds(1);
    ledger.forget(&stale).await.unwrap();
    assert_eq!(
        2,
        reader.withdrawn_after(None, limit(10)).await.unwrap().len()
    );
    for withdrawal in &withdrawals {
        ledger.forget(withdrawal).await.unwrap();
    }
    assert!(
        reader
            .withdrawn_after(None, limit(10))
            .await
            .unwrap()
            .is_empty()
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_keep_consenting_users_whose_grant_housekeeping_removed() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());

    let unrecorded = only(reader.eligible_after(None, limit(10)).await.unwrap());
    ledger
        .record(&recorded_contact(&unrecorded), &unrecorded.properties())
        .await
        .unwrap();
    let recorded = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert_eq!(user, unrecorded.target.user_id);
    assert_eq!(None, unrecorded.target.contact_id);
    assert_eq!(None, unrecorded.grant_applied_at);
    assert_eq!(
        Some("contact-confirmed"),
        recorded.target.contact_id.as_deref()
    );
    assert!(recorded.is_pushed());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_push_again_when_the_engagement_stage_changes_but_not_on_a_visit() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let unrecorded = only(reader.eligible_after(None, limit(10)).await.unwrap());
    ledger
        .record(&recorded_contact(&unrecorded), &unrecorded.properties())
        .await
        .unwrap();
    let today = unrecorded.observed_on;

    set_last_active_on(&pool, user, today - Duration::days(30)).await;
    let dormant = only(reader.eligible_after(None, limit(10)).await.unwrap());
    set_last_active_on(&pool, user, today).await;
    let visited = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert_eq!(None, unrecorded.last_active_on);
    assert!(unrecorded.activity_recorded_since <= today);
    assert_eq!(
        LifecycleEngagement::Active,
        unrecorded.properties().engagement
    );
    assert_eq!(
        LifecycleEngagement::Dormant,
        dormant.properties().engagement
    );
    assert!(!dormant.is_pushed());
    assert_eq!(Some(today), visited.last_active_on);
    assert!(visited.is_pushed());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_count_an_older_account_without_activity_from_the_recording_start() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    execute(
        &pool,
        sqlx::query("UPDATE users SET created = now() - interval '90 days' WHERE user_id = $1")
            .bind(user.into_uuid()),
    )
    .await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());

    let snapshot = only(reader.eligible_after(None, limit(10)).await.unwrap());

    // The isolated database was migrated during this test run.
    assert!(snapshot.observed_on - snapshot.activity_recorded_since <= Duration::days(1));
    assert_eq!(
        LifecycleEngagement::Active,
        snapshot.properties().engagement
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_push_again_when_the_record_predates_the_engagement_stage() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let snapshot = only(reader.eligible_after(None, limit(10)).await.unwrap());
    ledger
        .record(&recorded_contact(&snapshot), &snapshot.properties())
        .await
        .unwrap();

    execute(
        &pool,
        sqlx::query(
            "UPDATE marketing_lifecycle_property_pushes SET engagement = NULL WHERE user_id = $1",
        )
        .bind(user.into_uuid()),
    )
    .await;
    let legacy = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert_eq!(None, legacy.last_push);
    assert!(!legacy.is_pushed());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_push_again_after_a_newer_grant_or_a_stale_mark() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let push = |snapshot: MarketingLifecycleSnapshot| {
        let ledger = ledger.clone();
        async move {
            ledger
                .record(&recorded_contact(&snapshot), &snapshot.properties())
                .await
                .unwrap();
        }
    };
    push(only(reader.eligible_after(None, limit(10)).await.unwrap())).await;

    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let regranted = only(reader.eligible_after(None, limit(10)).await.unwrap());
    push(regranted.clone()).await;
    ledger.mark_stale(user).await.unwrap();
    let stale = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert!(!regranted.is_pushed());
    assert_eq!(None, stale.last_push);
    assert_eq!(Some("contact-1"), stale.target.contact_id.as_deref());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_leave_deferred_users_out_of_scheduled_pushes_until_pushed() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    let grant = seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());

    ledger.defer(user, time::Duration::hours(1)).await.unwrap();
    let deferred = reader.eligible_after(None, limit(10)).await.unwrap();
    let after_grant = reader.eligible_by_grant(grant).await.unwrap().unwrap();
    ledger
        .record(&recorded_contact(&after_grant), &after_grant.properties())
        .await
        .unwrap();
    let pushed = reader.eligible_after(None, limit(10)).await.unwrap();
    ledger
        .defer(user, time::Duration::seconds(-1))
        .await
        .unwrap();
    let elapsed = reader.eligible_after(None, limit(10)).await.unwrap();

    assert!(deferred.is_empty());
    assert_eq!(1, pushed.len());
    assert_eq!(1, elapsed.len());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_ignore_intents_of_earlier_consent_decisions() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "BLOCKED", None).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let blocked = reader.eligible_after(None, limit(10)).await.unwrap();

    // A later decision whose applied grant housekeeping removed.
    execute(
        &pool,
        sqlx::query("UPDATE users SET marketing_email_consent_revision = 2 WHERE user_id = $1")
            .bind(user.into_uuid()),
    )
    .await;
    let decided_again = only(reader.eligible_after(None, limit(10)).await.unwrap());

    assert!(blocked.is_empty());
    assert_eq!(user, decided_again.target.user_id);
    assert_eq!(None, decided_again.grant_applied_at);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_leave_a_deferred_clear_out_until_its_delay_passed() {
    let pool = get_postgres_client().await;
    let user = seed_user(&pool, true, None, "FREE").await;
    seed_intent(&pool, user, true, "APPLIED", Some("contact-1")).await;
    let reader = SqlxMarketingLifecycleSnapshotReader::new(pool.clone());
    let ledger = SqlxMarketingLifecyclePushLedger::new(pool.clone());
    let snapshot = only(reader.eligible_after(None, limit(10)).await.unwrap());
    ledger
        .record(&recorded_contact(&snapshot), &snapshot.properties())
        .await
        .unwrap();
    set_consent(&pool, user, false).await;
    let withdrawal = reader
        .withdrawn_after(None, limit(10))
        .await
        .unwrap()
        .remove(0);

    ledger
        .defer_clear(&withdrawal, time::Duration::hours(1))
        .await
        .unwrap();
    let deferred = reader.withdrawn_after(None, limit(10)).await.unwrap();
    ledger
        .defer_clear(&withdrawal, time::Duration::seconds(-1))
        .await
        .unwrap();
    let due = reader.withdrawn_after(None, limit(10)).await.unwrap();

    assert!(deferred.is_empty());
    assert_eq!(vec![withdrawal], due);
}

/// The contact a push wrote to: the target's recorded one, or the one Loops confirmed.
fn recorded_contact(snapshot: &MarketingLifecycleSnapshot) -> MarketingLifecycleContact {
    MarketingLifecycleContact {
        user_id: snapshot.target.user_id,
        email: snapshot.target.email.clone(),
        contact_id: snapshot
            .target
            .contact_id
            .clone()
            .unwrap_or_else(|| "contact-confirmed".to_owned()),
    }
}

fn find(snapshots: &[MarketingLifecycleSnapshot], user: UserId) -> &MarketingLifecycleSnapshot {
    snapshots
        .iter()
        .find(|snapshot| snapshot.target.user_id == user)
        .unwrap_or_else(|| panic!("no snapshot for {user}"))
}

fn only(mut snapshots: Vec<MarketingLifecycleSnapshot>) -> MarketingLifecycleSnapshot {
    assert_eq!(1, snapshots.len());
    snapshots.remove(0)
}

fn email(user: UserId) -> String {
    format!("{}@example.com", user.into_uuid().simple())
}

async fn execute(
    pool: &sqlx::PgPool,
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
) {
    if let Err(error) = query.execute(pool).await {
        panic!("failed to seed: {error}");
    }
}

async fn seed_user(
    pool: &sqlx::PgPool,
    consent: bool,
    language: Option<&str>,
    tier: &str,
) -> UserId {
    let user = UserId::new();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO users (user_id, email, tier, role, language, marketing_email_consent, marketing_email_consent_revision) VALUES ($1, $2, $3, 'USER', $4, $5, 1)",
        )
        .bind(user.into_uuid())
        .bind(email(user))
        .bind(tier)
        .bind(language)
        .bind(consent),
    )
    .await;
    user
}

async fn seed_intent(
    pool: &sqlx::PgPool,
    user: UserId,
    desired: bool,
    status: &str,
    contact_id: Option<&str>,
) -> MarketingConsentSyncIntentId {
    let intent = MarketingConsentSyncIntentId::new();
    let completed = status != "PENDING";
    execute(
        pool,
        sqlx::query(
            "INSERT INTO marketing_email_consent_sync_intents (intent_id, source_key, subject_type, source, user_id, email, recipient_key, desired, consent_revision, changed_at, status, completed_lease_token, completed_at, completion_status, provider_contact_id, not_after) VALUES ($1, $2, 'USER', CASE WHEN $3 THEN 'COGNITO_SIGNUP' ELSE 'USER_WITHDRAWAL' END, $4, $5, repeat('a', 64), $3, 1, now(), $6, CASE WHEN $7 THEN gen_random_uuid() END, CASE WHEN $7 THEN now() END, CASE WHEN $7 THEN $6 END, $8, CASE WHEN $3 THEN now() + interval '7 days' END)",
        )
        .bind(intent.into_uuid())
        .bind(format!("source-{intent}"))
        .bind(desired)
        .bind(user.into_uuid())
        .bind(email(user))
        .bind(status)
        .bind(completed)
        .bind(contact_id),
    )
    .await;
    intent
}

async fn seed_listing_source(pool: &sqlx::PgPool) -> Uuid {
    let party = Uuid::now_v7();
    execute(
        pool,
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Lifecycle party')")
            .bind(party)
            .bind(format!("party-{}", party.simple())),
    )
    .await;
    let listing_source = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, 'Lifecycle source', $3, 'DEALER')",
        )
        .bind(listing_source)
        .bind(format!("source-{}", listing_source.simple()))
        .bind(party),
    )
    .await;
    listing_source
}

async fn seed_listing(pool: &sqlx::PgPool, listing_source: Uuid) -> (Uuid, Uuid) {
    let (listing, event) = (Uuid::now_v7(), Uuid::now_v7());
    // One statement, so the deferred current-event key sees both rows.
    execute(
        pool,
        sqlx::query(
            "WITH listing AS (INSERT INTO product_listings (product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id, embedding_source_event_id, listing_source_id, source_listing_id, lifecycle, url) VALUES ($1, $2, $3, $3, $3, $4, $1::text, 'ACTIVE', 'https://example.test/listing') RETURNING product_listing_id) INSERT INTO product_listing_events (event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time) SELECT $3, product_listing_id, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', 1, '{}'::jsonb, now() FROM listing",
        )
        .bind(listing)
        .bind(format!("listing-{}", &listing.simple().to_string()[26..]))
        .bind(event)
        .bind(listing_source),
    )
    .await;
    (listing, event)
}

async fn seed_filter(pool: &sqlx::PgPool, user: UserId, state: &str, notifications: bool) -> Uuid {
    let filter = Uuid::now_v7();
    execute(
        pool,
        sqlx::query(
            "INSERT INTO search_filters (user_search_filter_id, user_id, name, notifications, state, search, language, currency, matching_evidence_policy) VALUES ($1, $2, 'Vases', $3, $4, '{}', 'en', 'EUR', 'TEXT_ONLY')",
        )
        .bind(filter)
        .bind(user.into_uuid())
        .bind(notifications)
        .bind(state),
    )
    .await;
    filter
}

async fn seed_match(
    pool: &sqlx::PgPool,
    user: UserId,
    filter: Uuid,
    listing: Uuid,
    event: Uuid,
    feedback: Option<bool>,
) {
    execute(
        pool,
        sqlx::query(
            "INSERT INTO search_filter_matches (user_id, user_search_filter_id, product_listing_id, origin_event_id, feedback) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(user.into_uuid())
        .bind(filter)
        .bind(listing)
        .bind(event)
        .bind(feedback),
    )
    .await;
}

async fn seed_watchlist_entry(pool: &sqlx::PgPool, user: UserId, listing: Uuid, state: &str) {
    execute(
        pool,
        sqlx::query(
            "INSERT INTO product_listing_watchlist (user_id, product_listing_id, notifications, state, active_since) VALUES ($1, $2, false, $3, CASE WHEN $3 = 'ACTIVE' THEN now() END)",
        )
        .bind(user.into_uuid())
        .bind(listing)
        .bind(state),
    )
    .await;
}

async fn set_tier(pool: &sqlx::PgPool, user: UserId, tier: &str) {
    execute(
        pool,
        sqlx::query("UPDATE users SET tier = $2 WHERE user_id = $1")
            .bind(user.into_uuid())
            .bind(tier),
    )
    .await;
}

async fn set_last_active_on(pool: &sqlx::PgPool, user: UserId, day: Date) {
    execute(
        pool,
        sqlx::query("UPDATE users SET last_active_on = $2 WHERE user_id = $1")
            .bind(user.into_uuid())
            .bind(day),
    )
    .await;
}

async fn set_consent(pool: &sqlx::PgPool, user: UserId, consent: bool) {
    execute(
        pool,
        sqlx::query("UPDATE users SET marketing_email_consent = $2 WHERE user_id = $1")
            .bind(user.into_uuid())
            .bind(consent),
    )
    .await;
}

async fn delete_user(pool: &sqlx::PgPool, user: UserId) {
    execute(
        pool,
        sqlx::query("DELETE FROM users WHERE user_id = $1").bind(user.into_uuid()),
    )
    .await;
}
