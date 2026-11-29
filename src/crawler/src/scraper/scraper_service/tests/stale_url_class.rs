//! A URL stored as a product URL that the live pattern no longer takes, such as one a crawl that
//! began under an earlier pattern stored after a narrowing was approved, opens no review and costs
//! no LLM call when it fails every cached schema: it is classified as other. A captured listing is
//! never dropped that way and goes on to authoring. The same holds for a URL the pattern of a
//! pending narrowing review would no longer take, while that review is decided.

use super::manual_schema_authoring::{
    cached_schemas, insert_listing_source, pending_review_id, schema_service_without_generation,
    scraper_with_review_gate, stale_schema,
};
use super::*;
use crate::authoring::CrawlerAuthoringMode;
use crate::review::model::{UrlPatternDecision, UrlPatternReviewCandidate};
use crate::review::repository::{CrawlerReviewRepository, URL_PATTERN_NARROWING_REASON};
use crate::scraper::scraper_service::ScraperError;
use crate::spider::classification::url_metadata::UrlClass;
use test_api::IntegrationTestService as _;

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

/// The live pattern, which still takes [`gallery_url`] while the narrowing that drops it is pending.
const LIVE: &str = r"/products/[^/]+$";

fn live_request(id: &ListingSourceId) -> ScrapeRequest {
    ScrapeRequest {
        product_url_pattern: ProductUrlPattern::parse(LIVE).ok(),
        ..normal_request(id, &gallery_url())
    }
}

/// Opens, as an author's proposal does, a pending narrowing review of the ListingSource whose
/// candidate is the live pattern with the gallery pages excluded.
async fn pending_narrowing(pool: &sqlx::PgPool, id: &ListingSourceId) {
    let live = ProductUrlPattern::parse(LIVE).unwrap();
    let narrowed = live.clone().with_exclude(Some(NARROWED_EXCLUDING)).unwrap();
    let candidate =
        UrlPatternReviewCandidate::new(UrlPatternDecision::of_pattern(&narrowed), Some(&live));
    sqlx::query(
        "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, \
                                      candidate_payload, validation_summary) \
         VALUES ($1, $2, 'URL_PATTERN', 'PENDING_REVIEW', $3, $4, '{}'::jsonb)",
    )
    .bind(crate::CrawlerReviewId::new().as_uuid())
    .bind(id.as_uuid())
    .bind(URL_PATTERN_NARROWING_REASON)
    .bind(serde_json::to_value(&candidate).unwrap())
    .execute(pool)
    .await
    .unwrap_or_else(|error| panic!("open the narrowing review: {error}"));
}

/// While a narrowing is pending, a never-captured page it drops is classified as other instead of
/// opening one more review; without the narrowing the same page opens a review.
#[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
async fn should_classify_a_url_a_pending_narrowing_drops_as_other_instead_of_opening_a_review() {
    let pool = test_api::get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let gate = |id: ListingSourceId, candidates| {
        let mut fetcher = MockHtmlFetcher::new();
        fetcher
            .expect_fetch()
            .once()
            .returning(|_| Box::pin(async { Ok(fetch_result_for(sample_html(), gallery_url())) }));
        scraper_with_review_gate(
            fetcher,
            schema_service_without_generation(Some(cached_schemas(id, vec![stale_schema()]))),
            repository.clone(),
            candidates,
            CrawlerAuthoringMode::Agent,
        )
    };
    let narrowed = insert_listing_source(&pool).await;
    pending_narrowing(&pool, &narrowed).await;

    let result = gate(narrowed, candidates_classifying_other())
        .scrape(live_request(&narrowed))
        .await
        .result;

    assert!(
        matches!(&result, Err(ScraperError::NotProductPage { url, .. }) if *url == gallery_url()),
        "{result:?}"
    );
    let mut unchanged = MockScraperCandidateService::new();
    unchanged.expect_set_class().never();
    let without_narrowing = insert_listing_source(&pool).await;
    let result = gate(without_narrowing, unchanged)
        .scrape(live_request(&without_narrowing))
        .await
        .result;
    pending_review_id(result);
}
