//! Under a URL pattern that requires product markup, a never-captured page whose structured data
//! describes no single product, such as a category page of a shop whose products and categories
//! share one URL shape, takes the expiring no-product verdict before any cached schema extracts
//! it, and so does one a pattern's product page selector does not match; a product page, a
//! captured listing and a pattern without either scrape as before.

use super::*;
use crate::scraper::scraper_service::ScraperError;

/// [`sample_html`] marked up as one schema.org `Product`, as a WooCommerce product page is.
fn product_page() -> String {
    sample_html().replace(
        "<body>",
        r#"<body><script type="application/ld+json">{"@context":"https://schema.org","@type":"Product","name":"Biedermeier Chair"}</script>"#,
    )
}

fn markup_pattern() -> ProductUrlPattern {
    ProductUrlPattern::parse("/products/")
        .unwrap_or_else(|error| panic!("{error}"))
        .requiring_product_markup(true)
        .unwrap_or_else(|error| panic!("{error}"))
}

/// [`sample_html`] as a WordPress post, the template a shop's items share.
fn post_page() -> String {
    sample_html().replace(
        "<body>",
        r#"<body class="post-template-default single single-post">"#,
    )
}

fn selector_pattern() -> ProductUrlPattern {
    ProductUrlPattern::parse("/products/")
        .and_then(|pattern| {
            pattern.with_product_page_selector(Some(
                crate::spider::classification::product_page_selector::ProductPageSelector::new(
                    "body.single-post",
                )
                .unwrap_or_else(|error| panic!("{error}")),
            ))
        })
        .unwrap_or_else(|error| panic!("{error}"))
}

fn scraper(html: String, candidates: MockScraperCandidateService) -> ScraperServiceImpl {
    let id = listing_source_id();
    let mut fetcher = MockHtmlFetcher::new();
    fetcher.expect_fetch().once().returning(move |_| {
        let html = html.clone();
        Box::pin(async move { Ok(fetch_result(html)) })
    });
    let mut schemas = MockProductListingSchemaService::new();
    schemas
        .expect_find_product_schema()
        .returning(move |_| Box::pin(async move { Ok(Some(listing_source_product_schemas(id))) }));
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schemas),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

fn request(pattern: ProductUrlPattern) -> ScrapeRequest {
    ScrapeRequest {
        product_url_pattern: Some(pattern),
        ..normal_request(&listing_source_id(), &product_url())
    }
}

#[rstest::rstest]
#[case::without_product_markup(markup_pattern(), "describes no single product")]
#[case::the_product_page_selector_does_not_match(selector_pattern(), "body.single-post")]
#[tokio::test]
async fn should_rule_a_never_captured_page_that_fails_the_product_page_test_no_product_page(
    #[case] pattern: ProductUrlPattern,
    #[case] named: &str,
) {
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_rule_no_product_page()
        .once()
        .withf(|_, url| *url == product_url())
        .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

    let result = scraper(sample_html(), candidates)
        .scrape(request(pattern))
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url, details })
            if *url == product_url() && details.contains(named)),
        "{result:?}"
    );
}

#[rstest::rstest]
#[case::a_product_page_under_the_requirement(product_page(), markup_pattern(), None)]
#[case::a_captured_listing_that_lost_its_markup(
    sample_html(),
    markup_pattern(),
    Some(vec![4; 32])
)]
#[case::a_page_the_product_page_selector_matches(post_page(), selector_pattern(), None)]
#[case::a_captured_listing_the_selector_no_longer_matches(
    sample_html(),
    selector_pattern(),
    Some(vec![4; 32])
)]
#[case::a_page_under_a_pattern_without_the_requirement(
    sample_html(),
    ProductUrlPattern::parse("/products/").unwrap_or_else(|error| panic!("{error}")),
    None
)]
#[tokio::test]
async fn should_scrape_the_page_when_the_requirement_does_not_apply(
    #[case] html: String,
    #[case] pattern: ProductUrlPattern,
    #[case] captured_raw_input_sha256: Option<Vec<u8>>,
) {
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();

    let result = scraper(html, candidates)
        .scrape(ScrapeRequest {
            last_source_listing_id: captured_raw_input_sha256
                .as_ref()
                .map(|_| "SKU-42".to_owned()),
            expected_last_captured_raw_input_sha256: captured_raw_input_sha256,
            ..request(pattern)
        })
        .await
        .result;

    assert!(matches!(result, Ok(Some(_))), "{result:?}");
}
