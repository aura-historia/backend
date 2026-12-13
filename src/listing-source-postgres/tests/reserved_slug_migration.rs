//! The migration that reserves the ListingSource slug `in`, which would address the webapp's
//! provider directory at `/providers/in/…` instead of a provider (#3337): a source that holds it
//! moves to the first free numbered variant as a changed entity, the notification snapshots that
//! copy its slug follow it, and no source can hold it afterwards.

use serde_json::{Value, json};
use sqlx::{Executor, PgPool};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::OffsetDateTime;
use uuid::Uuid;

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

/// The migration that reserves the slug `in`.
const RESERVE_SLUG_IN_MIGRATION: i64 = 20261211090000;

async fn insert_operator(pool: &PgPool) -> Uuid {
    let party_id = Uuid::now_v7();
    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Operator')")
        .bind(party_id)
        .bind(format!("operator-{}", party_id.simple()))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert operator: {error}"));
    party_id
}

async fn insert_source(pool: &PgPool, operator: Uuid, slug: &str) -> Uuid {
    let listing_source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) \
         VALUES ($1, $2, 'Source', $3, 'DEALER')",
    )
    .bind(listing_source_id)
    .bind(slug)
    .bind(operator)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert listing source {slug}: {error}"));
    listing_source_id
}

async fn source_state(pool: &PgPool, listing_source_id: Uuid) -> (String, i64, OffsetDateTime) {
    sqlx::query_as(
        "SELECT listing_source_slug_id, version, updated FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read listing source state: {error}"))
}

async fn insert_user(pool: &PgPool) -> Uuid {
    let user_id = Uuid::now_v7();
    sqlx::query("INSERT INTO users (user_id, email, tier, role) VALUES ($1, $2, 'FREE', 'USER')")
        .bind(user_id)
        .bind(format!("{}@example.test", user_id.simple()))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert user: {error}"));
    user_id
}

/// A notification payload as `notification-postgres` persists it, reduced to the members the
/// migration reads: the variant tag and the snapshot's source ID and slug.
fn product_listing_payload(variant: &str, listing_source_id: Uuid, slug: &str) -> Value {
    json!({
        "type": variant,
        "snapshot": {
            "listing_source_id": listing_source_id.to_string(),
            "listing_source_slug_id": slug,
        },
    })
}

async fn insert_watchlist_notification(pool: &PgPool, user_id: Uuid, payload: Value) -> Uuid {
    let notification_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO notifications \
         (notification_id, user_id, kind, origin_event_id, product_listing_id, payload) \
         VALUES ($1, $2, 'WATCHLIST_PRICE_CHANGED', $3, $4, $5)",
    )
    .bind(notification_id)
    .bind(user_id)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(payload)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert watchlist notification: {error}"));
    notification_id
}

/// Inserts a search-filter notification and, as the saved-search digest does, a digest member
/// holding a copy of the whole notification row.
async fn insert_search_filter_notification_with_digest_member(
    pool: &PgPool,
    user_id: Uuid,
    payload: Value,
) -> Uuid {
    let notification_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO notifications \
         (notification_id, user_id, kind, origin_event_id, product_listing_id, user_search_filter_id, payload) \
         VALUES ($1, $2, 'SEARCH_FILTER_MATCH', $3, $4, $5, $6)",
    )
    .bind(notification_id)
    .bind(user_id)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(payload)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert search filter notification: {error}"));
    sqlx::query(
        "WITH run AS (INSERT INTO search_filter_matching_runs (window_end) VALUES (date_trunc('hour', now())) RETURNING window_end), \
              grp AS (INSERT INTO saved_search_digest_groups (window_end, user_id) SELECT window_end, $2 FROM run RETURNING window_end) \
         INSERT INTO saved_search_digest_members \
             (user_id, user_search_filter_id, product_listing_id, origin_event_id, notification_id, matching_run_end, snapshot) \
         SELECT n.user_id, n.user_search_filter_id, n.product_listing_id, n.origin_event_id, n.notification_id, grp.window_end, to_jsonb(n) \
         FROM notifications n, grp WHERE n.notification_id = $1",
    )
    .bind(notification_id)
    .bind(user_id)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert digest member: {error}"));
    notification_id
}

async fn insert_partnership_notification(pool: &PgPool, user_id: Uuid, payload: Value) -> Uuid {
    let notification_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO notifications \
         (notification_id, user_id, kind, partnership_application_id, payload) \
         VALUES ($1, $2, 'PARTNERSHIP_APPLICATION_APPROVED', $3, $4)",
    )
    .bind(notification_id)
    .bind(user_id)
    .bind(Uuid::now_v7())
    .bind(payload)
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert partnership notification: {error}"));
    notification_id
}

async fn notification_state(pool: &PgPool, notification_id: Uuid) -> (Value, OffsetDateTime) {
    sqlx::query_as("SELECT payload, updated FROM notifications WHERE notification_id = $1")
        .bind(notification_id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("read notification: {error}"))
}

async fn digest_member_snapshot(pool: &PgPool, notification_id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT snapshot FROM saved_search_digest_members WHERE notification_id = $1",
    )
    .bind(notification_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read digest member: {error}"))
}

/// Runs the migration again on the migrated test database, as it would run on a database where
/// a source still holds `in`.
async fn rerun_reserve_slug_in_migration(pool: &PgPool) {
    let migration = sqlx::migrate!("../../migrations")
        .iter()
        .find(|migration| migration.version == RESERVE_SLUG_IN_MIGRATION)
        .unwrap_or_else(|| panic!("migration {RESERVE_SLUG_IN_MIGRATION} is missing"))
        .sql
        .clone();
    pool.execute(migration)
        .await
        .unwrap_or_else(|error| panic!("rerun reserve slug in migration: {error}"));
}

fn assert_advanced(before: OffsetDateTime, after: OffsetDateTime, entity: &str) {
    assert!(
        after > before,
        "the move advances `updated` of the {entity}"
    );
    assert_eq!(
        0,
        after.microsecond() % 1_000,
        "`updated` of the {entity} keeps millisecond precision"
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_move_a_source_holding_in_with_its_snapshots_and_reserve_in() {
    let pool = get_postgres_client().await;
    pool.execute(
        "ALTER TABLE listing_sources DROP CONSTRAINT listing_sources_listing_source_slug_id_not_reserved",
    )
    .await
    .unwrap_or_else(|error| panic!("drop reserved slug constraint: {error}"));
    let operator = insert_operator(&pool).await;
    let holding_in = insert_source(&pool, operator, "in").await;
    let holding_in_2 = insert_source(&pool, operator, "in-2").await;
    let holding_inn = insert_source(&pool, operator, "inn").await;
    let user = insert_user(&pool).await;
    let watchlist_of_in = insert_watchlist_notification(
        &pool,
        user,
        product_listing_payload("WATCHLIST", holding_in, "in"),
    )
    .await;
    let search_filter_of_in = insert_search_filter_notification_with_digest_member(
        &pool,
        user,
        product_listing_payload("SEARCH_FILTER", holding_in, "in"),
    )
    .await;
    let watchlist_of_in_2 = insert_watchlist_notification(
        &pool,
        user,
        product_listing_payload("WATCHLIST", holding_in_2, "in-2"),
    )
    .await;
    let watchlist_of_deleted_in = insert_watchlist_notification(
        &pool,
        user,
        product_listing_payload("WATCHLIST", Uuid::now_v7(), "in"),
    )
    .await;
    let partnership = insert_partnership_notification(
        &pool,
        user,
        json!({
            "type": "PARTNERSHIP_APPLICATION",
            "snapshot": {"listing_source_id": holding_in.to_string(), "listing_source_slug_id": "in"},
        }),
    )
    .await;
    let (_, source_version_before, source_updated_before) = source_state(&pool, holding_in).await;
    let watchlist_before = notification_state(&pool, watchlist_of_in).await;
    let search_filter_before = notification_state(&pool, search_filter_of_in).await;
    let untouched_source_before = source_state(&pool, holding_in_2).await;
    let untouched_watchlist_before = notification_state(&pool, watchlist_of_in_2).await;
    let partnership_before = notification_state(&pool, partnership).await;
    let deleted_in_before = notification_state(&pool, watchlist_of_deleted_in).await;
    let digest_copy_before = digest_member_snapshot(&pool, search_filter_of_in).await;

    rerun_reserve_slug_in_migration(&pool).await;

    let (slug, version, updated) = source_state(&pool, holding_in).await;
    assert_eq!(
        ("in-3", source_version_before + 1),
        (slug.as_str(), version)
    );
    assert_advanced(source_updated_before, updated, "moved source");
    assert_eq!(
        untouched_source_before,
        source_state(&pool, holding_in_2).await
    );
    assert_eq!("inn", source_state(&pool, holding_inn).await.0);
    for (notification_id, (_, updated_before)) in [
        (watchlist_of_in, watchlist_before),
        (search_filter_of_in, search_filter_before),
    ] {
        let (payload, updated) = notification_state(&pool, notification_id).await;
        assert_eq!(json!("in-3"), payload["snapshot"]["listing_source_slug_id"]);
        assert_advanced(updated_before, updated, "rewritten notification");
    }
    let mut expected_digest_copy = digest_copy_before;
    expected_digest_copy["payload"]["snapshot"]["listing_source_slug_id"] = json!("in-3");
    assert_eq!(
        expected_digest_copy,
        digest_member_snapshot(&pool, search_filter_of_in).await,
        "only the digest copy's slug follows the move"
    );
    assert_eq!(
        untouched_watchlist_before,
        notification_state(&pool, watchlist_of_in_2).await
    );
    assert_eq!(
        partnership_before,
        notification_state(&pool, partnership).await
    );
    assert_eq!(
        deleted_in_before,
        notification_state(&pool, watchlist_of_deleted_in).await,
        "a deleted source's snapshot keeps its slug"
    );
    let reinsert = sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) \
         VALUES ($1, 'in', 'Source', $2, 'DEALER')",
    )
    .bind(Uuid::now_v7())
    .bind(operator)
    .execute(&pool)
    .await;
    assert!(
        matches!(
            &reinsert,
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("listing_sources_listing_source_slug_id_not_reserved")
        ),
        "a source may not hold the reserved slug again: {reinsert:?}"
    );
}
