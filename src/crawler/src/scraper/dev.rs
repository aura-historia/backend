//! Local development binary — showcases end-to-end usage of [`ScraperService`].
//!
//! Unless `LOCAL_DB_URL` names another database, it runs `docker compose up -d` (using the
//! `docker-compose.yml` inside the `crawler` crate) and creates `crawler_demo_scraper` itself.
//!
//! # What it does
//!
//! 1. Initialises structured info logging.
//! 2. Connects to the crawler-local Postgres database and applies pending migrations.
//! 3. Wires up all real service implementations:
//!    - [`ProductListingSchemaServiceImpl`]
//!    - [`ScraperServiceImpl`] (backed by a real [`reqwest::Client`])
//! 4. Iterates over the placeholder targets below and writes results to JSON.
//!
//! # Configuration
//!
//! | Env var          | Purpose                              | Default                         |
//! |------------------|--------------------------------------|--------------------|
//! | `LOCAL_DB_URL`   | Database to run against instead of `crawler_demo_scraper`. The run then neither starts Docker nor creates the database; a value that is not a connection URL fails startup | `postgres://postgres:postgres@localhost:5432/crawler_demo_scraper` |
//! | `VERTEX_AI_PROJECT_ID` | Google Cloud project for Vertex AI | *(required)* |
//! | `VERTEX_AI_LOCATION` | Vertex AI location | *(required)* |
//! | `GOOGLE_APPLICATION_CREDENTIALS` | Optional local Application Default Credentials file | unset |
//! | `VERTEX_AI_MODEL` | Schema generation/repair model | `gemini-3.5-flash` |
//! | `CRAWLER_VERTEX_AI_CHEAP_MODEL` | Default low-risk crawler LLM model | `gemini-3.1-flash-lite` |
//! | `CRAWLER_LLM_MAX_CONCURRENT_REQUESTS` | Max in-flight crawler LLM calls | `1` |
//! | `CRAWLER_LLM_MIN_REQUEST_INTERVAL_MS` | Minimum delay between LLM request starts | `2000` |
//! | `LOG_LEVEL`      | Log level for `init_logging`         | `info`             |
//!
//! # Running
//!
//! ```powershell
//! gcloud auth application-default login
//! $env:VERTEX_AI_PROJECT_ID="my-project"
//! $env:VERTEX_AI_LOCATION="europe-west3"
//! cargo run --bin dev-scraper -p crawler
//! ```

use listing_source_core::ListingSourceId;
use std::sync::Arc;

use crawler::llm_runtime::{CrawlerLlmGovernor, CrawlerLlmRateLimitConfig};
use crawler::local_db::{DEMO_SCRAPER_DB_NAME, DevDatabase};
use crawler::logging::{HTML5EVER_TREE_BUILDER_LOG_DIRECTIVE, tls_verifier_handshake_error_filter};
use crawler::scraper::candidate_service::ScraperCandidateServiceImpl;
use crawler::scraper::css_selector::product_schema_repository::ListingSourceProductSchemaRepositoryImpl;
use crawler::scraper::css_selector::product_schema_service::ProductListingSchemaServiceImpl;
use crawler::scraper::css_selector::removed_page_schema_repository::RemovedPageSchemaRepositoryImpl;
use crawler::scraper::scraper_service::{
    DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE, ReqwestHtmlFetcher, ScrapeMode, ScrapeRequest,
    ScraperService, ScraperServiceImpl,
};
use crawler::vertex_ai::{CrawlerVertexAiConfig, CrawlerVertexAiModels};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tracing::{Instrument, error, info};
use url::Url;

// ---------------------------------------------------------------------------
// Pool sizing
// ---------------------------------------------------------------------------

/// Scraper demo pool size: 5 connections cover all repository queries with room to spare.
const DEMO_POOL_MAX_CONNECTIONS: u32 = 5;

// ---------------------------------------------------------------------------
// Scrape targets — fill in your own ListingSource IDs and URLs below
// ---------------------------------------------------------------------------

struct ScrapeTarget {
    listing_source_id: ListingSourceId,
    url: &'static str,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let targets: &[ScrapeTarget] = &[
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vg".try_into().unwrap(),
            url: "https://www.antiquitaeten-tuebingen.de/weichholzschrank-mit-orig-bemalung-salzburg-um-1800-art-7001/",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vg".try_into().unwrap(),
            url: "https://www.antiquitaeten-tuebingen.de/bildnis-in-oel-der-gattin-von-samuel-de-la-roche1947-art-g1475/",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vh".try_into().unwrap(),
            url: "https://20thcenturymilitaria.com/shop.php?code=51609",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vh".try_into().unwrap(),
            url: "https://20thcenturymilitaria.com/shop.php?code=52012",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vh".try_into().unwrap(),
            url: "https://20thcenturymilitaria.com/shop.php?code=52014",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vg".try_into().unwrap(),
            url: "https://www.antiquitaeten-tuebingen.de/https-www-antiquitaeten-tuebingen-de-gemaelde-artnr-g-58-oelgemaelde-landschaftsmalerei-mitte-19-jh/",
        },
        ScrapeTarget {
            listing_source_id: "ls_01h455vb4pex5ty7enb1p677vj".try_into().unwrap(),
            url: "https://nostalgie-palast.de/couchtisch-uebersee-mit-glasplatte-113-m-x-053-m/",
        },
    ];

    unsafe { std::env::set_var("LOG_LEVEL", "info") };
    init_logging();
    let database = DevDatabase::from_env(DEMO_SCRAPER_DB_NAME)
        .unwrap_or_else(|error| panic!("invalid crawler-local database configuration: {error}"));
    let span = tracing::info_span!(
        "crawler_scraper_dev",
        entrypoint = "dev-scraper",
        database = database.name(),
        target_count = targets.len()
    );

    async move {
        let pool: &'static PgPool = connect_and_migrate(&database).await;
        let service = build_scraper_service(pool);

        let mut products: Vec<serde_json::Value> = vec![];
        for target in targets {
            let listing_source_id = target.listing_source_id;
            let url = match Url::parse(target.url) {
                Ok(u) => u,
                Err(e) => {
                    error!(
                        url = target.url,
                        error = %e,
                        "Invalid URL — skipping"
                    );
                    continue;
                }
            };

            let scrape_span = tracing::info_span!(
                "scraper_demo_target",
                listing_source_id = %listing_source_id,
                url = %url
            );
            match service
                .scrape(ScrapeRequest {
                    listing_source_id,
                    url: url.clone(),
                    // A demo target is scraped on its own host.
                    crawl_host: crawler::network::policy::canonical_crawl_host(
                        url.host_str().unwrap_or_default(),
                    ),
                    source_record_key: url.to_string(),
                    last_source_listing_id: None,
                    product_url_pattern: None,
                    last_scraped_hash: None,
                    last_scraped_schema_fingerprint: None,
                    expected_last_captured_raw_input_sha256: None,
                    mode: ScrapeMode::PrimaryOnly,
                })
                .instrument(scrape_span)
                .await
                .result
            {
                Ok(Some(scraped)) => {
                    info!(
                        raw_input_sha256 = ?scraped.raw_input_sha256,
                        "Scrape succeeded; writing raw normalization input display"
                    );
                    products.push(serde_json::json!({
                        "action": scraped.raw_input.operation().as_str(),
                        "payloadFormat": scraped.raw_input.payload_format().as_str(),
                        "sourcePayload": scraped.raw_input.source_payload().value(),
                        "rawValues": scraped.raw_input.raw_values().value(),
                        "normalizationContext": scraped.raw_input.normalization_context().value(),
                    }));
                }
                Ok(None) => {
                    info!("Hash matched, skipped scraping");
                }
                Err(e) => {
                    error!(error = %e, "Scrape failed");
                }
            }
        }

        info!("Scraping complete, writing output to 'scraper_output.json'…");
        let output = serde_json::to_vec_pretty(&products).unwrap();
        tokio::fs::write("scraper_output.json", output)
            .await
            .unwrap();
        info!("Output written to 'scraper_output.json'.");
    }
    .instrument(span)
    .await;
}

fn init_logging() {
    let log_level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".to_string());
    let filter = tracing_subscriber::EnvFilter::new(format!(
        "{log_level},{HTML5EVER_TREE_BUILDER_LOG_DIRECTIVE}"
    ));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .finish()
        .with(tls_verifier_handshake_error_filter())
        .init();
}

// ---------------------------------------------------------------------------
// Postgres helpers
// ---------------------------------------------------------------------------

/// Connects to the crawler-local Postgres database, applies pending migrations, and
/// returns a `'static` reference to a [`PgPool`].
///
/// The pool is intentionally leaked: the repositories hold `&'static PgPool`
/// references and must outlive the service, which lives until end of `main`.
#[tracing::instrument(skip_all)]
async fn connect_and_migrate(database: &DevDatabase) -> &'static PgPool {
    let db_url = database
        .prepare()
        .await
        .expect("Failed to bootstrap local Postgres database");

    let pool = PgPoolOptions::new()
        .max_connections(DEMO_POOL_MAX_CONNECTIONS)
        .connect(&db_url)
        .await
        .expect("Failed to connect to Postgres");

    info!(
        max_connections = DEMO_POOL_MAX_CONNECTIONS,
        "Connected to Postgres"
    );

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("Failed to apply database migrations");

    info!("Database migrations applied successfully");

    // Leak the pool so it obtains a `'static` lifetime that can be shared
    // across all repository impls without fighting the borrow checker.
    Box::leak(Box::new(pool))
}

// ---------------------------------------------------------------------------
// Service wiring
// ---------------------------------------------------------------------------

/// Constructs and returns a fully wired [`ScraperServiceImpl`].
///
/// Each LLM-backed service receives its own concrete model. The service implementations
/// remain generic over the provider-neutral `LargeLanguageModel` capability.
#[tracing::instrument(skip(pool))]
fn build_scraper_service(pool: &'static PgPool) -> ScraperServiceImpl {
    let vertex_ai_config = CrawlerVertexAiConfig::from_env()
        .expect("VERTEX_AI_PROJECT_ID and VERTEX_AI_LOCATION must be set");
    let vertex_ai_models = CrawlerVertexAiModels::from_env();

    info!(
        llm_provider = "vertex_ai",
        schema_model = %vertex_ai_models.product_schema,

        "Crawler scraper dev Vertex AI configuration resolved"
    );
    let llm_governor = Arc::new(CrawlerLlmGovernor::new(
        CrawlerLlmRateLimitConfig::from_env(),
    ));

    let create_schema_llm = vertex_ai_config
        .create_model(vertex_ai_models.product_schema.clone())
        .expect("failed to initialize Vertex AI model for schema generation");
    let single_schema_llm = vertex_ai_config
        .create_model(vertex_ai_models.product_schema.clone())
        .expect("failed to initialize Vertex AI model for fresh schema generation");
    // Schema service (DB-backed + initial/fresh LLM generation).
    let schema_repo = Box::new(ListingSourceProductSchemaRepositoryImpl::new(pool));
    let removed_page_schema_repo = Box::new(RemovedPageSchemaRepositoryImpl::new(pool));
    let schema_svc = ProductListingSchemaServiceImpl::new(
        create_schema_llm,
        single_schema_llm,
        schema_repo,
        Some(Arc::clone(&llm_governor)),
    );

    // HTTP fetcher using spider, serving an item URL of a listing-row rule as its row.
    let fetcher = Box::new(
        crawler::scraper::scraper_service::html_fetcher::listing_rows::ListingRowFetcher::new(
            Arc::new(ReqwestHtmlFetcher::new()),
            Arc::new(
                crawler::spider::classification::listing_row_rules_repository::ListingRowRulesRepositoryImpl::new(
                    pool.clone(),
                ),
            ),
        ),
    );

    let candidate_service = Arc::new(ScraperCandidateServiceImpl::new(pool.clone()));

    ScraperServiceImpl::new_with_schema_seed_pages(
        fetcher,
        Box::new(schema_svc),
        candidate_service,
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
    .with_removed_page_schema_repository(removed_page_schema_repo)
}
