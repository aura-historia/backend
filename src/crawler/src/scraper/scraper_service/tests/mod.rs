use listing_source_core::ListingSourceId;
mod bookkeeping;
mod budget;
mod cached_schema_selection;
mod empty_document;
mod fresh_schema_generation;
mod happy_path;
mod hash_skip;
mod image_evidence;
mod listing_rows;
mod manual_schema_authoring;
mod numeric_price;
mod placeholder_page;
mod product_markup_requirement;
mod redirect_guard;
mod removed_page;
mod richest_schema_selection;
mod schema_fallback;
mod seed_pages;
mod stale_url_class;
mod transport_failure;

// ---------------------------------------------------------------------------
// Shared test helpers
// ---------------------------------------------------------------------------

use crate::scraper::candidate_service::MockScraperCandidateService;
use crate::scraper::css_selector::product_schema::{
    ListingSourceProductSchema, ProductCssSelectorSchema,
};
use crate::scraper::css_selector::product_schema_service::{
    GeneratedProductSchemas, GeneratedSingleSchema, MockProductListingSchemaService,
    SchemaLlmEvaluation, SchemaLlmEvaluationConfidence, SchemaLlmEvaluationDecision,
};
use crate::scraper::css_selector::rule::{
    CssSelector, ExtractionCardinality, ExtractionKind, ExtractionRule,
};
use crate::scraper::scraper_service::domain::product::with_scrape_observation;
use crate::scraper::scraper_service::html_fetcher::{FetchedHtml, MockHtmlFetcher};
use crate::scraper::scraper_service::service::{
    DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE, ScraperServiceImpl,
};
use crate::scraper::scraper_service::{ScrapeMode, ScrapeRequest, ScraperService};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::classification::url_metadata::{CrawlerDisposition, CrawlerUrlWriteOutcome};
use std::future::Future;
use std::sync::Arc;
use time::OffsetDateTime;
use url::Url;

pub(super) fn listing_source_id() -> ListingSourceId {
    ListingSourceId::new()
}

pub(super) fn product_url() -> Url {
    Url::parse("https://example.com/products/123").unwrap()
}

pub(super) fn primary_only_request(
    listing_source_id: &ListingSourceId,
    url: &Url,
) -> ScrapeRequest {
    ScrapeRequest {
        listing_source_id: *listing_source_id,
        url: url.clone(),
        crawl_host: crate::network::policy::canonical_crawl_host(
            url.host_str().unwrap_or_default(),
        ),
        source_record_key: url.to_string(),
        last_source_listing_id: None,
        product_url_pattern: None,
        last_scraped_hash: None,
        last_scraped_schema_fingerprint: None,
        expected_last_captured_raw_input_sha256: None,
        mode: ScrapeMode::PrimaryOnly,
    }
}

pub(super) fn primary_only_request_with_pattern(
    listing_source_id: &ListingSourceId,
    url: &Url,
    product_url_pattern: &str,
) -> ScrapeRequest {
    ScrapeRequest {
        product_url_pattern: ProductUrlPattern::parse(product_url_pattern).ok(),
        ..primary_only_request(listing_source_id, url)
    }
}

pub(super) fn normal_request(listing_source_id: &ListingSourceId, url: &Url) -> ScrapeRequest {
    ScrapeRequest {
        mode: ScrapeMode::Normal,
        ..primary_only_request(listing_source_id, url)
    }
}

pub(super) fn normal_request_with_pattern(
    listing_source_id: &ListingSourceId,
    url: &Url,
    product_url_pattern: &str,
) -> ScrapeRequest {
    ScrapeRequest {
        mode: ScrapeMode::Normal,
        ..primary_only_request_with_pattern(listing_source_id, url, product_url_pattern)
    }
}

pub(super) fn sample_html() -> String {
    r#"<!DOCTYPE html>
    <html>
    <body>
      <main>
        <span id="product-id">SKU-42</span>
        <h1>Biedermeier Chair</h1>
        <span id="state">In Stock</span>
        <img src="/images/chair-640x640.jpg">
      </main>
    </body>
    </html>"#
        .to_string()
}

/// A product page that names no item, as Silver Objects renders some: the title element
/// exists and is empty, while state, identity and image are present.
pub(super) fn untitled_html() -> String {
    r#"<!DOCTYPE html>
    <html>
    <body>
      <main>
        <span id="product-id">1208922</span>
        <div class="item-title"><h1 class="item-title" itemprop="name"></h1></div>
        <span id="state">Request for more info</span>
        <img src="/galleries/chandelier-820256-nl-middle.jpg">
      </main>
    </body>
    </html>"#
        .to_string()
}

/// [`minimal_schema`] with the title rule of the template [`untitled_html`] follows.
pub(super) fn item_title_schema() -> ProductCssSelectorSchema {
    let mut schema = minimal_schema();
    schema.title.as_mut().unwrap().selector = CssSelector::from("h1.item-title");
    schema
}

pub(super) fn fetch_result(html: String) -> FetchedHtml {
    FetchedHtml::new(html, product_url(), reqwest::StatusCode::OK)
}

pub(super) fn fetch_result_for(html: String, final_url: Url) -> FetchedHtml {
    FetchedHtml::new(html, final_url, reqwest::StatusCode::OK)
}

pub(super) async fn with_test_scrape_observation<F, T>(future: F) -> T
where
    F: Future<Output = T>,
{
    let (result, _) = with_scrape_observation(future).await;
    result
}

pub(super) fn minimal_schema() -> ProductCssSelectorSchema {
    let text_rule = |selector: &str| ExtractionRule {
        selector: CssSelector::from(selector),
        additional_selectors: vec![],
        extract: ExtractionKind::Text,
        cardinality: ExtractionCardinality::First,
    };
    let attr_rule_all = |selector: &str, attr: &str| ExtractionRule {
        selector: CssSelector::from(selector),
        additional_selectors: vec![],
        extract: ExtractionKind::Attribute { name: attr.into() },
        cardinality: ExtractionCardinality::All,
    };

    ProductCssSelectorSchema {
        source_listing_id: Some(text_rule("#product-id")),
        title: Some(text_rule("h1")),
        description: None,
        price: None,
        price_estimate_min: None,
        price_estimate_max: None,
        state: Some(text_rule("#state")),
        images: Some(attr_rule_all("img", "src")),
        raw_attributes: Default::default(),
        sanitize: Default::default(),
    }
}

pub(super) fn listing_source_product_schemas(
    listing_source_id: ListingSourceId,
) -> ListingSourceProductSchema {
    let schema = minimal_schema();
    ListingSourceProductSchema {
        listing_source_id,
        product_schemas: vec![schema],
        created: OffsetDateTime::now_utc(),
        updated: OffsetDateTime::now_utc(),
    }
}

pub(super) fn generated_schemas(
    schemas: Vec<ProductCssSelectorSchema>,
    confidence: SchemaLlmEvaluationConfidence,
) -> GeneratedProductSchemas {
    GeneratedProductSchemas {
        schemas,
        evaluation: SchemaLlmEvaluation {
            decision: if confidence == SchemaLlmEvaluationConfidence::High {
                SchemaLlmEvaluationDecision::Approve
            } else {
                SchemaLlmEvaluationDecision::NeedsHumanReview
            },
            confidence,
            approved_by_llm: false,
            summary: "Selectors are product-specific.".to_string(),
            risks: Vec::new(),
        },
    }
}

pub(super) fn schema_evaluation(confidence: SchemaLlmEvaluationConfidence) -> SchemaLlmEvaluation {
    SchemaLlmEvaluation {
        decision: if confidence == SchemaLlmEvaluationConfidence::High {
            SchemaLlmEvaluationDecision::Approve
        } else {
            SchemaLlmEvaluationDecision::NeedsHumanReview
        },
        confidence,
        approved_by_llm: false,
        summary: "Selectors are product-specific.".to_string(),
        risks: Vec::new(),
    }
}

pub(super) fn generated_single_product(
    schema: ProductCssSelectorSchema,
    confidence: SchemaLlmEvaluationConfidence,
) -> GeneratedSingleSchema {
    GeneratedSingleSchema::ProductListing {
        schema: Box::new(schema),
        evaluation: schema_evaluation(confidence),
    }
}

/// Crawler disposition changes only after the cron-owned canonical handoff, not inside scraping.
pub(super) fn expect_successful_bookkeeping(
    _: &mut MockScraperCandidateService,
    _: ListingSourceId,
    _: Url,
    _: CrawlerDisposition,
) {
}

pub(super) fn expect_budget_increment(cand_svc: &mut MockScraperCandidateService, times: usize) {
    cand_svc
        .expect_try_increment_listing_source_llm_calls_with_limit()
        .times(times)
        .returning(|_, _, _| Box::pin(async { Ok(true) }));
}
