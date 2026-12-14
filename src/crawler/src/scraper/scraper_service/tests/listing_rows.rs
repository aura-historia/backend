//! Under a URL pattern with a listing-row rule, a listing page's scrape stores the item URL of
//! each of its rows instead of capturing the page, and an item whose listing page no longer shows
//! its row is removed when captured and ruled no product page when never captured; a listing page
//! without rows shows nothing about its items (`docs/crawler/extraction-and-review.md#listing-rows`).

use super::*;
use crate::scraper::candidate_service::RedirectDestination;
use crate::scraper::scraper_service::domain::errors::RemovalEvidenceKind;
use crate::scraper::scraper_service::html_fetcher::listing_rows::ListingRowFinding;
use crate::scraper::scraper_service::{FetchError, ScraperError};
use crate::spider::classification::listing_rows::{ListingRows, RowKey};

const STORE: &str = r#"<html><body><h1>Gemälde</h1>
    <div id="cc-m-product-1"><h4>Landschaft 1942</h4></div>
    <div id="cc-m-product-2"><h4>Stillleben</h4></div></body></html>"#;

fn store_url() -> Url {
    Url::parse("https://example.com/gemaelde/").unwrap_or_else(|error| panic!("{error}"))
}

fn item(key: &str) -> Url {
    Url::parse(&format!("https://example.com/gemaelde/?aura-row={key}"))
        .unwrap_or_else(|error| panic!("{error}"))
}

fn rows_pattern() -> ProductUrlPattern {
    ProductUrlPattern::parse("/gemaelde/")
        .and_then(|pattern| {
            pattern.with_listing_rows(Some(ListingRows {
                row: "div[id^=cc-m-product-]".to_owned(),
                key: RowKey::Attribute {
                    name: "id".to_owned(),
                },
            }))
        })
        .unwrap_or_else(|error| panic!("{error}"))
}

fn scraper(
    fetched: Result<FetchedHtml, FetchError>,
    candidates: MockScraperCandidateService,
) -> ScraperServiceImpl {
    let mut schemas = MockProductListingSchemaService::new();
    schemas
        .expect_find_product_schema()
        .returning(|_| Box::pin(async { Ok(None) }));
    scraper_with_schemas(fetched, candidates, schemas)
}

fn scraper_with_schemas(
    fetched: Result<FetchedHtml, FetchError>,
    candidates: MockScraperCandidateService,
    schemas: MockProductListingSchemaService,
) -> ScraperServiceImpl {
    let mut fetcher = MockHtmlFetcher::new();
    fetcher.expect_fetch().once().returning(move |_| {
        let fetched = fetched.clone();
        Box::pin(async move { fetched })
    });
    fetcher.expect_domain_fetch_stats().returning(|_| None);
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schemas),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

fn request(url: Url, captured: bool) -> ScrapeRequest {
    let captured_hash = captured.then(|| vec![4; 32]);
    ScrapeRequest {
        product_url_pattern: Some(rows_pattern()),
        last_source_listing_id: captured.then(|| "SKU-42".to_owned()),
        expected_last_captured_raw_input_sha256: captured_hash,
        ..normal_request(&listing_source_id(), &url)
    }
}

fn missing_row(finding: ListingRowFinding) -> Result<FetchedHtml, FetchError> {
    Err(FetchError::ListingRow {
        item_url: item("cc-m-product-9"),
        finding,
        source: None,
    })
}

#[tokio::test]
async fn should_store_the_item_urls_of_a_listing_page_instead_of_capturing_it() {
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_register_listing_row_urls()
        .once()
        .withf(|_, _, urls| urls == [item("cc-m-product-1"), item("cc-m-product-2")])
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    candidates
        .expect_touch_scraped()
        .once()
        .withf(|_, url, _, fingerprint, _| *url == store_url() && fingerprint == "LISTING_ROWS")
        .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

    let result = scraper(
        Ok(fetch_result_for(STORE.to_owned(), store_url())),
        candidates,
    )
    .scrape(request(store_url(), false))
    .await
    .result;

    assert!(matches!(result, Ok(None)), "{result:?}");
}

/// A listing page is no product page: neither its removed-page templates nor its product schemas
/// are read on it, so a sold notice written for its rows cannot fail its scrape.
#[tokio::test]
async fn should_expand_a_listing_page_before_any_check_of_a_product_page() {
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_register_listing_row_urls()
        .once()
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    candidates
        .expect_touch_scraped()
        .once()
        .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    let mut schemas = MockProductListingSchemaService::new();
    schemas.expect_find_product_schema().never();

    let result = scraper_with_schemas(
        Ok(fetch_result_for(STORE.to_owned(), store_url())),
        candidates,
        schemas,
    )
    .scrape(request(store_url(), false))
    .await
    .result;

    assert!(matches!(result, Ok(None)), "{result:?}");
}

/// A deleted category the shop sends to its homepage lists the homepage's rows, which are no items
/// of that page.
#[tokio::test]
async fn should_store_no_item_url_of_a_listing_page_that_redirected_off_the_pattern() {
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_register_listing_row_urls().never();
    candidates
        .expect_touch_scraped()
        .returning(|_, _, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    candidates
        .expect_redirect_destination()
        .returning(|_, _| Box::pin(async { Ok(RedirectDestination::Unknown) }));

    let result = scraper(
        Ok(fetch_result_for(
            STORE.to_owned(),
            Url::parse("https://example.com/").unwrap_or_else(|error| panic!("{error}")),
        )),
        candidates,
    )
    .scrape(request(store_url(), false))
    .await
    .result;

    assert!(!matches!(result, Ok(Some(_))), "{result:?}");
}

#[tokio::test]
async fn should_remove_a_captured_item_its_listing_page_no_longer_shows() {
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();

    let result = scraper(missing_row(ListingRowFinding::Gone), candidates)
        .scrape(request(item("cc-m-product-9"), true))
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::ProductListingRemoved(removal))
            if removal.evidence.kind == RemovalEvidenceKind::ListingRowGone),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_rule_a_never_captured_item_its_listing_page_no_longer_shows_no_product_page() {
    let mut candidates = MockScraperCandidateService::new();
    candidates
        .expect_rule_no_product_page()
        .once()
        .withf(|_, url| *url == item("cc-m-product-9"))
        .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

    let result = scraper(missing_row(ListingRowFinding::Gone), candidates)
        .scrape(request(item("cc-m-product-9"), false))
        .await
        .result;

    assert!(
        matches!(result, Err(ScraperError::NotProductPage { .. })),
        "{result:?}"
    );
}

#[rstest::rstest]
#[case::a_listing_page_without_rows(ListingRowFinding::NoRows)]
#[case::a_host_without_a_rule(ListingRowFinding::NoRule)]
#[case::a_key_on_several_rows(ListingRowFinding::Ambiguous)]
#[case::a_rule_that_cannot_be_read(ListingRowFinding::RuleUnavailable)]
#[tokio::test]
async fn should_fail_a_captured_item_without_removing_it_when_its_page_shows_nothing_of_it(
    #[case] finding: ListingRowFinding,
) {
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();

    let result = scraper(missing_row(finding), candidates)
        .scrape(request(item("cc-m-product-9"), true))
        .await
        .result;

    assert!(
        matches!(result, Err(ScraperError::HttpError { .. })),
        "{result:?}"
    );
}

/// An item whose listing page moved to another listing page that shows no rows, such as a
/// category renamed and emptied, is no product page there: the moved page is not captured as the
/// item, and the item fails as on a listing page without rows.
#[tokio::test]
async fn should_capture_no_listing_page_an_items_moved_listing_page_now_is() {
    let pattern = ProductUrlPattern::parse("/(gemaelde|moebel)/")
        .and_then(|pattern| pattern.with_listing_rows(rows_pattern().listing_rows().cloned()))
        .unwrap_or_else(|error| panic!("{error}"));
    let moved = Url::parse("https://example.com/moebel/").unwrap_or_else(|error| panic!("{error}"));
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();

    let result = scraper(
        Ok(fetch_result_for(
            "<html><body><h1>Möbel</h1><p>Derzeit keine Angebote.</p></body></html>".to_owned(),
            moved,
        )),
        candidates,
    )
    .scrape(ScrapeRequest {
        product_url_pattern: Some(pattern),
        ..request(item("cc-m-product-9"), true)
    })
    .await
    .result;

    assert!(
        matches!(result, Err(ScraperError::HttpError { .. })),
        "{result:?}"
    );
}

/// An item stored on a host the source left, which has no listing-row rule, follows its listing
/// page's redirect to the item's row on the crawl host through the crawler's row fetcher, and a
/// crawl host page that is another listing page without rows holds no row of it, whose page is
/// named in the failure.
#[tokio::test]
async fn should_follow_an_items_listing_page_onto_the_crawl_host_to_its_row() {
    use crate::scraper::scraper_service::html_fetcher::listing_rows::ListingRowFetcher;
    use crate::spider::classification::listing_rows::MockListingRowRules;

    let old_item = Url::parse("https://old-example.com/gemaelde/?aura-row=cc-m-product-9")
        .unwrap_or_else(|error| panic!("{error}"));
    let pattern = ProductUrlPattern::parse("/(gemaelde|moebel)/")
        .and_then(|pattern| pattern.with_listing_rows(rows_pattern().listing_rows().cloned()))
        .unwrap_or_else(|error| panic!("{error}"));
    let mut shop = MockHtmlFetcher::new();
    shop.expect_fetch()
        .once()
        .withf(|fetched| fetched.as_str() == "https://old-example.com/gemaelde/")
        .returning(|_| {
            Box::pin(async {
                Err(FetchError::RedirectOffHost {
                    target: store_url(),
                })
            })
        });
    shop.expect_fetch()
        .once()
        .withf(|fetched| fetched == &store_url())
        .returning(|_| {
            Box::pin(async {
                Ok(fetch_result_for(
                    "<html><body><h1>Möbel</h1><p>Derzeit keine Angebote.</p></body></html>"
                        .to_owned(),
                    Url::parse("https://example.com/moebel/")
                        .unwrap_or_else(|error| panic!("{error}")),
                ))
            })
        });
    shop.expect_domain_fetch_stats().returning(|_| None);
    let mut rules = MockListingRowRules::new();
    rules.expect_listing_rows_on().returning(|host| {
        let rule = (host == "example.com")
            .then(|| rows_pattern().listing_rows().cloned())
            .flatten();
        Box::pin(async move { Ok(rule) })
    });
    let mut schemas = MockProductListingSchemaService::new();
    schemas
        .expect_find_product_schema()
        .returning(|_| Box::pin(async { Ok(None) }));
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_rule_no_product_page().never();
    let scraper = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(ListingRowFetcher::new(Arc::new(shop), Arc::new(rules))),
        Box::new(schemas),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let result = scraper
        .scrape(ScrapeRequest {
            product_url_pattern: Some(pattern),
            crawl_host: crate::network::policy::canonical_crawl_host("example.com"),
            ..request(old_item, true)
        })
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::HttpError { details, .. })
            if details.contains("https://example.com/moebel/")),
        "{result:?}"
    );
}
