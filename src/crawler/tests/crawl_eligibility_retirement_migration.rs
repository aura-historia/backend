//! The migration that retires the crawler's crawl eligibility (#3374): the admin API sends only the
//! ListingSources the crawler is meant to crawl, so NOT_AN_ESHOP and NOT_AN_ANTIQUE_SHOP are
//! cleared from every source and every history, and the qualification state is dropped, while the
//! other labels stay as they are.

use sqlx::{Connection, Executor};
use test_api::*;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

/// The migration under test.
const RETIREMENT_MIGRATION: i64 = 20261216000000;
const SCHEMA: &str = "crawl_eligibility_retirement";

const NOT_AN_ESHOP: &str = "00000000-0000-0000-0000-000000000001";
const RELABELLED: &str = "00000000-0000-0000-0000-000000000002";
const CLOSED: &str = "00000000-0000-0000-0000-000000000003";
const CLEARED_BEFORE: &str = "00000000-0000-0000-0000-000000000004";

/// A source's label, who set it, its crawl failure count and its crawl outcome.
type SourceRow = (
    uuid::Uuid,
    Option<String>,
    Option<String>,
    i32,
    Option<String>,
);

/// A history entry: its source, kind, label and actor, in the order they were written.
type HistoryRow = (uuid::Uuid, String, Option<String>, String);

/// Applied to a database that holds both labels on sources and in histories, beside another label,
/// the migration clears the two labels with their crawl failure state, deletes their history
/// entries, ends a history whose last entry is now a label the source no longer carries with the
/// crawler's clear, keeps the other label and its history, refuses the two labels from then on and
/// drops the qualification state. It runs in a schema of its own, so the shared test schema stays
/// as it is.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_clear_both_eligibility_labels_with_their_history_and_drop_the_qualification() {
    let pool = get_postgres_client().await;
    let mut connection = pool.acquire().await.unwrap().detach();
    connection
        .execute(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {SCHEMA} CASCADE; CREATE SCHEMA {SCHEMA}; \
             SET search_path TO {SCHEMA}, public"
        )))
        .await
        .unwrap();
    let migrator = sqlx::migrate!("./migrations");
    let (before, from) = migrator
        .iter()
        .partition::<Vec<_>, _>(|migration| migration.version < RETIREMENT_MIGRATION);
    for migration in before {
        connection
            .execute(migration.sql.clone())
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", migration.description));
    }
    connection
        .execute(sqlx::AssertSqlSafe(format!(
            "INSERT INTO listing_sources \
                 (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
                  in_crawl_scope, source_label, source_label_note, source_labelled_at, \
                  source_labelled_by, crawl_failure_count, last_crawl_outcome, \
                  qualification, qualification_note, qualified_at, qualified_by, \
                  created, updated) \
             VALUES \
                 ('{NOT_AN_ESHOP}', 'Gallery', 'gallery', FALSE, TRUE, 'NOT_AN_ESHOP', \
                  'enquiries only', NOW(), 'HUMAN', 3, 'NEEDS_OPERATOR', \
                  'DISQUALIFIED', 'enquiries only', NOW(), 'HUMAN', NOW(), NOW()), \
                 ('{RELABELLED}', 'Furniture', 'furniture', FALSE, TRUE, 'NOT_AN_ANTIQUE_SHOP', \
                  'new furniture', NOW(), 'AGENT_AUTHOR', 0, NULL, \
                  NULL, NULL, NULL, NULL, NOW(), NOW()), \
                 ('{CLOSED}', 'Closed', 'closed', FALSE, TRUE, 'SHOP_CLOSED', \
                  'domain for sale', NOW(), 'HUMAN', 2, 'NEEDS_OPERATOR', \
                  'QUALIFIED', 'a shop', NOW(), 'HUMAN', NOW(), NOW()), \
                 ('{CLEARED_BEFORE}', 'Crawled', 'crawled', TRUE, TRUE, NULL, \
                  NULL, NULL, NULL, 0, NULL, \
                  'QUALIFIED', 'a shop', NOW(), 'AGENT_AUTHOR', NOW(), NOW()); \
             INSERT INTO listing_source_label_events \
                 (listing_source_id, event_kind, source_label, source_label_note, actor, \
                  occurred_at) \
             VALUES \
                 ('{NOT_AN_ESHOP}', 'LABELLED', 'NOT_AN_ESHOP', 'enquiries only', 'HUMAN', \
                  '2026-12-01 10:00:00+00'), \
                 ('{RELABELLED}', 'LABELLED', 'BOT_PROTECTION', 'challenge', 'AGENT_AUTHOR', \
                  '2026-12-01 10:00:00+00'), \
                 ('{RELABELLED}', 'LABELLED', 'NOT_AN_ANTIQUE_SHOP', 'new furniture', \
                  'AGENT_AUTHOR', '2026-12-02 10:00:00+00'), \
                 ('{CLOSED}', 'LABELLED', 'SHOP_CLOSED', 'domain for sale', 'HUMAN', \
                  '2026-12-01 10:00:00+00'), \
                 ('{CLEARED_BEFORE}', 'LABELLED', 'NOT_AN_ESHOP', 'brochure', 'AGENT_AUTHOR', \
                  '2026-12-01 10:00:00+00'), \
                 ('{CLEARED_BEFORE}', 'CLEARED', NULL, NULL, 'HUMAN', \
                  '2026-12-02 10:00:00+00'); \
             INSERT INTO listing_source_qualification_events \
                 (listing_source_id, qualification, note, actor) \
             VALUES ('{NOT_AN_ESHOP}', 'DISQUALIFIED', 'enquiries only', 'HUMAN')"
        )))
        .await
        .unwrap();

    for migration in from {
        connection
            .execute(migration.sql.clone())
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", migration.description));
    }

    let id = |text: &str| uuid::Uuid::parse_str(text).unwrap();
    let owned = |value: Option<&str>| value.map(str::to_owned);
    let sources: Vec<SourceRow> = sqlx::query_as(
        "SELECT listing_source_id, source_label, source_labelled_by, crawl_failure_count, \
                last_crawl_outcome \
         FROM listing_sources ORDER BY listing_source_id",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        sources,
        vec![
            (id(NOT_AN_ESHOP), None, None, 0, None),
            (id(RELABELLED), None, None, 0, None),
            (
                id(CLOSED),
                owned(Some("SHOP_CLOSED")),
                owned(Some("HUMAN")),
                2,
                owned(Some("NEEDS_OPERATOR"))
            ),
            (id(CLEARED_BEFORE), None, None, 0, None),
        ],
        "a human's label is cleared like an agent's; another label keeps its crawl state"
    );
    let history: Vec<HistoryRow> = sqlx::query_as(
        "SELECT listing_source_id, event_kind, source_label, actor \
         FROM listing_source_label_events ORDER BY listing_source_id, occurred_at, event_id",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    let event = |source: &str, kind: &str, label: Option<&str>, actor: &str| {
        (id(source), kind.to_owned(), owned(label), actor.to_owned())
    };
    assert_eq!(
        history,
        vec![
            event(
                RELABELLED,
                "LABELLED",
                Some("BOT_PROTECTION"),
                "AGENT_AUTHOR"
            ),
            event(RELABELLED, "CLEARED", None, "SYSTEM"),
            event(CLOSED, "LABELLED", Some("SHOP_CLOSED"), "HUMAN"),
            event(CLEARED_BEFORE, "CLEARED", None, "HUMAN"),
        ],
        "a history the removed label emptied stays empty, and one that now ends in the label the \
         removed one replaced ends with the crawler's clear"
    );

    let refused = connection
        .execute(sqlx::AssertSqlSafe(format!(
            "INSERT INTO listing_source_label_events \
                 (listing_source_id, event_kind, source_label, actor) \
             VALUES ('{CLOSED}', 'LABELLED', 'NOT_AN_ESHOP', 'HUMAN')"
        )))
        .await;
    assert!(refused.is_err(), "the history refuses the removed labels");
    let refused = connection
        .execute(sqlx::AssertSqlSafe(format!(
            "UPDATE listing_sources SET source_label = 'NOT_AN_ANTIQUE_SHOP' \
             WHERE listing_source_id = '{NOT_AN_ESHOP}'"
        )))
        .await;
    assert!(refused.is_err(), "a source refuses the removed labels");
    let append_only = connection
        .execute("DELETE FROM listing_source_label_events")
        .await
        .expect_err("the history is append-only again");
    assert!(
        append_only.to_string().contains("append-only"),
        "{append_only}"
    );
    let qualification_left: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'listing_sources' \
                   AND column_name LIKE 'quali%') \
              + (SELECT COUNT(*) FROM information_schema.tables \
                 WHERE table_schema = current_schema() \
                   AND table_name = 'listing_source_qualification_events')",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(qualification_left, 0);

    connection
        .execute(sqlx::AssertSqlSafe(format!("DROP SCHEMA {SCHEMA} CASCADE")))
        .await
        .unwrap();
    connection.close().await.unwrap();
}
