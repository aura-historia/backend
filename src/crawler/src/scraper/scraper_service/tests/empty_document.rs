//! A page that answers an empty document is kept out of schema authoring in every authoring mode:
//! it opens, joins and waits on no review and costs no LLM call; a captured listing is kept.

use super::manual_schema_authoring::{
    cached_schemas, insert_listing_source, open_pending_schema_review, pending_review_id,
    schema_service_without_generation, scraper_with_review_gate, stale_schema,
};
use super::*;
use crate::authoring::CrawlerAuthoringMode;
use crate::review::repository::CrawlerReviewRepository;
use crate::scraper::scraper_service::ScraperError;
use test_api::IntegrationTestService as _;

/// The empty body a shop answers for a deleted product, with the markup a parser adds.
const EMPTY_DOCUMENT: &str =
    "<html><head><meta charset=\"utf-8\"></head><body>\n<script></script></body></html>";

/// A shop's access check: as near-empty, but a form a browser submits, so not an empty document.
const ACCESS_CHECK: &str = "<html><body><form name=\"check\" method=\"post\"><input type=\"hidden\" name=\"is_newpage_ip_limit\" value=\"1\"></form></body></html>";

fn fetcher_returning(html: &'static str) -> MockHtmlFetcher {
    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .once()
        .returning(move |_| Box::pin(async move { Ok(fetch_result(html.to_owned())) }));
    fetcher
}

/// Expects the verdict that `url` answers an empty document, which classifies it as other and
/// keeps it so through crawls.
fn candidates_classifying_other(url: &Url) -> MockScraperCandidateService {
    let mut candidates = MockScraperCandidateService::new();
    let expected_url = url.clone();
    candidates
        .expect_rule_no_product_page()
        .once()
        .withf(move |_, received_url| received_url == &expected_url)
        .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    candidates.expect_set_class().never();
    candidates
}

/// A ListingSource without a review gate (`auto` mode, as before reviews existed) whose cached
/// schema fails the page: without the rule the page would ask the LLM for a fresh schema.
fn auto_scraper(
    id: ListingSourceId,
    candidates: MockScraperCandidateService,
) -> ScraperServiceImpl {
    auto_scraper_serving(EMPTY_DOCUMENT, id, candidates)
}

/// [`auto_scraper`] with the shop answering `html`.
fn auto_scraper_serving(
    html: &'static str,
    id: ListingSourceId,
    candidates: MockScraperCandidateService,
) -> ScraperServiceImpl {
    ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher_returning(html)),
        Box::new(schema_service_without_generation(Some(cached_schemas(
            id,
            vec![stale_schema()],
        )))),
        Arc::new(candidates),
        1,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    )
}

#[tokio::test]
async fn should_classify_an_uncaptured_empty_document_as_other_without_generating_a_schema() {
    let id = listing_source_id();
    let url = product_url();
    let service = auto_scraper(id, candidates_classifying_other(&url));

    let result = service.scrape(normal_request(&id, &url)).await.result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url: reported, .. }) if *reported == url),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_keep_a_captured_listing_whose_page_answers_an_empty_document() {
    let id = listing_source_id();
    let url = product_url();
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_set_class().never();
    let service = auto_scraper(id, candidates);

    let result = service
        .scrape(ScrapeRequest {
            last_source_listing_id: Some("SKU-42".to_owned()),
            expected_last_captured_raw_input_sha256: Some(vec![4; 32]),
            ..normal_request(&id, &url)
        })
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::EmptyDocument { url: reported }) if *reported == url),
        "{result:?}"
    );
}

/// A deleted product's answer that only alerts and navigates to the homepage removes the captured
/// listing, as a redirect to the homepage does.
#[tokio::test]
async fn should_remove_a_captured_listing_whose_page_only_navigates_to_the_homepage() {
    let id = listing_source_id();
    let url = product_url();
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_set_class().never();
    let service = auto_scraper_serving(
        "<script>alert('Product not found');parent.location.href='/';</script>",
        id,
        candidates,
    );

    let result = service
        .scrape(ScrapeRequest {
            last_source_listing_id: Some("SKU-42".to_owned()),
            expected_last_captured_raw_input_sha256: Some(vec![4; 32]),
            ..normal_request(&id, &url)
        })
        .await
        .result;

    let Err(ScraperError::ProductListingRemoved(removal)) = result else {
        panic!("expected a removal, got {result:?}");
    };
    assert_eq!(removal.url, url);
    assert_eq!(
        removal.evidence.kind,
        crate::scraper::scraper_service::RemovalEvidenceKind::RedirectToHomepage
    );
    assert_eq!(
        removal.evidence.final_url.as_ref().map(Url::as_str),
        Some("https://example.com/")
    );
}

#[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
async fn should_open_no_review_for_an_empty_document_before_any_schema_is_cached() {
    let pool = test_api::get_postgres_client().await;
    let id = insert_listing_source(&pool).await;
    let url = product_url();
    let repository = CrawlerReviewRepository::new(pool.clone());
    let service = scraper_with_review_gate(
        fetcher_returning(EMPTY_DOCUMENT),
        schema_service_without_generation(None),
        repository.clone(),
        candidates_classifying_other(&url),
        CrawlerAuthoringMode::Agent,
    );

    let result = service.scrape(normal_request(&id, &url)).await.result;

    assert!(
        matches!(result, Err(ScraperError::NotProductPage { .. })),
        "{result:?}"
    );
    assert_eq!(
        repository
            .latest_pending_review_id(&id, "PRODUCT_SCHEMA")
            .await
            .unwrap_or_else(|error| panic!("read pending reviews: {error}")),
        None
    );
}

#[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
async fn should_not_join_a_pending_review_with_an_empty_document() {
    let pool = test_api::get_postgres_client().await;
    let id = insert_listing_source(&pool).await;
    let url = product_url();
    let repository = CrawlerReviewRepository::new(pool.clone());
    let pending = open_pending_schema_review(&repository, &id).await;
    let service = scraper_with_review_gate(
        fetcher_returning(EMPTY_DOCUMENT),
        schema_service_without_generation(Some(cached_schemas(id, vec![stale_schema()]))),
        repository.clone(),
        candidates_classifying_other(&url),
        CrawlerAuthoringMode::Agent,
    );

    let result = service.scrape(normal_request(&id, &url)).await.result;

    assert!(
        matches!(result, Err(ScraperError::NotProductPage { .. })),
        "{result:?}"
    );
    let review = repository
        .get_review(pending)
        .await
        .unwrap_or_else(|error| panic!("read the pending review: {error}"));
    assert!(
        review.pages.iter().all(|page| page.url != url.as_str()),
        "the empty page joined the review"
    );
}

#[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
async fn should_still_open_a_review_for_a_near_empty_access_check_page() {
    let pool = test_api::get_postgres_client().await;
    let id = insert_listing_source(&pool).await;
    let url = product_url();
    let repository = CrawlerReviewRepository::new(pool.clone());
    let mut candidates = MockScraperCandidateService::new();
    candidates.expect_set_class().never();
    let service = scraper_with_review_gate(
        fetcher_returning(ACCESS_CHECK),
        schema_service_without_generation(Some(cached_schemas(id, vec![stale_schema()]))),
        repository.clone(),
        candidates,
        CrawlerAuthoringMode::Agent,
    );

    let result = service.scrape(normal_request(&id, &url)).await.result;

    let review = repository
        .get_review(pending_review_id(result))
        .await
        .unwrap_or_else(|error| panic!("read the review: {error}"));
    assert_eq!(review.pages[0].url, url.as_str());
}
