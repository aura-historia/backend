//! A URL stored as a product URL that the live pattern no longer takes, such as one a crawl that
//! began under an earlier pattern stored after a narrowing was approved, opens no review and costs
//! no LLM call when it fails every cached schema: it is classified as other, as approving the
//! pattern classifies it.

use super::*;
use crate::scraper::scraper_service::ScraperError;
use crate::spider::classification::url_metadata::UrlClass;

/// The live pattern, which no longer takes [`product_url`].
const NARROWED: &str = r"/products/[0-9]+$";
const NARROWED_EXCLUDING: &str = r"/products/";

fn narrowed_request(id: &ListingSourceId, url: &Url) -> ScrapeRequest {
    ScrapeRequest {
        product_url_pattern: ProductUrlPattern::parse(NARROWED)
            .and_then(|pattern| pattern.with_exclude(Some(NARROWED_EXCLUDING)))
            .ok(),
        ..normal_request(id, url)
    }
}

/// The shop's gallery page the pattern no longer takes, served under the URL it is stored as.
fn gallery_url() -> Url {
    Url::parse("https://example.com/products/gallery-chairs").unwrap()
}

fn fetcher() -> MockHtmlFetcher {
    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .once()
        .returning(|_| Box::pin(async { Ok(fetch_result_for(sample_html(), gallery_url())) }));
    fetcher
}

/// A schema service that serves `cached` and fails the test if anything asks it to generate.
fn schema_service(cached: Option<ListingSourceProductSchema>) -> MockProductListingSchemaService {
    let mut schema_svc = MockProductListingSchemaService::new();
    schema_svc.expect_find_product_schema().returning(move |_| {
        let cached = cached.clone();
        Box::pin(async move { Ok(cached) })
    });
    schema_svc.expect_create_product_schemas().never();
    schema_svc.expect_generate_single_schema_for_page().never();
    schema_svc.expect_save_product_schemas().never();
    schema_svc
}

fn candidates_classifying_other(
    url: &Url,
    expected: Option<Vec<u8>>,
) -> MockScraperCandidateService {
    let mut candidates = MockScraperCandidateService::new();
    let expected_url = url.clone();
    candidates
        .expect_set_class()
        .once()
        .withf(move |_, received_url, url_class, received_expected| {
            received_url == &expected_url
                && *url_class == UrlClass::Other
                && *received_expected == expected.as_deref()
        })
        .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    candidates
}

fn scraper(
    schema_svc: MockProductListingSchemaService,
    candidates: MockScraperCandidateService,
) -> ScraperServiceImpl {
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher()),
        Box::new(schema_svc),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

fn stale_schemas(id: ListingSourceId) -> ListingSourceProductSchema {
    let mut schema = minimal_schema();
    schema.title.as_mut().unwrap().selector = CssSelector::from("h1.no-longer-present");
    ListingSourceProductSchema {
        product_schemas: vec![schema],
        ..listing_source_product_schemas(id)
    }
}

#[tokio::test]
async fn should_classify_a_url_the_live_pattern_no_longer_takes_as_other_instead_of_authoring() {
    let id = listing_source_id();
    let url = gallery_url();
    let captured = vec![4; 32];
    let service = scraper(
        schema_service(Some(stale_schemas(id))),
        candidates_classifying_other(&url, Some(captured.clone())),
    );

    let result = service
        .scrape(ScrapeRequest {
            expected_last_captured_raw_input_sha256: Some(captured),
            ..narrowed_request(&id, &url)
        })
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url: reported, .. }) if *reported == url),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_open_no_first_schema_review_for_a_url_the_live_pattern_no_longer_takes() {
    let id = listing_source_id();
    let url = gallery_url();
    let service = scraper(
        schema_service(None),
        candidates_classifying_other(&url, None),
    );

    let result = service.scrape(narrowed_request(&id, &url)).await.result;

    assert!(
        matches!(result, Err(ScraperError::NotProductPage { .. })),
        "{result:?}"
    );
}
