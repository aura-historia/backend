//! The totals of each ListingSource's live product URLs that the
//! [overview](super::listing_source_overview) shows: how many there are, how many failing, held,
//! in a conflict or due, and when they were last scraped. They are the overview's one pass over
//! every product URL. A read of all ListingSources may take them from a stored copy
//! ([`StoredUrlTotals`]), which a read finding it older than its maximum age has rebuilt on a task
//! of its own while it answers from the copy there is. The copy is a cache of the URLs: it holds
//! nothing they do not, any rebuild replaces it whole, and it is the one table these readers
//! write. The contract is in `docs/crawler/operations.md` (review service).

use crate::scraper::removal_guard::MASS_REMOVAL_HELD_ERROR_KIND;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// How old the stored totals that the console's list and first page read may grow before a read
/// starts a rebuild of them.
pub const URL_TOTALS_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// The table the totals are stored in, one row per ListingSource with live product URLs.
const STORED_TOTALS: &str = "listing_source_url_totals";

/// The columns of a totals row, in the order [`aggregated`] selects them.
const TOTALS_COLUMNS: &str = "listing_source_id, product_urls, held_removal_urls, \
     last_successful_scrape, held_since, identity_conflict_urls, identity_conflict_since, \
     failing_page_urls, tried_page_urls, page_identity_changed_urls, scraped_1h, found_24h, \
     never_scraped, not_scraped_for_a_day, overdue_pages";

/// Advisory lock key that lets one transaction at a time rebuild the stored totals, so consoles
/// whose reads find them old together run one rebuild instead of each running their own.
const REBUILD_LOCK: i64 = 0x3378_0001;

/// How long one statement of a rebuild may run before Postgres cancels it, so a rebuild that
/// hangs ends, rolls back and lets a later read start another. No request deadline bounds it.
const REBUILD_STATEMENT_TIMEOUT: &str = "10min";

const URL_TOTALS_REBUILD_EVENT: &str = "crawler.url_totals_rebuild";

/// The relation an overview read joins as the URL totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UrlTotals {
    /// Aggregated from the URLs within the read itself.
    Aggregated,
    /// Read from the stored copy.
    Stored,
}

impl UrlTotals {
    /// The relation a read joins as the totals, `held_removal_kind` being the placeholder the
    /// statement binds the error kind of a held removal to.
    pub(super) fn relation(self, held_removal_kind: &str) -> String {
        match self {
            Self::Aggregated => aggregated(held_removal_kind),
            Self::Stored => STORED_TOTALS.to_owned(),
        }
    }
}

/// Where a reader takes the URL totals of all ListingSources from.
#[derive(Debug, Clone)]
pub(super) enum UrlTotalsSource {
    /// Aggregated live by each read.
    Aggregated,
    /// The stored copy.
    Stored(StoredUrlTotals),
}

impl UrlTotalsSource {
    /// The totals a read joins now.
    pub(super) async fn readable(&self) -> Result<UrlTotals, sqlx::Error> {
        match self {
            Self::Aggregated => Ok(UrlTotals::Aggregated),
            Self::Stored(stored) => stored.readable().await,
        }
    }
}

/// The stored copy of the URL totals and the rebuilds of it this console runs.
#[derive(Debug, Clone)]
pub(super) struct StoredUrlTotals {
    pool: PgPool,
    max_age: Duration,
    /// Whether a rebuild this console started still runs; every clone of a reader shares it.
    rebuilding: Arc<AtomicBool>,
}

impl StoredUrlTotals {
    /// The copy in `pool`, which reads have rebuilt once it is older than `max_age`.
    pub(super) fn new(pool: PgPool, max_age: Duration) -> Self {
        Self {
            pool,
            max_age,
            rebuilding: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The totals a read joins now: the stored copy, however old, or the totals aggregated live
    /// before the first rebuild has left a copy to read. A read that finds the copy missing or
    /// older than its maximum age starts a rebuild and does not wait for it: a rebuild is a pass
    /// over every product URL that can outlast the console's request deadline, which would cancel
    /// and roll it back (#3409).
    async fn readable(&self) -> Result<UrlTotals, sqlx::Error> {
        let copy = stored_copy(&self.pool, self.max_age).await?;
        if copy != StoredCopy::Fresh {
            self.start_rebuild();
        }
        Ok(match copy {
            StoredCopy::Missing => UrlTotals::Aggregated,
            StoredCopy::Stale | StoredCopy::Fresh => UrlTotals::Stored,
        })
    }

    /// Rebuilds the copy on a task of its own unless a rebuild this console started still runs.
    fn start_rebuild(&self) {
        let Some(in_flight) = RebuildInFlight::claim(&self.rebuilding) else {
            return;
        };
        let pool = self.pool.clone();
        let max_age = self.max_age;
        tokio::spawn(async move {
            let _in_flight = in_flight;
            let started = Instant::now();
            let outcome = rebuild_unless_rebuilt_within(&pool, max_age).await;
            log_rebuild(&outcome, started.elapsed());
        });
    }
}

/// The claim of the one rebuild a console runs at a time, released when the rebuild's task ends
/// however it ends.
struct RebuildInFlight(Arc<AtomicBool>);

impl RebuildInFlight {
    /// The claim on `rebuilding`, or none while another holds it.
    fn claim(rebuilding: &Arc<AtomicBool>) -> Option<Self> {
        (!rebuilding.swap(true, Ordering::AcqRel)).then(|| Self(Arc::clone(rebuilding)))
    }
}

impl Drop for RebuildInFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// How the stored copy stands against its maximum age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredCopy {
    /// Never rebuilt, so there is nothing to read.
    Missing,
    /// Rebuilt longer than the maximum age ago.
    Stale,
    /// Rebuilt within the maximum age.
    Fresh,
}

/// How the stored copy stands against `max_age`.
async fn stored_copy<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    max_age: Duration,
) -> Result<StoredCopy, sqlx::Error> {
    let fresh: Option<bool> = sqlx::query_scalar(
        "SELECT rebuilt_at > NOW() - make_interval(secs => $1)
         FROM listing_source_url_totals_rebuild",
    )
    .bind(max_age.as_secs_f64())
    .fetch_optional(executor)
    .await?;
    Ok(match fresh {
        None => StoredCopy::Missing,
        Some(false) => StoredCopy::Stale,
        Some(true) => StoredCopy::Fresh,
    })
}

/// What a rebuild did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RebuildOutcome {
    /// Replaced the copy with the totals of `sources` ListingSources.
    Rebuilt { sources: u64 },
    /// Left the copy, which another rebuild had refreshed within the maximum age meanwhile.
    AlreadyFresh,
    /// Left the copy to the rebuild another console runs.
    RebuildingElsewhere,
}

impl RebuildOutcome {
    /// The outcome as the rebuild event names it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Rebuilt { .. } => "rebuilt",
            Self::AlreadyFresh => "already_fresh",
            Self::RebuildingElsewhere => "rebuilding_elsewhere",
        }
    }
}

/// Rebuilds the stored totals unless another console rebuilds them or they were rebuilt within
/// `max_age`.
async fn rebuild_unless_rebuilt_within(
    pool: &PgPool,
    max_age: Duration,
) -> Result<RebuildOutcome, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(REBUILD_LOCK)
        .fetch_one(&mut *transaction)
        .await?;
    if !locked {
        return Ok(RebuildOutcome::RebuildingElsewhere);
    }
    if stored_copy(&mut *transaction, max_age).await? == StoredCopy::Fresh {
        return Ok(RebuildOutcome::AlreadyFresh);
    }
    let sources = rebuild(&mut transaction).await?;
    transaction.commit().await?;
    Ok(RebuildOutcome::Rebuilt { sources })
}

/// Logs a rebuild that took `duration`; a skipped rebuild only at DEBUG.
fn log_rebuild(outcome: &Result<RebuildOutcome, sqlx::Error>, duration: Duration) {
    let duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(rebuilt @ RebuildOutcome::Rebuilt { sources }) => info!(
            event = URL_TOTALS_REBUILD_EVENT,
            outcome = rebuilt.as_str(),
            duration_ms,
            sources,
            "Rebuilt the stored URL totals"
        ),
        Ok(skipped) => debug!(
            event = URL_TOTALS_REBUILD_EVENT,
            outcome = skipped.as_str(),
            duration_ms,
            "Left the stored URL totals as they are"
        ),
        Err(error) => warn!(
            event = URL_TOTALS_REBUILD_EVENT,
            outcome = "failed",
            duration_ms,
            error = %error,
            cause = ?std::error::Error::source(error),
            "Cannot rebuild the stored URL totals; reads answer from the copy there is and the next read that finds it old starts another rebuild"
        ),
    }
}

/// Replaces the stored totals with one pass over every live product URL, records when and answers
/// how many ListingSources it stored totals of.
async fn rebuild(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<u64, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = '{REBUILD_STATEMENT_TIMEOUT}'"
    )))
    .execute(&mut **transaction)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {STORED_TOTALS}")))
        .execute(&mut **transaction)
        .await?;
    let sources = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {STORED_TOTALS} ({TOTALS_COLUMNS})
         SELECT {TOTALS_COLUMNS} FROM {totals} totals",
        totals = aggregated("$1"),
    )))
    .bind(MASS_REMOVAL_HELD_ERROR_KIND)
    .execute(&mut **transaction)
    .await?
    .rows_affected();
    sqlx::query(
        "INSERT INTO listing_source_url_totals_rebuild (singleton, rebuilt_at)
         VALUES (TRUE, NOW())
         ON CONFLICT (singleton) DO UPDATE SET rebuilt_at = EXCLUDED.rebuilt_at",
    )
    .execute(&mut **transaction)
    .await?;
    Ok(sources)
}

/// The URL totals of every ListingSource that has live product URLs, one row per ListingSource,
/// as a parenthesized subquery; `held_removal_kind` is the placeholder the statement binds the
/// error kind of a held removal to. `failing_page_urls` counts the product URLs whose last scrape
/// failed, except those a held removal, an identity conflict or a pending review keeps, which are
/// counted on their own, and `tried_page_urls` those scraped or failing, so a page whose first
/// scrape failed is in both. A URL's identity conflict run is read only while
/// `SourceListingIdConflict` is its last error kind.
fn aggregated(held_removal_kind: &str) -> String {
    format!(
        "(
        -- The only pass over every URL: the overview reads each other count of URLs from an
        -- index or from these totals. A time bound is a scalar subquery, which is evaluated
        -- once per read; written inline, `NOW() - INTERVAL` is evaluated for every URL.
        SELECT listing_source_id,
               COUNT(*) AS product_urls,
               COUNT(*) FILTER (WHERE last_error_kind = {held_removal_kind})
                   AS held_removal_urls,
               MAX(last_scraped) FILTER (
                   WHERE last_error_kind IS DISTINCT FROM {held_removal_kind})
                   AS last_successful_scrape,
               MIN(last_scraped) FILTER (WHERE last_error_kind = {held_removal_kind})
                   AS held_since,
               COUNT(*) FILTER (WHERE last_error_kind = 'SourceListingIdConflict')
                   AS identity_conflict_urls,
               MIN(identity_conflict_since) FILTER (
                   WHERE last_error_kind = 'SourceListingIdConflict') AS identity_conflict_since,
               COUNT(*) FILTER (WHERE last_error_kind NOT IN (
                   {held_removal_kind}, 'SourceListingIdConflict', 'PendingSchemaReview'))
                   AS failing_page_urls,
               COUNT(*) FILTER (WHERE last_scraped IS NOT NULL OR last_error_kind NOT IN (
                   {held_removal_kind}, 'SourceListingIdConflict', 'PendingSchemaReview'))
                   AS tried_page_urls,
               COUNT(*) FILTER (WHERE page_identity_changed_at > (SELECT NOW() - INTERVAL '7 days'))
                   AS page_identity_changed_urls,
               COUNT(*) FILTER (WHERE last_scraped > (SELECT NOW() - INTERVAL '1 hour'))
                   AS scraped_1h,
               COUNT(*) FILTER (WHERE created > (SELECT NOW() - INTERVAL '24 hours'))
                   AS found_24h,
               COUNT(*) FILTER (WHERE last_scraped IS NULL) AS never_scraped,
               COUNT(*) FILTER (WHERE last_scraped <= (SELECT NOW() - INTERVAL '1 day'))
                   AS not_scraped_for_a_day,
               COUNT(*) FILTER (WHERE last_scraped <= (SELECT NOW() - INTERVAL '3 days'))
                   AS overdue_pages
        FROM listing_source_urls
        WHERE url_class = 'product'
          AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
        GROUP BY listing_source_id
    )"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::STALE_AFTER_DAYS;

    #[test]
    fn should_count_pages_overdue_after_the_stale_days() {
        assert!(
            aggregated("$3").contains(&format!(
                "(SELECT NOW() - INTERVAL '{STALE_AFTER_DAYS} days'))\n                   \
                 AS overdue_pages"
            )),
            "the overdue condition names STALE_AFTER_DAYS as a literal"
        );
    }

    #[test]
    fn should_name_every_stored_column_among_the_aggregated_totals() {
        let totals = aggregated("$1");

        for column in TOTALS_COLUMNS.split(',').map(str::trim) {
            assert!(
                column == "listing_source_id" || totals.contains(&format!("AS {column}")),
                "the totals select {column}"
            );
        }
    }

    #[test]
    fn should_bind_the_held_removal_kind_to_the_placeholder_given() {
        let totals = aggregated("$7");

        assert!(totals.contains("last_error_kind = $7"));
        assert!(!totals.contains("{held_removal_kind}"));
    }

    #[test]
    fn should_run_one_rebuild_at_a_time_and_allow_the_next_once_it_ends() {
        let rebuilding = Arc::new(AtomicBool::new(false));

        let first = RebuildInFlight::claim(&rebuilding);
        assert!(first.is_some());
        assert!(RebuildInFlight::claim(&rebuilding).is_none());

        drop(first);
        assert!(RebuildInFlight::claim(&rebuilding).is_some());
    }

    mod rebuild {
        use super::*;
        use test_api::IntegrationTestService as _;

        /// How long a read may take before the test calls it a wait for the rebuild.
        const PROMPT_ANSWER: Duration = Duration::from_secs(5);

        /// A transaction of its own that holds the rebuild lock until it ends, as a rebuild of
        /// another console does.
        async fn hold_rebuild_lock(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
            let mut holder = pool.begin().await.unwrap();
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(REBUILD_LOCK)
                .execute(&mut *holder)
                .await
                .unwrap();
            holder
        }

        /// A transaction of its own that keeps every rebuild from recording that it is done, and
        /// so from committing, until it ends: a rebuild as slow as the test needs.
        async fn stall_rebuilds(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
            let mut holder = pool.begin().await.unwrap();
            sqlx::query("SELECT 1 FROM listing_source_url_totals_rebuild FOR UPDATE")
                .execute(&mut *holder)
                .await
                .unwrap();
            holder
        }

        async fn rebuilt_at(pool: &PgPool) -> Option<time::OffsetDateTime> {
            sqlx::query_scalar("SELECT rebuilt_at FROM listing_source_url_totals_rebuild")
                .fetch_optional(pool)
                .await
                .unwrap()
        }

        /// Waits until the rebuild `stored` started has ended.
        async fn rebuild_ended(stored: &StoredUrlTotals) {
            tokio::time::timeout(Duration::from_secs(30), async {
                while stored.rebuilding.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the rebuild ends");
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_answer_from_the_stale_copy_while_a_slow_rebuild_runs_and_commit_it_later() {
            let pool = test_api::get_postgres_client().await;
            rebuild_unless_rebuilt_within(&pool, Duration::ZERO)
                .await
                .unwrap();
            let first = rebuilt_at(&pool).await;
            let stored = StoredUrlTotals::new(pool.clone(), Duration::ZERO);
            let stall = stall_rebuilds(&pool).await;

            let totals = tokio::time::timeout(PROMPT_ANSWER, stored.readable())
                .await
                .expect("the read does not wait for the rebuild it starts")
                .unwrap();
            let again = tokio::time::timeout(PROMPT_ANSWER, stored.readable())
                .await
                .expect("a read during the rebuild does not wait for it either")
                .unwrap();

            assert_eq!((totals, again), (UrlTotals::Stored, UrlTotals::Stored));
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(
                stored.rebuilding.load(Ordering::Acquire),
                "the rebuild still runs"
            );
            assert_eq!(rebuilt_at(&pool).await, first);
            stall.rollback().await.unwrap();
            rebuild_ended(&stored).await;
            assert!(
                rebuilt_at(&pool).await > first,
                "the slow rebuild committed"
            );
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_aggregate_live_and_start_the_first_rebuild_without_a_copy_to_read() {
            let pool = test_api::get_postgres_client().await;
            let stored = StoredUrlTotals::new(pool.clone(), URL_TOTALS_MAX_AGE);

            let totals = stored.readable().await.unwrap();

            assert_eq!(totals, UrlTotals::Aggregated);
            rebuild_ended(&stored).await;
            assert!(rebuilt_at(&pool).await.is_some());
            assert_eq!(stored.readable().await.unwrap(), UrlTotals::Stored);
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_leave_the_rebuild_to_the_console_that_holds_the_lock() {
            let pool = test_api::get_postgres_client().await;
            rebuild_unless_rebuilt_within(&pool, Duration::ZERO)
                .await
                .unwrap();
            let first = rebuilt_at(&pool).await;
            let holder = hold_rebuild_lock(&pool).await;

            let outcome = rebuild_unless_rebuilt_within(&pool, Duration::ZERO).await;

            assert_eq!(outcome.unwrap(), RebuildOutcome::RebuildingElsewhere);
            assert_eq!(rebuilt_at(&pool).await, first);
            holder.rollback().await.unwrap();
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_leave_a_copy_rebuilt_within_the_maximum_age() {
            let pool = test_api::get_postgres_client().await;
            rebuild_unless_rebuilt_within(&pool, Duration::ZERO)
                .await
                .unwrap();
            let first = rebuilt_at(&pool).await;

            let outcome = rebuild_unless_rebuilt_within(&pool, URL_TOTALS_MAX_AGE).await;

            assert_eq!(outcome.unwrap(), RebuildOutcome::AlreadyFresh);
            assert_eq!(rebuilt_at(&pool).await, first);
        }
    }
}
