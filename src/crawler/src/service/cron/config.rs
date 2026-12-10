use crate::network::politeness::{DEFAULT_SHOPIFY_MIN_SPACING, PolitenessSettings};
use crate::scraper::scraper_service::{
    DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE, DEFAULT_SCHEMA_SEED_PAGES, ScraperAutoThrottleConfig,
};
use crate::spider::discovery::website_spider::CrawlerConfig as SpiderCrawlerConfig;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::num::NonZeroUsize;
use std::time::Duration;

/// The scrape batches of one listed shared platform or edge other than Shopify a pass runs at
/// once. Each of its shops' request starts are at least the scraper's one-second minimum delay
/// apart and the platforms' groups space request starts by 250 ms, so a fifth batch would only
/// wait in the group, holding a slot the shops of other groups need.
pub const DEFAULT_SHARED_GROUP_BATCHES: NonZeroUsize = NonZeroUsize::new(4).unwrap();

/// The scrape batches of Shopify's shops a pass runs at once unless
/// [`CrawlerCronConfig::shopify_scraper_batches`] tunes it. One Shopify shop's request starts are
/// the platform's 1.5-second shop delay apart and the group spaces starts by 250 ms, so six
/// batches keep the group's queue busy and a seventh would only wait in it.
pub const DEFAULT_SHOPIFY_SCRAPER_BATCHES: NonZeroUsize = NonZeroUsize::new(6).unwrap();

/// The wall-clock budget of one scraper batch unless [`CrawlerCronConfig::scraper_batch_time_budget`]
/// tunes it.
pub const DEFAULT_SCRAPER_BATCH_TIME_BUDGET: Duration = Duration::from_mins(5);

#[derive(Clone)]
pub struct CrawlerCronConfig {
    pub spider_interval: Duration,
    pub scraper_interval: Duration,
    pub listing_source_sync_interval: Duration,
    /// Pause between live schema audit passes, which run in `agent` authoring mode only
    /// (`service::schema_audit`).
    pub schema_audit_interval: Duration,
    /// Optional number of ListingSources fetched per scraper scheduler refill.
    /// Defaults to scraper concurrency.
    pub scraper_batch_size: Option<usize>,
    /// Maximum URLs fetched per selected scraper ListingSource.
    pub scraper_urls_per_source: i64,
    /// Wall-clock budget for one scraper batch. URLs left when it runs out
    /// stay eligible for a later pass, so a slow ListingSource (a long robots.txt
    /// `Crawl-delay`, say) cannot hold its scraper slot for the whole pass.
    pub scraper_batch_time_budget: Duration,
    /// Number of scraped products to accumulate before flush.
    pub push_batch_size: usize,
    /// Maximum product messages buffered between scraper workers and the
    /// single product-push collector.
    pub push_queue_capacity: usize,
    /// Maximum age of the oldest item in a partial product-push batch.
    pub push_max_batch_age: Duration,
    /// Maximum number of ListingSources whose raw observations one product-push batch submits
    /// to the ingestion queue in parallel.
    pub push_max_concurrency: usize,
    pub spider_concurrency: usize,
    /// Wall-clock budget of one spider crawl, before an extended crawl's factor or a robots.txt
    /// `Crawl-delay` raises it (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
    pub spider_crawl_budget: Duration,
    /// Per-site in-flight crawl limit for spider::Website.
    pub spider_site_concurrency_limit: usize,
    pub scraper_concurrency: usize,
    pub spider_classify_threshold: usize,
    /// Number of pages used to seed first-time schema generation per ListingSource.
    /// `1` means current page only; higher values fetch additional random
    /// product pages on schema cache miss.
    pub scraper_schema_seed_pages: usize,
    /// How many scrape batches of Shopify's shops a pass runs at once, [`DEFAULT_SHOPIFY_SCRAPER_BATCHES`]
    /// by default; every other listed shared platform runs [`DEFAULT_SHARED_GROUP_BATCHES`] (`docs/crawler/networking.md#politeness-groups`).
    pub shopify_scraper_batches: NonZeroUsize,
    /// The spacing between request starts every Shopify shop together never drops below.
    pub shopify_min_spacing: Duration,
    /// Minimum delay before scraper requests for the same domain.
    pub scraper_domain_delay: Duration,
    /// Desired average in-flight scraper requests per domain for adaptive pacing.
    pub scraper_auto_throttle_target_concurrency: f64,
    /// Maximum adaptive delay before scraper requests for a slow domain.
    pub scraper_auto_throttle_max_delay: Duration,
    /// Smoothing factor for per-domain scraper fetch latency.
    pub scraper_auto_throttle_alpha: f64,
    /// Hard per-ListingSource budget for schema-generation LLM calls.
    pub scraper_max_llm_calls_per_listing_source: i64,
    /// Maximum Postgres connections for crawler queries.
    pub db_max_connections: Option<u32>,
}

impl Default for CrawlerCronConfig {
    fn default() -> Self {
        Self {
            spider_interval: Duration::from_secs(600), // 10 minutes
            scraper_interval: Duration::from_secs(60), // 1 minute
            listing_source_sync_interval: Duration::from_secs(10800), // 3 hours
            schema_audit_interval: Duration::from_secs(900), // 15 minutes
            scraper_batch_size: None,
            scraper_urls_per_source: 100,
            scraper_batch_time_budget: DEFAULT_SCRAPER_BATCH_TIME_BUDGET,
            push_batch_size: 25,
            push_queue_capacity: 100,
            push_max_batch_age: Duration::from_secs(5),
            push_max_concurrency: 4,
            spider_concurrency: 3,
            spider_crawl_budget: SpiderCrawlerConfig::default().max_crawl_duration,
            spider_site_concurrency_limit: 8,
            scraper_concurrency: 10,
            spider_classify_threshold: 200,
            scraper_schema_seed_pages: DEFAULT_SCHEMA_SEED_PAGES,
            shopify_scraper_batches: DEFAULT_SHOPIFY_SCRAPER_BATCHES,
            shopify_min_spacing: DEFAULT_SHOPIFY_MIN_SPACING,
            scraper_domain_delay: Duration::from_secs(1),
            scraper_auto_throttle_target_concurrency: 2.0,
            scraper_auto_throttle_max_delay: Duration::from_secs(10),
            scraper_auto_throttle_alpha: 0.15,
            scraper_max_llm_calls_per_listing_source: DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
            db_max_connections: None,
        }
    }
}

impl CrawlerCronConfig {
    pub fn effective_push_batch_size(&self) -> usize {
        self.push_batch_size.max(1)
    }

    pub fn effective_push_queue_capacity(&self) -> usize {
        self.push_queue_capacity.max(1)
    }

    pub fn effective_push_max_batch_age(&self) -> Duration {
        self.push_max_batch_age.max(Duration::from_millis(1))
    }

    pub fn effective_push_max_concurrency(&self) -> usize {
        self.push_max_concurrency.max(1)
    }

    /// `db_max_connections`, by default the spider and scraper concurrency plus 10, saturating
    /// so that a concurrency set too high is refused by Postgres instead of truncated here.
    pub fn effective_db_max_connections(&self) -> u32 {
        self.db_max_connections.unwrap_or_else(|| {
            let default = self
                .spider_concurrency
                .saturating_add(self.scraper_concurrency)
                .saturating_add(10);
            u32::try_from(default).unwrap_or(u32::MAX)
        })
    }

    pub fn spider_website_config(&self) -> SpiderCrawlerConfig {
        SpiderCrawlerConfig {
            concurrency_limit: self.spider_site_concurrency_limit,
            max_crawl_duration: self.spider_crawl_budget,
            ..SpiderCrawlerConfig::default()
        }
    }

    pub fn scraper_auto_throttle_config(&self) -> ScraperAutoThrottleConfig {
        ScraperAutoThrottleConfig {
            target_concurrency: self.scraper_auto_throttle_target_concurrency,
            min_delay: self.scraper_domain_delay,
            max_delay: self.scraper_auto_throttle_max_delay,
            alpha: self.scraper_auto_throttle_alpha,
            enabled: true,
            politeness: PolitenessSettings {
                shopify_min_spacing: self.shopify_min_spacing,
            },
        }
    }

    pub fn effective_scraper_batch_size(&self) -> usize {
        self.scraper_batch_size
            .unwrap_or(self.scraper_concurrency)
            .max(1)
    }

    pub async fn connect_pool(&self, url: &str) -> Result<PgPool, sqlx::Error> {
        PgPoolOptions::new()
            .max_connections(self.effective_db_max_connections())
            .acquire_timeout(Duration::from_secs(30))
            .connect(url)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_clamp_push_limits_to_non_zero_values() {
        let config = CrawlerCronConfig {
            push_batch_size: 0,
            push_queue_capacity: 0,
            push_max_batch_age: Duration::ZERO,
            push_max_concurrency: 0,
            ..CrawlerCronConfig::default()
        };

        assert_eq!(config.effective_push_batch_size(), 1);
        assert_eq!(config.effective_push_queue_capacity(), 1);
        assert_eq!(
            config.effective_push_max_batch_age(),
            Duration::from_millis(1)
        );
        assert_eq!(config.effective_push_max_concurrency(), 1);
    }

    #[test]
    fn should_size_the_pool_by_concurrency_unless_set() {
        let config = |spider_concurrency, scraper_concurrency, db_max_connections| {
            CrawlerCronConfig {
                spider_concurrency,
                scraper_concurrency,
                db_max_connections,
                ..CrawlerCronConfig::default()
            }
            .effective_db_max_connections()
        };

        assert_eq!(config(70, 70, None), 150);
        assert_eq!(config(200, 100, None), 310);
        assert_eq!(config(200, 100, Some(40)), 40);
        let max = u32::MAX as usize;
        assert_eq!(config(max, max, None), u32::MAX);
    }
}
