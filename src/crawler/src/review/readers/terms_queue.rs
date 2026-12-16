//! The terms queue: the ListingSources the scope admits to crawling whose terms the author agent
//! decides (`docs/crawler/README.md#terms-check`). A source holds a place in it until it has a
//! terms decision, and again when the agents decide a standing one again. A source a label holds
//! for good, as a human's label or a refused permission does, waits for a human instead: the queue
//! takes only sources without a label or with an agent's park label, which expires.

use crate::review::model::{AGENT_UNDECIDED_BEFORE_FINAL_ROUND, SourceAwaitingTerms, TermsVerdict};
use crate::review::repository::{
    TERMS_RETRY_DUE, agent_final_round_due, listing_source_id_from_uuid,
};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

/// The most sources one read of the queue answers.
pub const MAX_QUEUED_TERMS_SOURCES: i64 = 100;

/// The sources waiting, those the terms check holds uncrawled first: new sources, then the
/// `UNDECIDED` ones the agents try again; then the backfill, crawled while it waits; then the
/// decisions decided again while they stand and the source is crawled. A try after the agents'
/// daily `UNDECIDED` tries is their final round. Binds `$1`, the most sources, and `$2` of
/// [`agent_final_round_due`].
fn awaiting_terms() -> String {
    let final_round_due = agent_final_round_due();
    format!(
        "SELECT s.listing_source_id, s.listing_source_name, s.crawl_root_url, s.crawl_host,
               s.terms_backfill, s.terms_verdict, s.terms_note, s.terms_urls,
               s.terms_verdict IS NOT NULL AND {final_round_due} AS final_round,
               COUNT(*) OVER () AS total
        FROM listing_sources s
        WHERE s.in_crawl_scope
          AND (s.terms_verdict IS NULL OR {TERMS_RETRY_DUE})
          AND s.crawl_root_url IS NOT NULL
          AND s.crawl_host IS NOT NULL
          AND (s.source_label IS NULL OR s.source_label_retry_at IS NOT NULL)
        ORDER BY CASE
                     WHEN s.terms_verdict IS NULL AND NOT s.terms_backfill THEN 0
                     WHEN s.terms_verdict = 'UNDECIDED' THEN 1
                     WHEN s.terms_verdict IS NULL THEN 2
                     ELSE 3
                 END,
                 s.created, s.listing_source_id
        LIMIT $1"
    )
}

/// One read of the queue: the first sources and how many wait in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TermsQueue {
    pub total: i64,
    pub sources: Vec<SourceAwaitingTerms>,
}

#[derive(Clone)]
pub struct TermsQueueReader {
    pool: PgPool,
}

impl TermsQueueReader {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The first [`MAX_QUEUED_TERMS_SOURCES`] sources waiting for a terms decision. A stored
    /// verdict no verdict has fails the read closed.
    pub async fn read(&self) -> Result<TermsQueue, sqlx::Error> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(awaiting_terms()))
            .bind(MAX_QUEUED_TERMS_SOURCES)
            .bind(i64::from(AGENT_UNDECIDED_BEFORE_FINAL_ROUND))
            .fetch_all(&self.pool)
            .await?;
        Ok(TermsQueue {
            total: rows
                .first()
                .map(|row| row.try_get("total"))
                .transpose()?
                .unwrap_or(0),
            sources: rows.iter().map(source_of_row).collect::<Result<_, _>>()?,
        })
    }
}

fn source_of_row(row: &PgRow) -> Result<SourceAwaitingTerms, sqlx::Error> {
    let earlier_verdict = row
        .try_get::<Option<String>, _>("terms_verdict")?
        .map(|name| {
            TermsVerdict::from_persisted(&name).ok_or_else(|| {
                sqlx::Error::Decode(format!("invalid persisted terms_verdict `{name}`").into())
            })
        })
        .transpose()?;
    Ok(SourceAwaitingTerms {
        listing_source_id: listing_source_id_from_uuid(row.try_get("listing_source_id")?)?,
        listing_source_name: row.try_get("listing_source_name")?,
        crawl_root_url: row.try_get("crawl_root_url")?,
        crawl_host: row.try_get("crawl_host")?,
        backfill: row.try_get("terms_backfill")?,
        earlier_verdict,
        earlier_note: row.try_get("terms_note")?,
        earlier_terms_urls: row.try_get("terms_urls")?,
        final_round: row.try_get("final_round")?,
    })
}
