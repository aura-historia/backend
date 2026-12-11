//! The migration that reserves the ListingSource slug `in`, which would address the webapp's
//! provider directory at `/providers/in/…` instead of a provider (#3337): a source that holds it
//! moves to the first free numbered variant, and no source can hold it afterwards.

use sqlx::{Executor, PgPool};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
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

async fn slug_of(pool: &PgPool, listing_source_id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT listing_source_slug_id FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| panic!("read listing source slug: {error}"))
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

    rerun_reserve_slug_in_migration(&pool).await;

    assert_eq!("in-3", slug_of(&pool, holding_in).await);
    assert_eq!("in-2", slug_of(&pool, holding_in_2).await);
    assert_eq!("inn", slug_of(&pool, holding_inn).await);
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
