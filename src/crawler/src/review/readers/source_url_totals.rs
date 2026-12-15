//! The totals of each ListingSource's live product URLs that the
//! [overview](super::listing_source_overview) shows: how many there are, how many failing, held,
//! in a conflict or due, and when they were last scraped. They are the overview's one pass over
//! every product URL. A read of all ListingSources may take them from a stored copy, which it
//! rebuilds once the copy is older than its maximum age ([`UrlTotals::Stored`]). The copy is a
//! cache of the URLs: it holds nothing they do not, any rebuild replaces it whole, and it is the
//! one table these readers write. The contract is in `docs/crawler/operations.md` (review
//! service).

use crate::scraper::removal_guard::MASS_REMOVAL_HELD_ERROR_KIND;
use sqlx::PgPool;
use std::time::Duration;

/// How old the stored totals that the console's list and first page read may grow before a read
/// rebuilds them.
pub const URL_TOTALS_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// The table the totals are stored in, one row per ListingSource with live product URLs.
const STORED_TOTALS: &str = "listing_source_url_totals";

/// The columns of a totals row, in the order [`aggregated`] selects them.
const TOTALS_COLUMNS: &str = "listing_source_id, product_urls, held_removal_urls, \
     last_successful_scrape, held_since, identity_conflict_urls, identity_conflict_since, \
     failing_page_urls, tried_page_urls, page_identity_changed_urls, scraped_1h, found_24h, \
     never_scraped, not_scraped_for_a_day, overdue_pages";

/// Advisory lock key that lets one transaction at a time rebuild the stored totals, so reads that
/// find them old together run one rebuild instead of each running their own.
const REBUILD_LOCK: i64 = 0x3378_0001;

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
    /// The stored copy, which a read first rebuilds when it is older than `max_age`.
    Stored { pool: PgPool, max_age: Duration },
}

impl UrlTotalsSource {
    /// The totals a read joins now, made readable: the stored copy is first rebuilt when it is
    /// older than its maximum age; aggregated totals need nothing.
    pub(super) async fn readable(&self) -> Result<UrlTotals, sqlx::Error> {
        match self {
            Self::Aggregated => Ok(UrlTotals::Aggregated),
            Self::Stored { pool, max_age } => {
                rebuild_if_older_than(pool, *max_age).await?;
                Ok(UrlTotals::Stored)
            }
        }
    }
}

/// Rebuilds the stored totals unless they were rebuilt within `max_age`. A read that finds them
/// old while another read rebuilds them reads the copy there is rather than hold one of the
/// console's few connections while it waits; only before the first rebuild, with no copy to read,
/// does it wait for that rebuild.
async fn rebuild_if_older_than(pool: &PgPool, max_age: Duration) -> Result<(), sqlx::Error> {
    if rebuilt_within(pool, max_age).await? {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    let rebuilds: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(REBUILD_LOCK)
        .fetch_one(&mut *transaction)
        .await?;
    if !rebuilds {
        if ever_rebuilt(&mut *transaction).await? {
            return Ok(());
        }
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(REBUILD_LOCK)
            .execute(&mut *transaction)
            .await?;
    }
    if !rebuilt_within(&mut *transaction, max_age).await? {
        rebuild(&mut transaction).await?;
    }
    transaction.commit().await
}

/// Whether the stored totals were rebuilt within `max_age` of now.
async fn rebuilt_within<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    max_age: Duration,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM listing_source_url_totals_rebuild
             WHERE rebuilt_at > NOW() - make_interval(secs => $1)
         )",
    )
    .bind(max_age.as_secs_f64())
    .fetch_one(executor)
    .await
}

/// Whether the stored totals were ever rebuilt, so that there is a copy to read.
async fn ever_rebuilt<'e>(executor: impl sqlx::PgExecutor<'e>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM listing_source_url_totals_rebuild)")
        .fetch_one(executor)
        .await
}

/// Replaces the stored totals with one pass over every live product URL and records when.
async fn rebuild(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {STORED_TOTALS}")))
        .execute(&mut **transaction)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {STORED_TOTALS} ({TOTALS_COLUMNS})
         SELECT {TOTALS_COLUMNS} FROM {totals} totals",
        totals = aggregated("$1"),
    )))
    .bind(MASS_REMOVAL_HELD_ERROR_KIND)
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO listing_source_url_totals_rebuild (singleton, rebuilt_at)
         VALUES (TRUE, NOW())
         ON CONFLICT (singleton) DO UPDATE SET rebuilt_at = EXCLUDED.rebuilt_at",
    )
    .execute(&mut **transaction)
    .await?;
    Ok(())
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

    mod rebuild {
        use super::*;
        use test_api::IntegrationTestService as _;

        /// A transaction of its own that holds the rebuild lock until it ends.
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

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_read_the_copy_there_is_while_another_read_rebuilds_it() {
            let pool = test_api::get_postgres_client().await;
            rebuild_if_older_than(&pool, Duration::ZERO).await.unwrap();
            let first = rebuilt_at(&pool).await;
            let holder = hold_rebuild_lock(&pool).await;

            tokio::time::timeout(
                Duration::from_secs(5),
                rebuild_if_older_than(&pool, Duration::ZERO),
            )
            .await
            .expect("the read does not wait for the other rebuild")
            .unwrap();

            assert_eq!(rebuilt_at(&pool).await, first);
            holder.rollback().await.unwrap();
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_wait_for_the_first_rebuild_without_a_copy_to_read() {
            let pool = test_api::get_postgres_client().await;
            let holder = hold_rebuild_lock(&pool).await;
            let read = tokio::spawn({
                let pool = pool.clone();
                async move { rebuild_if_older_than(&pool, Duration::ZERO).await }
            });

            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(!read.is_finished(), "the read waits for the lock");
            holder.rollback().await.unwrap();

            read.await.unwrap().unwrap();
            assert!(rebuilt_at(&pool).await.is_some());
        }
    }
}
