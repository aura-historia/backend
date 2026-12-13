//! Production server binary for the crawler.
//!
//! Sets up JSON logging to stdout and crawler-local Postgres, then hands the production profile
//! to [`crawler::runtime`]. The runtime continuously spiders ListingSource websites, scrapes
//! product pages, and submits changed raw ProductListing observations to the shared ingestion
//! queue in the business database for asynchronous capture and normalization. The crawler scope
//! comes from the admin API. Its business database role may only execute the ingestion enqueue
//! function. SIGTERM and SIGINT stop it gracefully; see
//! `docs/crawler/operations.md#stopping-the-crawler`.
//!
//! # Environment variables
//!
//! | Variable                        | Purpose                                                        |
//! |---------------------------------|----------------------------------------------------------------|
//! | `LOCAL_DB_URL`                  | Required crawler-local Postgres connection URL, e.g. `postgres://crawler:<password>@127.0.0.1:5432/crawler_server`. The operator creates the database; `server` only applies crawler-local migrations to it. |
//! | `AURA_API_BASE_URL`             | Required base URL of the Aura Historia API; `https`, or `http` for a loopback host only |
//! | `CRAWLER_API_TOKEN`             | Required bearer token that may read admin ListingSources (`GET /v1/admin/listing-sources`); never logged |
//! | `PRODUCT_LISTING_INGESTION_DATABASE_URL` | Required business database URL of the role `aura_crawler_ingestion`, which may only enqueue ingestion commands; never logged |
//! | `SPIDER_MAX_SIZE_BYTES`         | Required Spider transport page-body ceiling; set to `8388608`  |
//! | `CRAWLER_AUTHORING_MODE`        | `auto`, `review`, `manual` or `agent`; unset or blank means `review`. `agent` needs `CRAWLER_REVIEW_AUTH_TOKEN` and writes the review agents' tokens to `review-agent-tokens.json` in the working directory |
//! | `VERTEX_AI_PROJECT_ID`          | Google Cloud project for Vertex AI; required unless `CRAWLER_AUTHORING_MODE` is `manual` or `agent` |
//! | `VERTEX_AI_LOCATION`            | Vertex AI location; required unless `CRAWLER_AUTHORING_MODE` is `manual` or `agent` |
//! | `GOOGLE_APPLICATION_CREDENTIALS`| Optional local Application Default Credentials file; unless the mode is `manual` or `agent`, startup fails when Application Default Credentials cannot be loaded |
//! | `VERTEX_AI_MODEL`               | Schema generation/repair model (default: `gemini-3.5-flash`) |
//! | `CRAWLER_VERTEX_AI_CHEAP_MODEL` | Default model for low-risk crawler LLM tasks                   |
//! | `CRAWLER_VERTEX_AI_URL_CLASSIFICATION_MODEL` | Optional URL classification model override       |
//! | `CRAWLER_LLM_MAX_CONCURRENT_REQUESTS` | Max in-flight crawler LLM calls (default: `1`)          |
//! | `CRAWLER_LLM_MIN_REQUEST_INTERVAL_MS` | Minimum delay between crawler LLM request starts (default: `2000`) |
//! | `CRAWLER_SCRAPER_URLS_PER_SOURCE`, `CRAWLER_SCRAPER_BATCH_TIME_BUDGET_SECS`, `CRAWLER_SPIDER_CONCURRENCY`, `CRAWLER_SPIDER_CRAWL_BUDGET_SECS`, `CRAWLER_SCRAPER_CONCURRENCY`, `CRAWLER_PUSH_BATCH_SIZE`, `CRAWLER_PUSH_MAX_CONCURRENCY`, `CRAWLER_SHOPIFY_SCRAPER_BATCHES`, `CRAWLER_SHOPIFY_MIN_SPACING_MS` | Throughput and, through it, the database pools: `docs/crawler/operations.md#throughput` |
//! | `CRAWLER_START_REVIEW_AGENT_RUNNER` | `true` starts `review-agent-runner` from next to this binary as its child in `agent` mode, as `dev` does; unset or `false` leaves it to its own service. Never set it next to a runner service: two runners would work the same reviews. Any other value fails startup |
//!
//! With `CRAWLER_AUTHORING_MODE` `manual` or `agent` no Vertex AI or LLM setting is read
//! ([`CrawlerRuntimeConfig::from_env`]). The review console settings are in
//! `docs/crawler/operations.md#review-service`.

use crawler::local_db::local_db_url_from_env;
use crawler::logging::{
    HTML5EVER_TREE_BUILDER_LOG_DIRECTIVE, SPIDER_LIBRARY_LOG_DIRECTIVE,
    tls_verifier_handshake_error_filter,
};
use crawler::metrics::{EMF_LOG_DIRECTIVE, EmfPassthroughFormat};
use crawler::network::politeness::DEFAULT_SHOPIFY_MIN_SPACING;
use crawler::review::server::ReviewServerConfig;
use crawler::review_agent_runner::{RunnerChild, runner_env, runner_executable_next_to};
use crawler::runtime::{CrawlerRuntimeConfig, CrawlerRuntimeProfile, apply_local_migrations};
use crawler::scraper::scraper_service::DEFAULT_SCHEMA_SEED_PAGES;
use crawler::service::crawl_scope::PostgresCrawlScope;
use crawler::service::cron::{
    CrawlerCronConfig, DEFAULT_SCRAPER_BATCH_TIME_BUDGET, DEFAULT_SHARED_GROUP_BATCHES,
};
use crawler::service::listing_source_api::{
    ApiListingSourceRegistrationSource, ListingSourceApiConfig,
};
use crawler::service::raw_capture::{
    ProductListingRawCaptureService, ProductListingRawCaptureServiceImpl,
};
use product_listing_ingestion_queue::QueueProductListingIngestionPublisher;
use product_listing_service::use_cases::SubmitInternalProductListingIngestionHandler;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::num::{NonZeroU32, NonZeroUsize};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tracing::{Instrument, info};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const INGESTION_DATABASE_URL_ENV: &str = "PRODUCT_LISTING_INGESTION_DATABASE_URL";
/// Connections beyond the concurrent submissions, so a slow enqueue never starves the next one.
const INGESTION_POOL_HEADROOM: u32 = 1;

/// The business database connection of the crawler's ingestion role. The value is never echoed:
/// the URL holds the role's password.
fn ingestion_database_options(value: Option<String>) -> Result<PgConnectOptions, String> {
    let value = value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{INGESTION_DATABASE_URL_ENV} must be set"))?;
    PgConnectOptions::from_str(value.trim())
        .map_err(|_| format!("{INGESTION_DATABASE_URL_ENV} must be a PostgreSQL connection URL"))
}

fn build_log_filter() -> EnvFilter {
    let configured_log_level = std::env::var("LOG_LEVEL").ok();
    let raw_level = configured_log_level
        .as_deref()
        .unwrap_or("info")
        .to_string();
    let directives = format!(
        "{raw_level},{SPIDER_LIBRARY_LOG_DIRECTIVE},sqlx::postgres::notice=warn,{HTML5EVER_TREE_BUILDER_LOG_DIRECTIVE},{EMF_LOG_DIRECTIVE}"
    );
    EnvFilter::new(directives)
}

/// JSON lines on stdout, metric records as bare EMF objects (`crawler::metrics`). The host's
/// container log shipping carries them to CloudWatch.
fn init_crawler_logging() {
    let stdout_layer = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .event_format(EmfPassthroughFormat::new(
            tracing_subscriber::fmt::format()
                .json()
                .with_current_span(true)
                .with_span_list(false),
        ));
    tracing_subscriber::registry()
        .with(build_log_filter())
        .with(tls_verifier_handshake_error_filter())
        .with(stdout_layer)
        .init();
}

/// Whether `agent` mode starts the review agent runner as this binary's child.
const START_REVIEW_AGENT_RUNNER_ENV: &str = "CRAWLER_START_REVIEW_AGENT_RUNNER";

/// Opt-in: `true` only. Production runs the runner as its own service, so unset means no child.
fn starts_review_agent_runner(value: Option<String>) -> Result<bool, String> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(false),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(format!(
            "invalid {START_REVIEW_AGENT_RUNNER_ENV}={value:?}: true or false"
        )),
    }
}

/// Starts the review agent runner next to this binary as its child, in the working directory
/// where the runtime wrote the agents' token file.
fn start_review_agent_runner_child(console_port: u16) -> Option<RunnerChild> {
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(error) => {
            tracing::warn!(error = %error, "Cannot locate the server's executable; running without review agents");
            return None;
        }
    };
    RunnerChild::start(
        &runner_executable_next_to(&executable),
        &crawler::runtime::state_directory(),
        runner_env(std::env::vars_os(), console_port),
    )
}

const SCRAPER_URLS_PER_SOURCE_ENV: &str = "CRAWLER_SCRAPER_URLS_PER_SOURCE";
const SCRAPER_BATCH_TIME_BUDGET_SECS_ENV: &str = "CRAWLER_SCRAPER_BATCH_TIME_BUDGET_SECS";
/// The longest scraper batch budget an operator may set, 15 minutes: a mistyped value such as
/// `3000` fails startup instead of letting one shop hold its scraper slot for hours. A pass starts
/// batches in rounds while more sources are due than run at once, so a long budget can stretch a
/// pass towards the pass-stalled alarm's 90 minutes (`docs/crawler/operations.md#throughput`).
const MAX_SCRAPER_BATCH_TIME_BUDGET_SECS: u32 = 15 * 60;
const SPIDER_CONCURRENCY_ENV: &str = "CRAWLER_SPIDER_CONCURRENCY";
const SPIDER_CRAWL_BUDGET_SECS_ENV: &str = "CRAWLER_SPIDER_CRAWL_BUDGET_SECS";
/// The spider crawl budget unless `CRAWLER_SPIDER_CRAWL_BUDGET_SECS` sets one: ten minutes.
const DEFAULT_SPIDER_CRAWL_BUDGET_SECS: u32 = 10 * 60;
const SCRAPER_CONCURRENCY_ENV: &str = "CRAWLER_SCRAPER_CONCURRENCY";
const PUSH_BATCH_SIZE_ENV: &str = "CRAWLER_PUSH_BATCH_SIZE";
const PUSH_MAX_CONCURRENCY_ENV: &str = "CRAWLER_PUSH_MAX_CONCURRENCY";
const SHOPIFY_SCRAPER_BATCHES_ENV: &str = "CRAWLER_SHOPIFY_SCRAPER_BATCHES";
/// The most Shopify scrape batches an operator may let run at once: well above what a useful
/// spacing needs (about one second divided by it), so a mistyped value such as `400` fails startup
/// instead of letting Shopify take every scraper slot.
const MAX_SHOPIFY_SCRAPER_BATCHES: u32 = 64;
const SHOPIFY_MIN_SPACING_MS_ENV: &str = "CRAWLER_SHOPIFY_MIN_SPACING_MS";
/// The largest Shopify spacing an operator may set: the longest a 429 ever spaces a group.
const MAX_SHOPIFY_MIN_SPACING_MS: u32 = 10_000;

/// A whole number of at least 1; unset or empty means `default`. Any other value fails startup
/// instead of being ignored or clamped.
fn positive_setting(name: &str, value: Option<String>, default: u32) -> Result<u32, String> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(default),
        Some(value) => value
            .parse::<NonZeroU32>()
            .map(NonZeroU32::get)
            .map_err(|_| {
                format!(
                    "invalid {name}={value:?}: a whole number from 1 to {}",
                    u32::MAX
                )
            }),
    }
}

/// A whole number from 1 to `max`; unset or empty means `default`. Any other value fails startup
/// instead of being ignored or clamped.
fn bounded_setting(
    name: &str,
    value: Option<String>,
    default: u32,
    max: u32,
) -> Result<NonZeroU32, String> {
    let raw = value
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    positive_setting(name, value, default)
        .ok()
        .and_then(NonZeroU32::new)
        .filter(|value| value.get() <= max)
        .ok_or_else(|| format!("invalid {name}={raw:?}: a whole number from 1 to {max}"))
}

/// A setting's value, where one that is not valid Unicode stays set so that it is refused.
fn env_setting(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// The production scheduler profile, with the throughput an operator tunes per host read through
/// `setting` (`docs/crawler/operations.md#throughput`).
fn cron_config(setting: impl Fn(&str) -> Option<String>) -> Result<CrawlerCronConfig, String> {
    let positive = |name: &str, default: u32| positive_setting(name, setting(name), default);
    let bounded =
        |name: &str, default: u32, max: u32| bounded_setting(name, setting(name), default, max);
    Ok(CrawlerCronConfig {
        spider_interval: Duration::from_mins(1),
        scraper_interval: Duration::from_mins(1),
        scraper_urls_per_source: i64::from(positive(SCRAPER_URLS_PER_SOURCE_ENV, 100)?),
        scraper_batch_time_budget: Duration::from_secs(u64::from(
            bounded(
                SCRAPER_BATCH_TIME_BUDGET_SECS_ENV,
                DEFAULT_SCRAPER_BATCH_TIME_BUDGET.as_secs() as u32,
                MAX_SCRAPER_BATCH_TIME_BUDGET_SECS,
            )?
            .get(),
        )),
        spider_concurrency: positive(SPIDER_CONCURRENCY_ENV, 70)? as usize,
        spider_crawl_budget: Duration::from_secs(u64::from(positive(
            SPIDER_CRAWL_BUDGET_SECS_ENV,
            DEFAULT_SPIDER_CRAWL_BUDGET_SECS,
        )?)),
        spider_site_concurrency_limit: 8,
        scraper_concurrency: positive(SCRAPER_CONCURRENCY_ENV, 70)? as usize,
        spider_classify_threshold: 400,
        scraper_schema_seed_pages: DEFAULT_SCHEMA_SEED_PAGES,
        push_batch_size: positive(PUSH_BATCH_SIZE_ENV, 500)? as usize,
        push_queue_capacity: 1000,
        push_max_batch_age: Duration::from_mins(20),
        push_max_concurrency: positive(PUSH_MAX_CONCURRENCY_ENV, 1)? as usize,
        shopify_scraper_batches: NonZeroUsize::try_from(bounded(
            SHOPIFY_SCRAPER_BATCHES_ENV,
            DEFAULT_SHARED_GROUP_BATCHES.get() as u32,
            MAX_SHOPIFY_SCRAPER_BATCHES,
        )?)
        .map_err(|error| format!("invalid {SHOPIFY_SCRAPER_BATCHES_ENV}: {error}"))?,
        shopify_min_spacing: Duration::from_millis(u64::from(
            bounded(
                SHOPIFY_MIN_SPACING_MS_ENV,
                DEFAULT_SHOPIFY_MIN_SPACING.as_millis() as u32,
                MAX_SHOPIFY_MIN_SPACING_MS,
            )?
            .get(),
        )),
        ..Default::default()
    })
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    init_crawler_logging();

    async move {
        info!("Starting Crawler Server");

        // 1. Build cron config (needed for pool sizing before everything else)
        let config = cron_config(env_setting)
            .unwrap_or_else(|error| panic!("invalid crawler throughput configuration: {error}"));

        info!(
            spider_interval_s = config.spider_interval.as_secs(),
            scraper_interval_s = config.scraper_interval.as_secs(),
            scraper_urls_per_source = config.scraper_urls_per_source,
            scraper_batch_time_budget_s = config.scraper_batch_time_budget.as_secs(),
            spider_concurrency = config.spider_concurrency,
            spider_crawl_budget_s = config.spider_crawl_budget.as_secs(),
            spider_site_concurrency_limit = config.spider_site_concurrency_limit,
            scraper_concurrency = config.scraper_concurrency,
            scraper_schema_seed_pages = config.scraper_schema_seed_pages,
            scraper_domain_delay_ms = config.scraper_domain_delay.as_millis(),
            shopify_scraper_batches = config.shopify_scraper_batches.get(),
            shopify_min_spacing_ms = config.shopify_min_spacing.as_millis(),
            scraper_auto_throttle_target_concurrency =
                config.scraper_auto_throttle_target_concurrency,
            scraper_auto_throttle_max_delay_ms = config.scraper_auto_throttle_max_delay.as_millis(),
            scraper_auto_throttle_alpha = config.scraper_auto_throttle_alpha,
            scraper_max_llm_calls_per_listing_source =
                config.scraper_max_llm_calls_per_listing_source,
            push_batch_size = config.effective_push_batch_size(),
            push_queue_capacity = config.effective_push_queue_capacity(),
            push_max_batch_age_ms = config.effective_push_max_batch_age().as_millis(),
            push_max_concurrency = config.effective_push_max_concurrency(),
            "Crawler cron configuration loaded"
        );

        // 2. Connect to database; the pool follows the concurrency
        //    (`docs/crawler/operations.md#throughput`).
        let db_url = local_db_url_from_env().unwrap_or_else(|error| {
            panic!("invalid crawler-local database configuration: {error}")
        });
        let pool = config
            .connect_pool(&db_url)
            .await
            .expect("Failed to connect to database");

        info!(
            max_connections = config.effective_db_max_connections(),
            "Connected to crawler-local Postgres"
        );

        // 3. Apply pending crawler-local migrations.
        apply_local_migrations(&pool).await;

        let review_config = ReviewServerConfig::from_env().unwrap_or_else(|error| {
            panic!("invalid crawler review console configuration: {error}")
        });
        let runtime_config = CrawlerRuntimeConfig::from_env()
            .unwrap_or_else(|error| panic!("invalid crawler runtime configuration: {error}"));
        let start_review_agent_runner = runtime_config.authoring.has_review_agents()
            && starts_review_agent_runner(std::env::var(START_REVIEW_AGENT_RUNNER_ENV).ok())
                .unwrap_or_else(|error| panic!("invalid crawler configuration: {error}"));
        let console_port = review_config.bind_addr.port();

        // 4. Sync crawler scope from the admin API's WEB_CRAWL ListingSources.
        let api_config = ListingSourceApiConfig::from_env()
            .unwrap_or_else(|error| panic!("invalid crawler API configuration: {error}"));
        let listing_source_source = Box::new(
            ApiListingSourceRegistrationSource::new(api_config)
                .unwrap_or_else(|error| panic!("invalid crawler API configuration: {error}")),
        );

        // 5. Submit changed crawler evidence to the shared ingestion queue. The pool connects
        //    lazily: an unreachable business database leaves submissions retryable instead of
        //    stopping the crawler. Evidence of a source that left the scope since it was scraped
        //    is discarded, not submitted.
        let ingestion_options =
            ingestion_database_options(std::env::var(INGESTION_DATABASE_URL_ENV).ok())
                .unwrap_or_else(|error| panic!("invalid crawler ingestion configuration: {error}"));
        let push_concurrency = config.effective_push_max_concurrency();
        let ingestion_pool = PgPoolOptions::new()
            .max_connections(
                u32::try_from(push_concurrency)
                    .unwrap_or(u32::MAX)
                    .saturating_add(INGESTION_POOL_HEADROOM),
            )
            .connect_lazy_with(ingestion_options);
        let raw_capture: Box<dyn ProductListingRawCaptureService> =
            Box::new(ProductListingRawCaptureServiceImpl::new(
                Arc::new(SubmitInternalProductListingIngestionHandler::new(
                    QueueProductListingIngestionPublisher::postgres(ingestion_pool),
                )),
                Arc::new(PostgresCrawlScope::new(pool.clone())),
                push_concurrency,
            ));

        // 6. Wire the shared crawler pipeline and run until stopped.
        // Building the runtime writes the agents' token file the runner reads.
        let runtime = crawler::runtime::build(
            pool,
            CrawlerRuntimeProfile {
                cron_config: config,
                review_config,
                state_directory: crawler::runtime::state_directory(),
                listing_source_source,
                raw_capture,
            },
            runtime_config,
        );
        let review_agent_runner = if start_review_agent_runner {
            start_review_agent_runner_child(console_port)
        } else {
            None
        };
        runtime.run().await;
        if let Some(runner) = review_agent_runner {
            runner.stop().await;
        }
    }
    .instrument(tracing::info_span!("crawler_startup"))
    .await;
}

#[cfg(test)]
mod tests {
    use super::{
        PUSH_BATCH_SIZE_ENV, PUSH_MAX_CONCURRENCY_ENV, SCRAPER_BATCH_TIME_BUDGET_SECS_ENV,
        SCRAPER_CONCURRENCY_ENV, SCRAPER_URLS_PER_SOURCE_ENV, SHOPIFY_MIN_SPACING_MS_ENV,
        SHOPIFY_SCRAPER_BATCHES_ENV, SPIDER_CONCURRENCY_ENV, SPIDER_CRAWL_BUDGET_SECS_ENV,
        cron_config, ingestion_database_options, positive_setting, starts_review_agent_runner,
    };

    #[test]
    fn should_keep_the_throughput_defaults_when_nothing_is_set() {
        let config = cron_config(|_| None).unwrap();

        assert_eq!(100, config.scraper_urls_per_source);
        assert_eq!(
            std::time::Duration::from_mins(5),
            config.scraper_batch_time_budget
        );
        assert_eq!(70, config.spider_concurrency);
        assert_eq!(
            std::time::Duration::from_mins(10),
            config.spider_crawl_budget
        );
        assert_eq!(
            config.spider_crawl_budget,
            config.spider_website_config().max_crawl_duration
        );
        assert_eq!(70, config.scraper_concurrency);
        assert_eq!(500, config.push_batch_size);
        assert_eq!(1, config.push_max_concurrency);
        assert_eq!(150, config.effective_db_max_connections());
        assert_eq!(4, config.shopify_scraper_batches.get());
        assert_eq!(
            std::time::Duration::from_millis(250),
            config.shopify_min_spacing
        );
        assert_eq!(
            config.shopify_min_spacing,
            config
                .scraper_auto_throttle_config()
                .politeness
                .shopify_min_spacing
        );
    }

    #[test]
    fn should_read_the_throughput_from_its_settings() {
        let config = cron_config(|name| {
            match name {
                SCRAPER_URLS_PER_SOURCE_ENV => Some("250"),
                SCRAPER_BATCH_TIME_BUDGET_SECS_ENV => Some("600"),
                SPIDER_CONCURRENCY_ENV => Some("120"),
                SPIDER_CRAWL_BUDGET_SECS_ENV => Some("900"),
                SCRAPER_CONCURRENCY_ENV => Some(" 90 "),
                PUSH_BATCH_SIZE_ENV => Some("1000"),
                PUSH_MAX_CONCURRENCY_ENV => Some("4"),
                SHOPIFY_SCRAPER_BATCHES_ENV => Some("8"),
                SHOPIFY_MIN_SPACING_MS_ENV => Some("125"),
                _ => None,
            }
            .map(str::to_owned)
        })
        .unwrap();

        assert_eq!(250, config.scraper_urls_per_source);
        assert_eq!(
            std::time::Duration::from_secs(600),
            config.scraper_batch_time_budget
        );
        assert_eq!(120, config.spider_concurrency);
        assert_eq!(
            std::time::Duration::from_secs(900),
            config.spider_website_config().max_crawl_duration
        );
        assert_eq!(90, config.scraper_concurrency);
        assert_eq!(1000, config.push_batch_size);
        assert_eq!(4, config.push_max_concurrency);
        assert_eq!(220, config.effective_db_max_connections());
        assert_eq!(8, config.shopify_scraper_batches.get());
        assert_eq!(
            std::time::Duration::from_millis(125),
            config
                .scraper_auto_throttle_config()
                .politeness
                .shopify_min_spacing
        );
    }

    #[test]
    fn should_refuse_a_bounded_setting_outside_its_bounds() {
        for (name, value) in [
            (SHOPIFY_SCRAPER_BATCHES_ENV, "0"),
            (SHOPIFY_SCRAPER_BATCHES_ENV, "65"),
            (SHOPIFY_SCRAPER_BATCHES_ENV, "four"),
            (SHOPIFY_MIN_SPACING_MS_ENV, "0"),
            (SHOPIFY_MIN_SPACING_MS_ENV, "10001"),
            (SHOPIFY_MIN_SPACING_MS_ENV, "0.5"),
            (SCRAPER_BATCH_TIME_BUDGET_SECS_ENV, "0"),
            (SCRAPER_BATCH_TIME_BUDGET_SECS_ENV, "901"),
            (SCRAPER_BATCH_TIME_BUDGET_SECS_ENV, "5m"),
        ] {
            let error = cron_config(|setting| (setting == name).then(|| value.to_owned()))
                .err()
                .unwrap_or_else(|| panic!("{name}={value} must fail startup"));
            assert!(error.contains(name), "{name}={value}: {error}");
            assert!(error.contains(value), "{name}={value}: {error}");
        }
        for (name, value) in [
            (SHOPIFY_SCRAPER_BATCHES_ENV, "64"),
            (SHOPIFY_MIN_SPACING_MS_ENV, "10000"),
            (SHOPIFY_MIN_SPACING_MS_ENV, "1"),
            (SCRAPER_BATCH_TIME_BUDGET_SECS_ENV, "900"),
            (SCRAPER_BATCH_TIME_BUDGET_SECS_ENV, "1"),
        ] {
            assert!(
                cron_config(|setting| (setting == name).then(|| value.to_owned())).is_ok(),
                "{name}={value}"
            );
        }
    }

    #[test]
    fn should_refuse_a_throughput_setting_that_is_not_a_whole_number_of_at_least_one() {
        for value in ["0", "-1", "many", "1.5", "4294967296"] {
            let error = positive_setting("CRAWLER_X", Some(value.to_owned()), 7).unwrap_err();
            assert!(error.contains("CRAWLER_X"), "{value}: {error}");
        }
        let error = cron_config(|name| (name == PUSH_BATCH_SIZE_ENV).then(|| "0".to_owned()))
            .err()
            .unwrap();
        assert!(error.contains(PUSH_BATCH_SIZE_ENV), "{error}");
    }

    #[test]
    fn should_use_the_default_for_an_unset_or_empty_throughput_setting() {
        assert_eq!(Ok(7), positive_setting("CRAWLER_X", None, 7));
        assert_eq!(Ok(7), positive_setting("CRAWLER_X", Some(String::new()), 7));
        assert_eq!(
            Ok(7),
            positive_setting("CRAWLER_X", Some("  ".to_owned()), 7)
        );
        assert_eq!(
            Ok(1),
            positive_setting("CRAWLER_X", Some("1".to_owned()), 7)
        );
    }

    #[test]
    fn should_require_an_ingestion_database_url_without_echoing_it() {
        assert!(ingestion_database_options(None).is_err());
        assert!(ingestion_database_options(Some("  ".to_owned())).is_err());
        let error = ingestion_database_options(Some("not a url with secret-password".to_owned()))
            .unwrap_err();
        assert!(!error.contains("secret-password"));

        let options = ingestion_database_options(Some(
            "postgres://aura_crawler_ingestion:secret@postgres:5432/aura".to_owned(),
        ))
        .unwrap();
        assert_eq!("aura_crawler_ingestion", options.get_username());
        assert_eq!("postgres", options.get_host());
    }

    #[test]
    fn should_start_the_review_agent_runner_only_when_set_to_true() {
        for (value, expected) in [
            (None, false),
            (Some(""), false),
            (Some("false"), false),
            (Some("TRUE"), true),
        ] {
            assert_eq!(
                Ok(expected),
                starts_review_agent_runner(value.map(str::to_owned))
            );
        }
        assert!(starts_review_agent_runner(Some("yes".to_owned())).is_err());
    }
}
