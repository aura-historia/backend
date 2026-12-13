//! The count of the URLs due for scraping that each scraper pass reports (`ScraperDueUrls`,
//! `docs/crawler/operations.md#metrics-and-alarms`), by the same eligibility rule as candidate
//! selection.

use sqlx::PgPool;

const DUE_SCRAPER_URL_COUNT_QUERY: &str = concat!(
    scrapable_sources_cte!(),
    r#"
    SELECT COUNT(*)
    FROM scrapable_sources s
    JOIN listing_source_urls su ON su.listing_source_id = s.listing_source_id
    WHERE "#,
    due_url_conditions!()
);

/// Counts the URLs due for scraping; `max_llm_calls_per_listing_source` is the per-ListingSource
/// LLM call cap candidate selection applies.
pub(super) async fn count_due_urls(
    pool: &PgPool,
    max_llm_calls_per_listing_source: i64,
) -> Result<u64, sqlx::Error> {
    // The count visits every due URL. Walking `idx_listing_source_urls_scrape_due_since` in
    // key order fetches them in random table order, which the production planner settings
    // (`random_page_cost = 1.1`) prefer and which takes about twice as long on a backlog of
    // millions as a bitmap scan of the same index, which fetches them in table order. The
    // setting ends with this transaction.
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL enable_indexscan = off")
        .execute(&mut *transaction)
        .await?;
    let count: i64 = sqlx::query_scalar(DUE_SCRAPER_URL_COUNT_QUERY)
        .bind(max_llm_calls_per_listing_source)
        .bind(Vec::<uuid::Uuid>::new())
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    u64::try_from(count).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}
