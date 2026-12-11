//! The migration that reserves the ListingSource slug `in`, which would address the webapp's
//! provider directory at `/providers/in/…` instead of a provider (#3337): a source that holds it
//! moves to the first free numbered variant as a changed entity, its notification snapshots follow
//! it, and no source can hold it afterwards.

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

/// Inserts a watchlist notification whose snapshot names `listing_source_id` under `slug`; the
/// migration reads only the snapshot's source ID and slug.
async fn insert_watchlist_notification(
    pool: &PgPool,
    user_id: Uuid,
    listing_source_id: Uuid,
    slug: &str,
) -> Uuid {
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
    .bind(json!({
        "type": "WATCHLIST",
        "snapshot": {
            "listing_source_id": listing_source_id.to_string(),
            "listing_source_slug_id": slug,
        },
    }))
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("insert notification: {error}"));
    notification_id
}

async fn snapshot_slug_of(pool: &PgPool, notification_id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT payload->'snapshot'->'listing_source_slug_id' FROM notifications WHERE notification_id = $1",
    )
    .bind(notification_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read notification snapshot slug: {error}"))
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

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_move_a_source_holding_in_to_the_first_free_variant_and_reserve_in() {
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
    let notified_of_in = insert_watchlist_notification(&pool, user, holding_in, "in").await;
    let notified_of_in_2 = insert_watchlist_notification(&pool, user, holding_in_2, "in-2").await;
    let (_, version_before, updated_before) = source_state(&pool, holding_in).await;
    let untouched_before = source_state(&pool, holding_in_2).await;

    rerun_reserve_slug_in_migration(&pool).await;

    let (slug, version, updated) = source_state(&pool, holding_in).await;
    assert_eq!(("in-3", version_before + 1), (slug.as_str(), version));
    assert!(updated > updated_before, "the move advances `updated`");
    assert_eq!(
        0,
        updated.microsecond() % 1_000,
        "`updated` keeps millisecond precision"
    );
    assert_eq!(untouched_before, source_state(&pool, holding_in_2).await);
    assert_eq!("inn", source_state(&pool, holding_inn).await.0);
    assert_eq!(json!("in-3"), snapshot_slug_of(&pool, notified_of_in).await);
    assert_eq!(
        json!("in-2"),
        snapshot_slug_of(&pool, notified_of_in_2).await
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
