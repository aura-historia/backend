//! The count of the URLs due for scraping that each scraper pass reports (`ScraperDueUrls`,
//! `docs/crawler/operations.md#metrics-and-alarms`), by the same eligibility rule as candidate
//! selection.

use sqlx::PgPool;

/// The count of the due URLs of the scrapable sources, `$urls` being how it reads
/// `listing_source_urls su`. Binds `$1` and `$2` as [`scrapable_sources_cte`] does.
macro_rules! due_url_count_query {
    ($urls:literal) => {
        concat!(
            scrapable_sources_cte!(),
            "\n    SELECT COUNT(*)\n    FROM scrapable_sources s\n    JOIN ",
            $urls,
            " ON su.listing_source_id = s.listing_source_id\n    WHERE ",
            due_url_conditions!()
        )
    };
}

const EXACT_DUE_URL_COUNT_QUERY: &str = due_url_count_query!("listing_source_urls su");

/// The count of the due URLs of the scrapable sources, read source by source: each source's due
/// URLs are one range of `idx_listing_source_urls_scrape_due`, so the count reads the due URLs of
/// the scrapable sources and no others. Binds `$1` and `$2` as [`scrapable_sources_cte`] does.
const PER_SOURCE_DUE_URL_COUNT_QUERY: &str = concat!(
    scrapable_sources_cte!(),
    "\n    SELECT COALESCE(SUM(due.urls), 0)::BIGINT\n    FROM scrapable_sources s\n    \
     CROSS JOIN LATERAL (\n        SELECT COUNT(*) AS urls\n        \
     FROM listing_source_urls su\n        \
     WHERE su.listing_source_id = s.listing_source_id\n          AND ",
    due_url_conditions!(),
    "\n    ) due"
);

/// Binds `$3`, the percentage of the table's pages to read.
const SAMPLED_DUE_URL_COUNT_QUERY: &str =
    due_url_count_query!("listing_source_urls su TABLESAMPLE SYSTEM ($3)");

/// The size of `listing_source_urls` up to which every due URL is counted: 1 GiB.
const EXACT_COUNT_MAX_TABLE_BYTES: i64 = 1 << 30;

/// The percentage of the table's pages a sampled count reads.
const SAMPLED_PAGE_PERCENT: f32 = 1.0;

/// The due URLs a sample must find for its estimate to stand: at a 1 % sample, a backlog of
/// about 100,000. A sample that finds fewer would swing by tens of percent from pass to pass,
/// and an exact count of so few due URLs reads only the pages that hold them.
const MIN_SAMPLED_DUE_URLS: u64 = 1_000;

/// Counts the URLs due for scraping; `max_llm_calls_per_listing_source` is the per-ListingSource
/// LLM call cap candidate selection applies. Each scraper pass counts them, and an exact count
/// reads every page of `listing_source_urls` that holds a due URL: with a backlog of millions,
/// every page of the table, 9 GB at nine million URLs (#3321). Once the table is larger than
/// [`EXACT_COUNT_MAX_TABLE_BYTES`], the count therefore reads a random [`SAMPLED_PAGE_PERCENT`] of
/// its pages and scales the due URLs on them up; when that sample finds too few to estimate from,
/// it counts exactly, reading only the due URLs of the scrapable sources
/// ([`DueUrlRead::PerSource`]).
pub(super) async fn count_due_urls(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
) -> Result<u64, sqlx::Error> {
    let table_bytes: i64 = sqlx::query_scalar("SELECT pg_relation_size('listing_source_urls')")
        .fetch_one(pool)
        .await?;
    if !samples_table_of(table_bytes) {
        return count_every_due_url(pool, max_llm_calls_per_listing_source, DueUrlRead::Planned)
            .await;
    }
    let sampled =
        count_sampled_due_urls(pool, max_llm_calls_per_listing_source, SAMPLED_PAGE_PERCENT)
            .await?;
    match estimate_from_sample(sampled, SAMPLED_PAGE_PERCENT) {
        Some(estimate) => Ok(estimate),
        None => {
            count_every_due_url(
                pool,
                max_llm_calls_per_listing_source,
                DueUrlRead::PerSource,
            )
            .await
        }
    }
}

/// How an exact count reads the due URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DueUrlRead {
    /// Joined to the scrapable sources as the planner chooses: a table of at most
    /// [`EXACT_COUNT_MAX_TABLE_BYTES`] is read quickly either way. Walking an index of the due
    /// URLs in key order would fetch them in random table order, which the production planner
    /// settings (`random_page_cost = 1.1`) prefer and which takes about twice as long on a
    /// backlog of millions as a scan that fetches them in table order, so this read walks none.
    Planned,
    /// Source by source ([`PER_SOURCE_DUE_URL_COUNT_QUERY`]), once a sample of a larger table
    /// found few due URLs. The planner cannot tell how few: it ignores the statistics of a
    /// partial index's expression and assumes a third of the rows match a range on it, so the
    /// joined count read the whole table for a backlog of thousands, about five times longer
    /// than reading those URLs alone, and an index of every source's due URLs would also read
    /// the due URLs of the disabled ones (#3378). For a backlog of millions the whole table is
    /// faster, which the sample rules out here.
    PerSource,
}

impl DueUrlRead {
    fn query(self) -> &'static str {
        match self {
            Self::Planned => EXACT_DUE_URL_COUNT_QUERY,
            Self::PerSource => PER_SOURCE_DUE_URL_COUNT_QUERY,
        }
    }

    /// The planner settings of the count's transaction.
    fn settings(self) -> &'static [&'static str] {
        match self {
            Self::Planned => &["SET LOCAL enable_indexscan = off"],
            Self::PerSource => &[],
        }
    }
}

/// Whether the due URLs of a `listing_source_urls` table of `table_bytes` are estimated from a
/// sample before they are counted exactly.
fn samples_table_of(table_bytes: i64) -> bool {
    table_bytes > EXACT_COUNT_MAX_TABLE_BYTES
}

/// The due URLs of the whole table that `sampled` due URLs on `page_percent` of its pages stand
/// for, or `None` when the sample found fewer than [`MIN_SAMPLED_DUE_URLS`].
fn estimate_from_sample(sampled: u64, page_percent: f32) -> Option<u64> {
    (sampled >= MIN_SAMPLED_DUE_URLS)
        .then(|| (sampled as f64 * 100.0 / f64::from(page_percent)).round() as u64)
}

/// Counts every due URL, reading them as `read` says; its settings end with the count's
/// transaction.
async fn count_every_due_url(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
    read: DueUrlRead,
) -> Result<u64, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    for setting in read.settings() {
        sqlx::query(*setting).execute(&mut *transaction).await?;
    }
    let count: i64 = sqlx::query_scalar(read.query())
        .bind(max_llm_calls_per_listing_source)
        .bind(Vec::<uuid::Uuid>::new())
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    u64::try_from(count).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

/// The due URLs on a random `page_percent` of the table's pages, unscaled.
async fn count_sampled_due_urls(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
    page_percent: f32,
) -> Result<u64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(SAMPLED_DUE_URL_COUNT_QUERY)
        .bind(max_llm_calls_per_listing_source)
        .bind(Vec::<uuid::Uuid>::new())
        .bind(page_percent)
        .fetch_one(pool)
        .await?;
    u64::try_from(count).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod estimate {
        use super::*;

        #[test]
        fn should_read_a_small_backlog_source_by_source() {
            let per_source = DueUrlRead::PerSource.query();

            assert!(per_source.contains("WHERE su.listing_source_id = s.listing_source_id"));
            assert!(per_source.contains("CROSS JOIN LATERAL"));
            assert!(DueUrlRead::PerSource.settings().is_empty());
            assert_eq!(
                DueUrlRead::Planned.settings(),
                ["SET LOCAL enable_indexscan = off"]
            );
        }

        #[test]
        fn should_count_exactly_without_a_sample_when_the_table_is_at_most_a_gibibyte() {
            assert!(!samples_table_of(0));
            assert!(!samples_table_of(EXACT_COUNT_MAX_TABLE_BYTES));
        }

        #[test]
        fn should_sample_first_when_the_table_is_larger_than_a_gibibyte() {
            assert!(samples_table_of(EXACT_COUNT_MAX_TABLE_BYTES + 1));
        }

        #[test]
        fn should_scale_the_sampled_due_urls_by_the_share_of_pages_read() {
            assert_eq!(estimate_from_sample(1_234, 1.0), Some(123_400));
            assert_eq!(estimate_from_sample(1_234, 50.0), Some(2_468));
            assert_eq!(estimate_from_sample(1_234, 100.0), Some(1_234));
        }

        #[test]
        fn should_estimate_nothing_when_the_sample_found_too_few_due_urls() {
            assert_eq!(estimate_from_sample(MIN_SAMPLED_DUE_URLS - 1, 1.0), None);
            assert_eq!(estimate_from_sample(0, 1.0), None);
            assert_eq!(
                estimate_from_sample(MIN_SAMPLED_DUE_URLS, 1.0),
                Some(MIN_SAMPLED_DUE_URLS * 100)
            );
        }
    }

    mod sampled_count {
        use super::*;
        use test_api::IntegrationTestService as _;

        /// A sample of every page finds every due URL, so it must equal the exact count: the
        /// sampled query applies the same eligibility rule.
        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_equal_the_exact_count_when_it_samples_every_page() {
            let pool = test_api::get_postgres_client().await;
            seed_source_with_urls(&pool).await;

            let exact = count_every_due_url(&pool, i64::MAX, DueUrlRead::Planned)
                .await
                .unwrap();
            let sampled = count_sampled_due_urls(&pool, i64::MAX, 100.0)
                .await
                .unwrap();

            assert_eq!(exact, 2);
            assert_eq!(sampled, exact);
        }

        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_count_the_same_due_urls_source_by_source() {
            let pool = test_api::get_postgres_client().await;
            seed_source_with_urls(&pool).await;

            let per_source = count_every_due_url(&pool, i64::MAX, DueUrlRead::PerSource)
                .await
                .unwrap();

            assert_eq!(per_source, 2);
        }

        /// One scrapable source with three product URLs, one of them scraped just now and so not
        /// due.
        async fn seed_source_with_urls(pool: &PgPool) {
            let listing_source_id = uuid::Uuid::now_v7();
            sqlx::query(
                "INSERT INTO listing_sources \
                     (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
                      crawl_root_url, crawl_host) \
                 VALUES ($1, 'Sampled count', 'sampled-count', TRUE, \
                         'https://sampled-count.example/', 'sampled-count.example')",
            )
            .bind(listing_source_id)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO listing_source_urls \
                     (listing_source_id, url, url_class, raw_source_record_key, last_scraped) \
                 SELECT $1, 'https://sampled-count.example/p/' || n, 'product', 'key-' || n, \
                        CASE WHEN n = 3 THEN NOW() END \
                 FROM generate_series(1, 3) AS n",
            )
            .bind(listing_source_id)
            .execute(pool)
            .await
            .unwrap();
        }
    }
}
