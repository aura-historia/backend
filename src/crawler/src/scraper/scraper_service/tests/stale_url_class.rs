//! A URL stored as a product URL that the live pattern no longer takes, such as one a crawl that
//! began under an earlier pattern stored after a narrowing was approved, opens no review and costs
//! no LLM call when it fails every cached schema: it is classified as other. A captured listing is
//! never dropped that way and goes on to authoring.

use super::manual_schema_authoring::{
    cached_schemas, schema_service_without_generation, stale_schema,
};
use super::*;
use crate::scraper::scraper_service::ScraperError;
use crate::spider::classification::url_metadata::UrlClass;

/// The live pattern, which no longer takes [`gallery_url`].
const NARROWED: &str = r"/products/[0-9]+$";
const NARROWED_EXCLUDING: &str = r"/products/";

/// The shop's gallery page the pattern no longer takes, served under the URL it is stored as.
fn gallery_url() -> Url {
    Url::parse("https://example.com/products/gallery-chairs").unwrap()
}

fn narrowed_request(id: &ListingSourceId) -> ScrapeRequest {
    ScrapeRequest {
        product_url_pattern: ProductUrlPattern::parse(NARROWED)
            .and_then(|pattern| pattern.with_exclude(Some(NARROWED_EXCLUDING)))
            .ok(),
        ..normal_request(id, &gallery_url())
    }
}

fn scraper(
    cached: Option<ListingSourceProductSchema>,
    candidates: MockScraperCandidateService,
) -> ScraperServiceImpl {
    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .once()
        .returning(|_| Box::pin(async { Ok(fetch_result_for(sample_html(), gallery_url())) }));
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_service_without_generation(cached)),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

fn candidates_classifying_other() -> MockScraperCandidateService {
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_set_class()
        .once()
        .withf(|_, url, url_class, expected| {
            *url == gallery_url() && *url_class == UrlClass::Other && expected.is_none()
        })
        .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    candidates
}

#[tokio::test]
async fn should_classify_a_url_the_live_pattern_no_longer_takes_as_other_instead_of_authoring() {
    let id = listing_source_id();
    let service = scraper(
        Some(cached_schemas(id, vec![stale_schema()])),
        candidates_classifying_other(),
    );

    let result = service.scrape(narrowed_request(&id)).await.result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url, .. }) if *url == gallery_url()),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_open_no_first_schema_review_for_a_url_the_live_pattern_no_longer_takes() {
    let id = listing_source_id();
    let service = scraper(None, candidates_classifying_other());

    let result = service.scrape(narrowed_request(&id)).await.result;

    assert!(
        matches!(result, Err(ScraperError::NotProductPage { .. })),
        "{result:?}"
    );
}

/// The listing's capture outranks the stored class: the page goes on to authoring, here stopped
/// by the LLM budget, and its URL keeps its class.
#[tokio::test]
async fn should_leave_a_captured_listing_the_live_pattern_no_longer_takes_to_authoring() {
    let id = listing_source_id();
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_set_class().never();
    candidates
        .expect_try_increment_listing_source_llm_calls_with_limit()
        .returning(|_, _, _| Box::pin(async { Ok(false) }));
    let service = scraper(Some(cached_schemas(id, vec![stale_schema()])), candidates);

    let result = service
        .scrape(ScrapeRequest {
            last_source_listing_id: Some("SKU-42".to_owned()),
            expected_last_captured_raw_input_sha256: Some(vec![4; 32]),
            ..narrowed_request(&id)
        })
        .await
        .result;

    assert!(
        matches!(result, Err(ScraperError::LlmBudgetExceeded { .. })),
        "{result:?}"
    );
}
