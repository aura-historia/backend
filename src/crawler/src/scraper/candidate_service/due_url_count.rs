//! The count of the URLs due for scraping that each scraper pass reports (`ScraperDueUrls`,
//! `docs/crawler/operations.md#metrics-and-alarms`), by the same eligibility rule as candidate
//! selection.

use sqlx::PgPool;

/// The count over the due URLs of the scrapable sources, `$count` being its select list and
/// `$urls` how it reads `listing_source_urls su`. Binds `$1` and `$2` as [`scrapable_sources_cte`]
/// does.
macro_rules! due_url_count_query {
    ($count:literal, $urls:literal) => {
        concat!(
            scrapable_sources_cte!(),
            "\n    SELECT ",
            $count,
            "\n    FROM scrapable_sources s\n    JOIN ",
            $urls,
            " ON su.listing_source_id = s.listing_source_id\n    WHERE ",
            due_url_conditions!()
        )
    };
}

const EXACT_DUE_URL_COUNT_QUERY: &str = due_url_count_query!("COUNT(*)", "listing_source_urls su");

/// Binds `$3`, the percentage of the table's pages to read.
const SAMPLED_DUE_URL_COUNT_QUERY: &str = due_url_count_query!(
    "round(COUNT(*) * 100 / $3::float8)::bigint",
    "listing_source_urls su TABLESAMPLE SYSTEM ($3)"
);

/// The size of `listing_source_urls` up to which every due URL is counted: 1 GiB.
const EXACT_COUNT_MAX_TABLE_BYTES: i64 = 1 << 30;

/// The percentage of the table's pages a sampled count reads.
const SAMPLED_PAGE_PERCENT: f32 = 1.0;

/// How the due URLs are counted. Each scraper pass counts them, and an exact count reads every
/// page of `listing_source_urls`: at nine million URLs, 9 GB every pass (#3321). A large table is
/// therefore sampled, which estimates the gauge within a few percent from a hundredth of the reads.
#[derive(Debug, Clone, Copy, PartialEq)]
enum DueUrlCount {
    /// Reads every due URL.
    Exact,
    /// Reads about `page_percent` of the table's pages, chosen at random, and scales the due URLs
    /// on them by the share it read.
    Sampled { page_percent: f32 },
}

impl DueUrlCount {
    /// The count for a `listing_source_urls` table of `table_bytes`.
    fn for_table_bytes(table_bytes: i64) -> Self {
        if table_bytes <= EXACT_COUNT_MAX_TABLE_BYTES {
            Self::Exact
        } else {
            Self::Sampled {
                page_percent: SAMPLED_PAGE_PERCENT,
            }
        }
    }
}

/// Counts the URLs due for scraping, exactly while `listing_source_urls` is small and as a
/// [sampled](DueUrlCount::Sampled) estimate once it is large; `max_llm_calls_per_listing_source`
/// is the per-ListingSource LLM call cap candidate selection applies.
pub(super) async fn count_due_urls(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
) -> Result<u64, sqlx::Error> {
    let table_bytes: i64 = sqlx::query_scalar("SELECT pg_relation_size('listing_source_urls')")
        .fetch_one(pool)
        .await?;
    count_due_urls_by(
        pool,
        max_llm_calls_per_listing_source,
        DueUrlCount::for_table_bytes(table_bytes),
    )
    .await
}

async fn count_due_urls_by(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
    method: DueUrlCount,
) -> Result<u64, sqlx::Error> {
    let no_excluded_sources = Vec::<uuid::Uuid>::new();
    let count: i64 = match method {
        DueUrlCount::Exact => {
            // Walking `idx_listing_source_urls_scrape_due_since` in key order fetches the due URLs
            // in random table order, which the production planner settings
            // (`random_page_cost = 1.1`) prefer and which takes about twice as long on a backlog
            // of millions as a bitmap scan of the same index, which fetches them in table order.
            // The setting ends with this transaction.
            let mut transaction = pool.begin().await?;
            sqlx::query("SET LOCAL enable_indexscan = off")
                .execute(&mut *transaction)
                .await?;
            let count = sqlx::query_scalar(EXACT_DUE_URL_COUNT_QUERY)
                .bind(max_llm_calls_per_listing_source)
                .bind(&no_excluded_sources)
                .fetch_one(&mut *transaction)
                .await?;
            transaction.commit().await?;
            count
        }
        DueUrlCount::Sampled { page_percent } => {
            sqlx::query_scalar(SAMPLED_DUE_URL_COUNT_QUERY)
                .bind(max_llm_calls_per_listing_source)
                .bind(&no_excluded_sources)
                .bind(page_percent)
                .fetch_one(pool)
                .await?
        }
    };
    u64::try_from(count).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

#[cfg(test)]
mod tests {
    use super::*;

    mod count_method {
        use super::*;

        #[test]
        fn should_count_exactly_when_the_table_is_at_most_a_gibibyte() {
            assert_eq!(DueUrlCount::for_table_bytes(0), DueUrlCount::Exact);
            assert_eq!(
                DueUrlCount::for_table_bytes(EXACT_COUNT_MAX_TABLE_BYTES),
                DueUrlCount::Exact
            );
        }

        #[test]
        fn should_sample_a_hundredth_of_the_pages_when_the_table_is_larger() {
            assert_eq!(
                DueUrlCount::for_table_bytes(EXACT_COUNT_MAX_TABLE_BYTES + 1),
                DueUrlCount::Sampled { page_percent: 1.0 }
            );
        }
    }

    mod sampled_count {
        use super::*;
        use test_api::IntegrationTestService as _;

        /// A sample of every page reads every due URL, so it must equal the exact count: the
        /// sampled query applies the same eligibility rule and scales by the share it read.
        #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
        async fn should_equal_the_exact_count_when_it_samples_every_page() {
            let pool = test_api::get_postgres_client().await;
            seed_source_with_urls(&pool).await;

            let exact = count_due_urls_by(&pool, i64::MAX, DueUrlCount::Exact)
                .await
                .unwrap();
            let sampled = count_due_urls_by(
                &pool,
                i64::MAX,
                DueUrlCount::Sampled {
                    page_percent: 100.0,
                },
            )
            .await
            .unwrap();

            assert_eq!(exact, 2);
            assert_eq!(sampled, exact);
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
