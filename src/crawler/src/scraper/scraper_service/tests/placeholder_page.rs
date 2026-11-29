//! A placeholder of the ListingSource's product template, such as tresor-am-roemer.com's unfilled
//! `/produkt/158157/`, is kept out of schema authoring when its listing was never captured: it
//! opens no review and costs no LLM call, and its URL takes the expiring no-product verdict. A
//! captured listing is kept without authoring either.

use super::manual_schema_authoring::{cached_schemas, schema_service_without_generation};
use super::*;
use crate::scraper::css_selector::rule::{ExtractionCardinality, ExtractionKind, ExtractionRule};
use crate::scraper::scraper_service::ScraperError;

fn placeholder_url() -> Url {
    Url::parse("https://example.com/produkt/158157/").unwrap()
}

const PLACEHOLDER: &str = "<html><head><title>Tresor am Römer</title></head><body>\
    <div class=\"summary entry-summary\"><h1 class=\"product_title entry-title\"><br /></h1>\
    <p class=\"price\"></p><span class=\"sku\">63b01ca792f2</span></div></body></html>";

fn rule(selector: &str) -> ExtractionRule {
    ExtractionRule {
        selector: selector.into(),
        additional_selectors: vec![],
        extract: ExtractionKind::Text,
        cardinality: ExtractionCardinality::First,
    }
}

fn woocommerce_schema() -> ProductCssSelectorSchema {
    ProductCssSelectorSchema {
        source_listing_id: None,
        title: Some(rule("h1.product_title")),
        description: None,
        price: Some(rule(".summary .price")),
        price_estimate_min: None,
        price_estimate_max: None,
        state: None,
        images: None,
        raw_attributes: Default::default(),
        sanitize: Default::default(),
    }
}

fn scraper(candidates: MockScraperCandidateService) -> ScraperServiceImpl {
    let id = listing_source_id();
    let mut fetcher = MockHtmlFetcher::new();
    fetcher.expect_fetch().once().returning(|_| {
        Box::pin(async { Ok(fetch_result_for(PLACEHOLDER.to_owned(), placeholder_url())) })
    });
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_service_without_generation(Some(cached_schemas(
            id,
            vec![woocommerce_schema()],
        )))),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

#[tokio::test]
async fn should_rule_a_never_captured_placeholder_no_product_page_without_authoring() {
    let id = listing_source_id();
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_rule_no_product_page()
        .once()
        .withf(|_, url| *url == placeholder_url())
        .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    candidates
        .expect_try_increment_listing_source_llm_calls_with_limit()
        .never();

    let result = scraper(candidates)
        .scrape(normal_request(&id, &placeholder_url()))
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url, .. }) if *url == placeholder_url()),
        "{result:?}"
    );
}

/// A captured listing whose page turned into a placeholder, as tresor's sold items do, is kept:
/// no verdict, no authoring, and the scrape ends as a placeholder answer.
#[tokio::test]
async fn should_keep_a_captured_listing_whose_page_became_a_placeholder_without_authoring() {
    let id = listing_source_id();
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();
    candidates
        .expect_try_increment_listing_source_llm_calls_with_limit()
        .never();

    let result = scraper(candidates)
        .scrape(ScrapeRequest {
            last_source_listing_id: Some("63b01ca792f2".to_owned()),
            expected_last_captured_raw_input_sha256: Some(vec![4; 32]),
            ..normal_request(&id, &placeholder_url())
        })
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::PlaceholderPage { url }) if *url == placeholder_url()),
        "{result:?}"
    );
}
