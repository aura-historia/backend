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
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;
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

/// How long one statement of a rebuild may run before Postgres cancels it and the rebuild rolls
/// back. No request deadline bounds a rebuild.
const REBUILD_STATEMENT_TIMEOUT: &str = "10min";

/// How long a whole rebuild may take before its task gives it up, above its statement timeout for
/// each of its long statements, so a rebuild stuck where no statement runs, such as on a
/// connection that stopped answering, ends too and lets a later read start another.
const REBUILD_TIMEOUT: Duration = Duration::from_secs(25 * 60);

/// How long the read that starts a rebuild waits for it before it answers from the copy there
/// is, so a small catalogue's rebuild still shows at once.
const REBUILD_ANSWER_WAIT: Duration = Duration::from_secs(2);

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
    /// Every clone of a reader shares the console's rebuilds.
    rebuilds: Arc<Mutex<Rebuilds>>,
}

impl StoredUrlTotals {
    /// The copy in `pool`, which reads have rebuilt once it is older than `max_age`.
    pub(super) fn new(pool: PgPool, max_age: Duration) -> Self {
        Self {
            pool,
            max_age,
            rebuilds: Arc::default(),
        }
    }

    /// The totals a read joins now: the stored copy, however old, or, while no rebuild has left a
    /// copy, the totals aggregated live. A read that finds the copy older than its maximum age
    /// starts a rebuild and waits at most [`REBUILD_ANSWER_WAIT`] for it: a rebuild is a pass over
    /// every product URL that can outlast the console's request deadline, which would cancel and
    /// roll it back (#3409). A read that finds no copy waits for the rebuild it starts or that
    /// runs, as long as its request lasts, rather than run a second such pass live beside it.
    /// Either wait leaves the rebuild running when the request ends.
    async fn readable(&self) -> Result<UrlTotals, sqlx::Error> {
        let mut copy = stored_copy(&self.pool, self.max_age).await?;
        if copy != StoredCopy::Fresh && self.wait_for_rebuild(copy).await {
            copy = stored_copy(&self.pool, self.max_age).await?;
        }
        Ok(match copy {
            StoredCopy::Missing => UrlTotals::Aggregated,
            StoredCopy::Stale | StoredCopy::Fresh => UrlTotals::Stored,
        })
    }

    /// Starts a rebuild of a `copy` that is not fresh and waits for one as [`Self::readable`]
    /// says, answering whether the rebuild ended within the wait.
    async fn wait_for_rebuild(&self, copy: StoredCopy) -> bool {
        let started = self.start_rebuild();
        match (copy, started) {
            (StoredCopy::Missing, started) => match started.or_else(|| self.running_rebuild()) {
                Some(mut ended) => ended.changed().await.is_err(),
                None => false,
            },
            (_, Some(mut ended)) => tokio::time::timeout(REBUILD_ANSWER_WAIT, ended.changed())
                .await
                .is_ok(),
            (_, None) => false,
        }
    }

    /// Rebuilds the copy on a task of its own, unless [`Rebuilds::claim`] refuses, answering what
    /// closes when that task ends.
    fn start_rebuild(&self) -> Option<watch::Receiver<()>> {
        let ended = lock(&self.rebuilds).claim(Instant::now())?;
        let receiver = ended.subscribe();
        let running = RunningRebuild {
            rebuilds: Arc::clone(&self.rebuilds),
            max_age: self.max_age,
            _ended: ended,
        };
        let pool = self.pool.clone();
        let max_age = self.max_age;
        tokio::spawn(async move {
            let _running = running;
            let started = Instant::now();
            let outcome = tokio::time::timeout(
                REBUILD_TIMEOUT,
                rebuild_unless_rebuilt_within(&pool, max_age),
            )
            .await
            .map_or(Err(RebuildFailure::TimedOut), |rebuilt| {
                rebuilt.map_err(RebuildFailure::from)
            });
            log_rebuild(&outcome, started.elapsed());
        });
        Some(receiver)
    }

    /// What closes when the rebuild this console runs ends, none while it runs none.
    fn running_rebuild(&self) -> Option<watch::Receiver<()>> {
        lock(&self.rebuilds)
            .running
            .clone()
            .filter(|ended| ended.has_changed().is_ok())
    }
}

/// The rebuild a console's task runs. Dropped when that task ends, however it ends, including a
/// panic or a stopped runtime, it records the end before it closes what reads wait on, so the
/// next rebuild is spaced after every one and a read that saw it end cannot start another early.
struct RunningRebuild {
    rebuilds: Arc<Mutex<Rebuilds>>,
    max_age: Duration,
    _ended: watch::Sender<()>,
}

impl Drop for RunningRebuild {
    fn drop(&mut self) {
        lock(&self.rebuilds).ended(Instant::now(), self.max_age);
    }
}

/// The rebuilds of the stored copy one console runs: one at a time, and each a maximum age after
/// the last ended, so a rebuild that fails, or takes longer than the maximum age and leaves an
/// old copy, is not repeated back to back while the console is read.
#[derive(Debug, Default)]
struct Rebuilds {
    /// Closes when the task of the latest rebuild ends, however it ends.
    running: Option<watch::Receiver<()>>,
    /// The earliest the next rebuild starts.
    next_start: Option<Instant>,
}

impl Rebuilds {
    /// Claims a rebuild at `now`, answering the sender whose drop tells that it ended, unless a
    /// rebuild runs or the next may not start yet.
    fn claim(&mut self, now: Instant) -> Option<watch::Sender<()>> {
        let running = self
            .running
            .as_ref()
            .is_some_and(|ended| ended.has_changed().is_ok());
        if running || self.next_start.is_some_and(|next_start| now < next_start) {
            return None;
        }
        let (ended, receiver) = watch::channel(());
        self.running = Some(receiver);
        Some(ended)
    }

    /// Records that a rebuild ended at `at`, so the next starts `max_age` later.
    fn ended(&mut self, at: Instant, max_age: Duration) {
        self.next_start = Some(at + max_age);
    }
}

/// The console's rebuilds, also after a task panicked while holding them: they hold no invariant
/// a panic could break halfway.
fn lock(rebuilds: &Mutex<Rebuilds>) -> std::sync::MutexGuard<'_, Rebuilds> {
    rebuilds.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Why a rebuild left the stored totals as they were.
#[derive(Debug, thiserror::Error)]
enum RebuildFailure {
    #[error("rebuilding the stored URL totals failed")]
    Database(#[from] sqlx::Error),
    #[error("rebuilding the stored URL totals took longer than {REBUILD_TIMEOUT:?}")]
    TimedOut,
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
fn log_rebuild(outcome: &Result<RebuildOutcome, RebuildFailure>, duration: Duration) {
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
            "Cannot rebuild the stored URL totals; reads answer from the copy there is, and a read starts another rebuild once the maximum age has passed since this one ended"
        ),
    }
}

/// Replaces the stored totals with one pass over every live product URL, records when and answers
/// how many ListingSources it stored totals of.
async fn rebuild(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<u64, sqlx::Error> {
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(REBUILD_STATEMENT_TIMEOUT)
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

    mod rebuilds {
        use super::*;

        #[test]
        fn should_start_no_rebuild_while_one_runs() {
            let mut rebuilds = Rebuilds::default();
            let now = Instant::now();

            let running = rebuilds.claim(now);

            assert!(running.is_some());
            assert!(rebuilds.claim(now).is_none());
        }

        #[test]
        fn should_start_the_next_rebuild_a_maximum_age_after_the_last_ended() {
            let mut rebuilds = Rebuilds::default();
            let ended_at = Instant::now();
            drop(rebuilds.claim(ended_at));
            rebuilds.ended(ended_at, URL_TOTALS_MAX_AGE);

            assert!(rebuilds.claim(ended_at + URL_TOTALS_MAX_AGE / 2).is_none());
            assert!(rebuilds.claim(ended_at + URL_TOTALS_MAX_AGE).is_some());
        }

        #[test]
        fn should_space_the_next_rebuild_after_a_task_that_ended_without_finishing() {
            let rebuilds = Arc::new(Mutex::new(Rebuilds::default()));
            let ended = lock(&rebuilds).claim(Instant::now()).unwrap();
            let running = RunningRebuild {
                rebuilds: Arc::clone(&rebuilds),
                max_age: URL_TOTALS_MAX_AGE,
                _ended: ended,
            };

            drop(running);

            let now = Instant::now();
            assert!(lock(&rebuilds).claim(now).is_none());
            assert!(lock(&rebuilds).claim(now + URL_TOTALS_MAX_AGE).is_some());
        }
    }

    mod rebuild {
        use super::*;
        use test_api::IntegrationTestService as _;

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

        async fn rebuilt_at(pool: &PgPool) -> Option<time::OffsetDateTime> {
            sqlx::query_scalar("SELECT rebuilt_at FROM listing_source_url_totals_rebuild")
                .fetch_optional(pool)
                .await
                .unwrap()
        }

        /// Waits until the latest rebuild `stored` started has ended.
        async fn rebuild_ended(stored: &StoredUrlTotals) {
            let running = lock(&stored.rebuilds).running.clone();
            if let Some(mut ended) = running {
                tokio::time::timeout(Duration::from_secs(30), ended.changed())
                    .await
                    .expect("the rebuild ends")
                    .expect_err("the rebuild closes rather than sends");
            }
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_aggregate_live_until_the_first_rebuild_leaves_a_copy() {
            let pool = test_api::get_postgres_client().await;
            let stored = StoredUrlTotals::new(pool.clone(), Duration::ZERO);
            let holder = hold_rebuild_lock(&pool).await;

            let without_copy = stored.readable().await.unwrap();
            holder.rollback().await.unwrap();
            rebuild_ended(&stored).await;
            stored.readable().await.unwrap();
            rebuild_ended(&stored).await;

            assert_eq!(without_copy, UrlTotals::Aggregated);
            assert!(rebuilt_at(&pool).await.is_some());
            assert_eq!(stored.readable().await.unwrap(), UrlTotals::Stored);
            rebuild_ended(&stored).await;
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
        async fn should_bound_the_statements_of_the_rebuild_alone() {
            let pool = test_api::get_postgres_client().await;
            let mut connection = pool.acquire().await.unwrap();
            let before: String = sqlx::query_scalar("SHOW statement_timeout")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            let mut transaction = sqlx::Connection::begin(&mut *connection).await.unwrap();

            rebuild(&mut transaction).await.unwrap();
            let during: String = sqlx::query_scalar("SHOW statement_timeout")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            transaction.commit().await.unwrap();
            let after: String = sqlx::query_scalar("SHOW statement_timeout")
                .fetch_one(&mut *connection)
                .await
                .unwrap();

            assert_eq!(during, REBUILD_STATEMENT_TIMEOUT);
            assert_eq!(after, before);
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
