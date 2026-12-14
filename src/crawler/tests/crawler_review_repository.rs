use crawler::CrawlerReviewId;
use crawler::authoring::CrawlerAuthoringMode;
use crawler::review::agent_decisions::{AgentDecisionPolicy, AgentLimits};
use crawler::review::model::{
    AutoSchemaEvaluationOutcome, ListWindow, ReviewActor, SitemapSection, SourceActivity,
    SourceStatus, UrlPatternDecision, UrlPatternReviewCandidate, sitemap_sections_of,
};
use crawler::review::model::{
    PAGE_ROLE_PRIMARY, PAGE_ROLE_TRIGGERING_GENERATION_PAGE, STATUS_APPROVED,
    STATUS_PENDING_REVIEW, SchemaPageReference, SchemaReviewPageInput,
};
use crawler::review::page_coverage::{IncompleteCoverage, ReviewPageCoverage};
use crawler::review::readers::{
    ListingSourceOverviewReader, ListingSourceQuery, ReviewQuery, ReviewQueueReader,
};
use crawler::review::repository::{
    Approval, CrawlerReviewRepository, ReviewRepositoryError, SchemaReviewWithStatusInput,
};
use crawler::review::row_identity_sweep::SweptListingPage;
use crawler::scraper::candidate_service::{
    FetchFailureRequest, RemovalCompletion, SchemaReviewWait, SchemaReviewWaitRequest,
    ScraperCandidateService, ScraperCandidateServiceImpl,
};
use crawler::scraper::css_selector::product_schema::{
    ListingSourceProductSchema, ProductCssSelectorSchema,
};
use crawler::scraper::css_selector::product_schema_repository::{
    ListingSourceProductSchemaRepository, ListingSourceProductSchemaRepositoryImpl,
};
use crawler::scraper::css_selector::product_schema_service::{
    SchemaLlmEvaluationConfidence, SchemaLlmEvaluationDecision,
};
use crawler::scraper::css_selector::removed_page_schema::{
    ListingSourceRemovedPageSchema, RemovedPageSchema,
};
use crawler::scraper::css_selector::removed_page_schema_repository::{
    RemovedPageSchemaRepository, RemovedPageSchemaRepositoryImpl,
};
use crawler::scraper::css_selector::rule::{ExtractionCardinality, ExtractionKind, ExtractionRule};
use crawler::scraper::removal_guard::MassRemovalConfirmationHours;
use crawler::spider::candidate_service::{
    AWAITING_URL_PATTERN_REVIEW_CRAWL_OUTCOME, NEEDS_OPERATOR_CRAWL_OUTCOME,
    SpiderCandidateService, SpiderCandidateServiceImpl, UrlPatternReviewWaitWrite,
};
use crawler::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use crawler::spider::classification::url_classifier::UrlClassifier;
use crawler::spider::classification::url_metadata::{
    CrawlerDisposition, CrawlerUrlWriteOutcome, UrlClass,
};
use crawler::spider::classification::url_metadata_repository::{
    DiscoveredUrl, UrlMetadataRepository, UrlMetadataRepositoryImpl,
};
use crawler::spider::crawled_root::CrawledRoot;
use crawler::spider::local_lock::{LocalLockManager, WorkLock, WorkLockScope};
use listing_source_core::ListingSourceId;
use regex::Regex;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use test_api::*;
use time::OffsetDateTime;
use uuid::Uuid;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

fn discovered(urls: &[url::Url], classes: &[UrlClass]) -> Vec<DiscoveredUrl> {
    assert_eq!(urls.len(), classes.len());
    urls.iter()
        .zip(classes)
        .map(|(url, class)| DiscoveredUrl {
            url: url.clone(),
            url_class: *class,
            canonical: None,
        })
        .collect()
}

fn rule(selector: &str) -> ExtractionRule {
    ExtractionRule {
        selector: selector.into(),
        additional_selectors: vec![],
        extract: ExtractionKind::Text,
        cardinality: ExtractionCardinality::First,
    }
}

fn image_rule(selector: &str) -> ExtractionRule {
    ExtractionRule {
        selector: selector.into(),
        additional_selectors: vec![],
        extract: ExtractionKind::Attribute { name: "src".into() },
        cardinality: ExtractionCardinality::All,
    }
}

fn schema(title_selector: &str) -> ProductCssSelectorSchema {
    ProductCssSelectorSchema {
        source_listing_id: Some(rule("span.id")),
        title: Some(rule(title_selector)),
        description: None,
        price: None,
        price_estimate_min: None,
        price_estimate_max: None,
        state: Some(rule("span.state")),
        images: Some(image_rule("img.product")),
        raw_attributes: Default::default(),
        sanitize: Default::default(),
    }
}

async fn insert_listing_source(pool: &PgPool, listing_source_id: ListingSourceId) {
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, created, updated) \
         VALUES ($1, 'Test source', 'test-source', TRUE, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .execute(pool)
    .await
    .unwrap();
}

/// The crawl root URL of a ListingSource whose shop is at the canonical host `crawl_host`.
fn crawl_root_url(crawl_host: &str) -> String {
    format!("https://{crawl_host}/")
}

/// Gives the ListingSource the crawl root of its shop at the canonical host `crawl_host`.
async fn set_crawl_root(pool: &PgPool, listing_source_id: ListingSourceId, crawl_host: &str) {
    sqlx::query(
        "UPDATE listing_sources SET crawl_root_url = $2, crawl_host = $3 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(crawl_root_url(crawl_host))
    .bind(crawl_host)
    .execute(pool)
    .await
    .unwrap();
}

/// The candidate version a reviewer reads before editing the review's candidate.
async fn candidate_version(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> i64 {
    repository
        .get_review(review_id)
        .await
        .unwrap()
        .review
        .candidate_version
}

fn review_pages() -> Vec<SchemaReviewPageInput> {
    vec![SchemaReviewPageInput {
        url: "https://example.com/products/1".to_string(),
        role: PAGE_ROLE_PRIMARY.to_string(),
        raw_html: "<html><body><span class=\"id\">SKU</span><h1>Title</h1><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"></body></html>".to_string(),
    }]
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn fresh_generation_review_page_role_is_persisted() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;

    let review_id = review_repository
        .create_schema_review_with_status(SchemaReviewWithStatusInput {
            listing_source_id: &listing_source_id,
            reason: "fresh_schema_generation",
            schemas: &[schema("h1")],
            pages: vec![SchemaReviewPageInput {
                url: "https://example.com/products/1".to_string(),
                role: PAGE_ROLE_TRIGGERING_GENERATION_PAGE.to_string(),
                raw_html: "<html><body><h1>Title</h1></body></html>".to_string(),
            }],
            validation_summary: json!({}),
            status: STATUS_PENDING_REVIEW,
            notes: None,
        })
        .await
        .unwrap();

    assert_eq!(review_page_count(&pool, review_id).await, 1);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_define_database_defaults_for_crawler_object_ids() {
    let pool = get_postgres_client().await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*)::bigint, COUNT(column_default)::bigint \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() \
           AND (table_name, column_name) IN ( \
             ('crawler_reviews', 'review_id'), \
             ('crawler_review_pages', 'review_page_id'), \
             ('crawler_review_urls', 'review_url_id'), \
             ('crawler_review_events', 'event_id') \
           )",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(counts, (4, 0));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_persist_uuid_v7_for_generated_review_page_and_url_ids() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "generated-ids.example.com").await;

    let schema_review_id = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    let schema_detail = repository.get_review(schema_review_id).await.unwrap();

    assert_eq!(
        7,
        schema_detail.review.review_id.as_uuid().get_version_num()
    );
    assert_eq!(
        7,
        schema_detail.pages[0]
            .review_page_id
            .as_uuid()
            .get_version_num()
    );

    let pattern_review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&Regex::new("/product/").unwrap())),
            &["https://generated-ids.example.com/product/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    let pattern_detail = repository.get_review(pattern_review_id).await.unwrap();

    assert_eq!(
        7,
        pattern_detail.review.review_id.as_uuid().get_version_num()
    );
    assert_eq!(
        7,
        pattern_detail.urls[0]
            .review_url_id
            .as_uuid()
            .get_version_num()
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_surface_invalid_persisted_v4_review_id() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let invalid_persisted_review_id =
        Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap();
    sqlx::query(
        "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, validation_summary) \
         VALUES ($1, $2, 'PRODUCT_SCHEMA', 'PENDING_REVIEW', 'corrupt test row', '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(invalid_persisted_review_id)
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = ReviewQueueReader::of(&repository)
        .list_reviews(&ReviewQuery::default())
        .await;

    assert!(matches!(result, Err(sqlx::Error::Decode(_))));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_surface_invalid_persisted_v4_review_page_id() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    let invalid_persisted_page_id =
        Uuid::parse_str("00000000-0000-4000-8000-000000000002").unwrap();
    sqlx::query(
        "INSERT INTO crawler_review_pages (review_page_id, review_id, url, role, html_hash) \
         VALUES ($1, $2, 'https://example.com/products/corrupt', 'SEED', 'corrupt')",
    )
    .bind(invalid_persisted_page_id)
    .bind(review_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = repository.get_review_pages(review_id).await;

    assert!(matches!(result, Err(sqlx::Error::Decode(_))));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_surface_invalid_persisted_v4_review_url_id() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "corrupt-review-url.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&Regex::new("/product/").unwrap())),
            &["https://corrupt-review-url.example.com/product/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    let invalid_persisted_url_id = Uuid::parse_str("00000000-0000-4000-8000-000000000003").unwrap();
    sqlx::query(
        "INSERT INTO crawler_review_urls (review_url_id, review_id, url) \
         VALUES ($1, $2, 'https://corrupt-review-url.example.com/product/corrupt')",
    )
    .bind(invalid_persisted_url_id)
    .bind(review_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = repository.get_review(review_id).await;

    assert!(matches!(
        result,
        Err(ReviewRepositoryError::Database(sqlx::Error::Decode(_)))
    ));
}

async fn pending_review_count(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
    artifact_type: &str,
) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM crawler_reviews
         WHERE listing_source_id = $1 AND artifact_type = $2 AND status = 'PENDING_REVIEW'",
    )
    .bind(listing_source_id.as_uuid())
    .bind(artifact_type)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn review_page_count(pool: &PgPool, review_id: CrawlerReviewId) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM crawler_review_pages WHERE review_id = $1")
        .bind(review_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn review_url_count(pool: &PgPool, review_id: CrawlerReviewId) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM crawler_review_urls WHERE review_id = $1")
        .bind(review_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn review_count(pool: &PgPool, listing_source_id: ListingSourceId) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM crawler_reviews WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_roll_back_schema_review_when_evidence_insert_fails() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    sqlx::query(
        "CREATE FUNCTION fail_crawler_review_page_insert() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'injected review-page failure'; END; $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_crawler_review_page_insert \
         BEFORE INSERT ON crawler_review_pages FOR EACH ROW \
         WHEN (NEW.url = 'https://rollback-review.example/fail') \
         EXECUTE FUNCTION fail_crawler_review_page_insert()",
    )
    .execute(&pool)
    .await
    .unwrap();

    let result = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            vec![SchemaReviewPageInput {
                url: "https://rollback-review.example/fail".to_owned(),
                role: PAGE_ROLE_PRIMARY.to_string(),
                raw_html: "<html></html>".to_owned(),
            }],
            json!({}),
        )
        .await;

    assert!(result.is_err());
    assert_eq!(review_count(&pool, listing_source_id).await, 0);
    sqlx::query("DROP TRIGGER fail_crawler_review_page_insert ON crawler_review_pages")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION fail_crawler_review_page_insert()")
        .execute(&pool)
        .await
        .unwrap();
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn approved_schema_candidate_edit_updates_live_schema_and_audit_payload() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let schema_repository = ListingSourceProductSchemaRepositoryImpl::new(&pool);
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;

    let initial_schema = schema("h1.old");
    let now = OffsetDateTime::now_utc();
    schema_repository
        .insert_product_schema(
            &listing_source_id,
            &ListingSourceProductSchema {
                listing_source_id,
                product_schemas: vec![initial_schema.clone()],
                created: now,
                updated: now,
            },
        )
        .await
        .unwrap();

    let review_id = review_repository
        .create_schema_review_with_status(SchemaReviewWithStatusInput {
            listing_source_id: &listing_source_id,
            reason: "initial_schema_generation",
            schemas: &[initial_schema],
            pages: vec![SchemaReviewPageInput {
                url: "https://example.com/products/1".to_string(),
                role: PAGE_ROLE_PRIMARY.to_string(),
                raw_html: "<html><body><span class=\"id\">SKU</span><h1 class=\"new\">Title</h1><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"></body></html>".to_string(),
            }],
            validation_summary: json!({
                "auto_schema_evaluation": {
                    "decision": "APPROVE",
                    "confidence": "HIGH",
                    "approved_by_llm": true,
                    "summary": "ok"
                }
            }),
            status: STATUS_APPROVED,
            notes: Some("Auto-approved by LLM schema evaluator"),
        })
        .await
        .unwrap();

    let updated_schema = schema("h1.new");
    review_repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, review_id).await,
            json!({ "schemas": [updated_schema.clone()] }),
        )
        .await
        .unwrap();

    let live = schema_repository
        .find_product_schema(&listing_source_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.product_schemas, vec![updated_schema.clone()]);

    let detail = review_repository.get_review(review_id).await.unwrap();
    assert_eq!(
        detail.review.candidate_payload,
        json!({ "schemas": [updated_schema] })
    );
    let edits = detail.review.validation_summary["manual_schema_edits"]
        .as_array()
        .expect("manual edits should be recorded");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["source"], "review_console");
    assert_eq!(edits[0]["operation"], "approved_schema_live_update");
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_edit_of_approved_review_when_its_candidate_is_no_longer_live() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let schema_repository = ListingSourceProductSchemaRepositoryImpl::new(&pool);
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let older_review_id = review_repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1.first")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&review_repository, older_review_id)
        .await
        .unwrap();
    let newer_review_id = review_repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1.second")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&review_repository, newer_review_id)
        .await
        .unwrap();

    let candidate_edit = review_repository
        .update_candidate_payload(
            older_review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, older_review_id).await,
            json!({ "schemas": [schema("h1.stale-edit")] }),
        )
        .await;
    let field_edit = review_repository
        .update_schema_field(
            older_review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, older_review_id).await,
            0,
            "title",
            Some(rule("h1.stale-field")),
        )
        .await;

    assert!(matches!(
        candidate_edit,
        Err(ReviewRepositoryError::StaleApprovedReview(id)) if id == older_review_id
    ));
    assert!(matches!(
        field_edit,
        Err(ReviewRepositoryError::StaleApprovedReview(id)) if id == older_review_id
    ));
    let candidate_is_live = |review_id| {
        let review_repository = review_repository.clone();
        async move {
            review_repository
                .get_review(review_id)
                .await
                .unwrap()
                .candidate_is_live
        }
    };
    assert!(!candidate_is_live(older_review_id).await);
    assert!(candidate_is_live(newer_review_id).await);
    let live = || async {
        schema_repository
            .find_product_schema(&listing_source_id)
            .await
            .unwrap()
            .unwrap()
            .product_schemas
    };
    assert_eq!(live().await, vec![schema("h1.second")]);
    let older = review_repository.get_review(older_review_id).await.unwrap();
    assert_eq!(
        older.review.candidate_payload,
        json!({ "schemas": [schema("h1.first")] })
    );

    review_repository
        .update_schema_field(
            newer_review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, newer_review_id).await,
            0,
            "title",
            Some(rule("h1.current")),
        )
        .await
        .unwrap();
    assert_eq!(live().await, vec![schema("h1.current")]);
}

/// A pending review whose persisted candidate fails today's validation still reads, with the
/// reason as `candidate_error`, and approval keeps refusing it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_read_a_pending_review_whose_persisted_candidate_fails_validation_and_refuse_its_approval()
 {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    let mut invalid = schema("h1");
    invalid.title = Some(rule("["));
    sqlx::query("UPDATE crawler_reviews SET candidate_payload = $2 WHERE review_id = $1")
        .bind(review_id.as_uuid())
        .bind(json!({ "schemas": [invalid] }))
        .execute(&pool)
        .await
        .unwrap();

    let detail = repository.get_review(review_id).await.unwrap();
    let refused = approve_acknowledging_coverage(&repository, review_id).await;

    assert!(
        detail.candidate_error.as_deref().is_some_and(
            |error| error.starts_with("schema 0, field `title`: invalid CSS selector `[`:")
        ),
        "{:?}",
        detail.candidate_error
    );
    assert!(matches!(
        refused,
        Err(ReviewRepositoryError::RefusedProductSchemaCandidate(_))
    ));
    assert_eq!(
        review_status(&repository, review_id).await,
        STATUS_PENDING_REVIEW
    );
}

/// A ListingSource whose live schema fails a product page, with a pending manual review the
/// page waits on.
struct WaitingPageFixture {
    review_repository: CrawlerReviewRepository,
    candidates: ScraperCandidateServiceImpl,
    listing_source_id: ListingSourceId,
    review_id: CrawlerReviewId,
    url: url::Url,
}

impl WaitingPageFixture {
    async fn new(pool: &PgPool) -> Self {
        Self::on_host(pool, "example.com").await
    }

    /// The fixture for a ListingSource of its own whose shop is at `host`.
    async fn on_host(pool: &PgPool, host: &str) -> Self {
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let listing_source_id = ListingSourceId::new();
        insert_listing_source(pool, listing_source_id).await;
        set_crawl_root(pool, listing_source_id, host).await;
        let url = url::Url::parse(&format!("https://{host}/products/waiting")).unwrap();
        UrlMetadataRepositoryImpl::new(pool.clone())
            .upsert_link(&listing_source_id, &url, &UrlClass::ProductListing)
            .await
            .unwrap();
        let initial_review_id = review_repository
            .create_schema_review(
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1.first")],
                review_pages(),
                json!({}),
            )
            .await
            .unwrap();
        approve_acknowledging_coverage(&review_repository, initial_review_id)
            .await
            .unwrap();
        let review_id = review_repository
            .create_schema_review(
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1.first"), schema("h1.second")],
                review_pages(),
                json!({}),
            )
            .await
            .unwrap();
        Self {
            review_repository,
            candidates: ScraperCandidateServiceImpl::new(pool.clone()),
            listing_source_id,
            review_id,
            url,
        }
    }

    /// Adds another product URL of the ListingSource.
    async fn add_product_url(&self, pool: &PgPool, url: &str) -> url::Url {
        let url = url::Url::parse(url).unwrap();
        UrlMetadataRepositoryImpl::new(pool.clone())
            .upsert_link(&self.listing_source_id, &url, &UrlClass::ProductListing)
            .await
            .unwrap();
        url
    }

    /// Records that the page waits on the review for the `streak`-th time and retries after
    /// `delay`.
    async fn wait(&self, streak: u32, delay: time::Duration) -> CrawlerUrlWriteOutcome {
        self.wait_on(&self.url, streak, delay).await
    }

    /// Records that the page at `url` waits on the review for the `streak`-th time and retries
    /// after `delay`.
    async fn wait_on(
        &self,
        url: &url::Url,
        streak: u32,
        delay: time::Duration,
    ) -> CrawlerUrlWriteOutcome {
        self.candidates
            .mark_waiting_on_schema_review(SchemaReviewWaitRequest {
                url_failure: FetchFailureRequest {
                    listing_source_id: self.listing_source_id,
                    url: url.clone(),
                    error_kind: "PendingSchemaReview".to_owned(),
                    error_message: "blocked pending product schema review".to_owned(),
                    status_code: None,
                    next_retry_at: OffsetDateTime::now_utc() + delay,
                    expected_last_captured_raw_input_sha256: None,
                },
                wait: SchemaReviewWait {
                    review_id: self.review_id,
                    streak,
                },
            })
            .await
            .unwrap()
    }

    async fn candidate_urls(&self) -> Vec<url::Url> {
        self.candidates
            .get_candidates(10, 10, &[])
            .await
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.url)
            .collect()
    }

    async fn persisted_wait(&self, pool: &PgPool) -> (Option<Uuid>, i32, Option<OffsetDateTime>) {
        let (_, waited_on, streak, next_retry_at) = persisted_url_wait(pool, &self.url).await;
        (waited_on, streak, next_retry_at)
    }
}

/// The error kind, review wait and retry time persisted for the crawler URL `url`.
async fn persisted_url_wait(
    pool: &PgPool,
    url: &url::Url,
) -> (Option<String>, Option<Uuid>, i32, Option<OffsetDateTime>) {
    sqlx::query_as(
        "SELECT last_error_kind, schema_review_waited_on, schema_review_wait_streak, next_retry_at \
         FROM listing_source_urls WHERE url = $1",
    )
    .bind(url.as_str())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A verdict that closes the review a page waits on.
#[derive(Clone, Copy, Debug)]
enum ClosingVerdict {
    Approve,
    Reject,
}

impl ClosingVerdict {
    async fn close(self, fixture: &WaitingPageFixture) -> Result<(), ReviewRepositoryError> {
        let repository = &fixture.review_repository;
        match self {
            Self::Approve => approve_acknowledging_coverage(repository, fixture.review_id).await,
            Self::Reject => {
                repository
                    .reject_review(fixture.review_id, ReviewActor::Human, None, None)
                    .await
            }
        }
    }
}

/// Closing the review a page backed off on releases the page for an immediate retry and clears
/// its wait. A page of another ListingSource keeps waiting on that source's own review.
async fn assert_closing_the_review_releases_its_backed_off_page(verdict: ClosingVerdict) {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    let other_source = WaitingPageFixture::on_host(&pool, "other-source.example").await;
    assert_eq!(
        fixture.wait(4, time::Duration::hours(4)).await,
        CrawlerUrlWriteOutcome::Applied
    );
    assert_eq!(
        other_source.wait(4, time::Duration::hours(4)).await,
        CrawlerUrlWriteOutcome::Applied
    );
    let other_source_wait = persisted_url_wait(&pool, &other_source.url).await;
    assert!(
        fixture.candidate_urls().await.is_empty(),
        "the backed-off page must wait although cached schemas keep its source eligible"
    );

    verdict.close(&fixture).await.unwrap();

    assert_eq!(
        fixture.candidate_urls().await,
        vec![fixture.url.clone()],
        "{verdict:?} must release the backed-off page for an immediate retry"
    );
    assert_eq!(
        persisted_url_wait(&pool, &fixture.url).await,
        (None, None, 0, None)
    );
    assert_eq!(
        persisted_url_wait(&pool, &other_source.url).await,
        other_source_wait,
        "{verdict:?} must not release a page that waits on another ListingSource's review"
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_release_pages_backed_off_on_a_schema_review_for_immediate_retry_when_approved() {
    assert_closing_the_review_releases_its_backed_off_page(ClosingVerdict::Approve).await;
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_release_pages_backed_off_on_a_schema_review_for_immediate_retry_when_rejected() {
    assert_closing_the_review_releases_its_backed_off_page(ClosingVerdict::Reject).await;
}

/// Approving a product-schema review re-arms, for an immediate scrape, the ListingSource's pages
/// a removed-page template the approval retires or narrows captured as removed. A rejection
/// changes no configuration and re-arms nothing; a removal the shop's response showed, one by a
/// kept template and a page scraped without a capture stay as they are.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_rearm_pages_of_retired_templates_when_approved() {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    fixture
        .review_repository
        .reject_review(
            fixture.review_id,
            ReviewActor::Human,
            Some("superseded"),
            None,
        )
        .await
        .unwrap();
    let narrowed = notice_schema("no longer available");
    let kept = notice_schema("sold out");
    store_removed_page_templates(
        &pool,
        fixture.listing_source_id,
        vec![narrowed.clone(), kept.clone()],
    )
    .await;
    let removed_by_narrowed = fixture.url.clone();
    let removed_by_kept = fixture
        .add_product_url(&pool, "https://example.com/products/kept-removal")
        .await;
    let removed_by_response = fixture
        .add_product_url(&pool, "https://example.com/products/gone")
        .await;
    let scraped_without_capture = fixture
        .add_product_url(&pool, "https://example.com/products/held")
        .await;
    let retired_duplicate = fixture
        .add_product_url(&pool, "https://example.com/products/removed-copy")
        .await;
    let cooling_down = fixture
        .add_product_url(&pool, "https://example.com/products/challenged")
        .await;
    let candidates = &fixture.candidates;
    for (url, templates, hash) in [
        (&removed_by_narrowed, vec![narrowed.clone()], [1; 32]),
        (&removed_by_kept, vec![kept], [2; 32]),
        (&removed_by_response, vec![], [3; 32]),
        (&retired_duplicate, vec![narrowed], [5; 32]),
    ] {
        candidates
            .mark_removed(&RemovalCompletion {
                listing_source_id: fixture.listing_source_id,
                url: url.clone(),
                raw_input_sha256: hash.to_vec(),
                expected_last_captured_raw_input_sha256: None,
                removed_by_templates: templates.to_vec(),
                removed_by_redirect_target: None,
                retired_as_duplicate: None,
            })
            .await
            .unwrap();
    }
    candidates
        .mark_scraped_without_capture(
            &fixture.listing_source_id,
            &scraped_without_capture,
            "MassRemovalHeld",
            "the mass-removal guard holds the removal",
            None,
        )
        .await
        .unwrap();
    candidates
        .mark_removed(&RemovalCompletion {
            listing_source_id: fixture.listing_source_id,
            url: cooling_down.clone(),
            raw_input_sha256: vec![4; 32],
            expected_last_captured_raw_input_sha256: None,
            removed_by_templates: vec![notice_schema("no longer available")],
            removed_by_redirect_target: None,
            retired_as_duplicate: None,
        })
        .await
        .unwrap();
    // A later fetch of the removed page met a bot challenge, whose cooldown still holds, and a
    // duplicate of a removed page was retired: re-arming honours the one and never resurrects
    // the other.
    sqlx::query(
        "UPDATE listing_source_urls SET next_retry_at = NOW() + INTERVAL '5 minutes', \
         last_error_kind = 'BotChallenge' WHERE url = $1",
    )
    .bind(cooling_down.as_str())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE listing_source_urls SET crawler_disposition = 'DUPLICATE' WHERE url = $1")
        .bind(retired_duplicate.as_str())
        .execute(&pool)
        .await
        .unwrap();
    assert!(fixture.candidate_urls().await.is_empty());

    let rejected = open_schema_review(&fixture).await;
    fixture
        .review_repository
        .reject_review(rejected, ReviewActor::Human, Some("not now"), None)
        .await
        .unwrap();
    assert!(
        fixture.candidate_urls().await.is_empty(),
        "a rejection changes no configuration and re-arms nothing"
    );

    let approved = open_schema_review(&fixture).await;
    fixture
        .review_repository
        .update_candidate_payload(
            approved,
            ReviewActor::Human,
            candidate_version(&fixture.review_repository, approved).await,
            json!({
                "schemas": [schema("h1.first")],
                "removed_page_schemas": [
                    notice_template("this item is no longer available"),
                    notice_template("sold out"),
                ],
            }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&fixture.review_repository, approved)
        .await
        .unwrap();

    let mut rearmed = fixture.candidate_urls().await;
    rearmed.sort();
    assert_eq!(rearmed, vec![removed_by_narrowed]);
    let held: (Option<OffsetDateTime>, Option<OffsetDateTime>) = sqlx::query_as(
        "SELECT last_scraped, next_retry_at FROM listing_source_urls WHERE url = $1",
    )
    .bind(cooling_down.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        held.0.is_none() && held.1.is_some(),
        "the challenged page is re-armed behind its cooldown: {held:?}"
    );
    let duplicate_scraped: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT last_scraped FROM listing_source_urls WHERE url = $1")
            .bind(retired_duplicate.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        duplicate_scraped.is_some(),
        "a DUPLICATE URL is never re-armed"
    );
}

/// A scrape that matched a template before a change of the stored templates committed records
/// its removal after the change's re-arm ran. The write waits for the change and then reads the
/// new list: a removal by a template the change narrowed is left due at once, as the re-arm
/// would have left it, while one by a template the list still holds waits for the next scrape.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_leave_a_removal_by_a_template_narrowed_meanwhile_due_at_once() {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    let narrowed = notice_schema("no longer available");
    let kept = notice_schema("sold out");
    store_removed_page_templates(
        &pool,
        fixture.listing_source_id,
        vec![narrowed.clone(), kept.clone()],
    )
    .await;
    let removed_by_kept = fixture
        .add_product_url(&pool, "https://example.com/products/kept-removal")
        .await;

    // The change holds the stored templates' lock, as an approval does until it commits.
    let mut change = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM listing_source_removed_page_schemas WHERE listing_source_id = $1 FOR UPDATE",
    )
    .bind(fixture.listing_source_id.as_uuid())
    .execute(&mut *change)
    .await
    .unwrap();
    let removal = tokio::spawn({
        let pool = pool.clone();
        let listing_source_id = fixture.listing_source_id;
        let url = fixture.url.clone();
        let narrowed = narrowed.clone();
        async move {
            ScraperCandidateServiceImpl::new(pool)
                .mark_removed(&RemovalCompletion {
                    listing_source_id,
                    url: url.clone(),
                    raw_input_sha256: vec![1; 32],
                    expected_last_captured_raw_input_sha256: None,
                    removed_by_templates: vec![narrowed.clone()],
                    removed_by_redirect_target: None,
                    retired_as_duplicate: None,
                })
                .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !removal.is_finished(),
        "the removal must wait for the change of the templates it was matched by"
    );
    sqlx::query(
        "UPDATE listing_source_removed_page_schemas SET removed_page_schema = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(fixture.listing_source_id.as_uuid())
    .bind(json!([
        notice_template("this item is no longer available"),
        notice_template("sold out"),
    ]))
    .execute(&mut *change)
    .await
    .unwrap();
    change.commit().await.unwrap();
    assert_eq!(
        removal.await.unwrap().unwrap(),
        CrawlerUrlWriteOutcome::Applied
    );
    assert_eq!(
        fixture
            .candidates
            .mark_removed(&RemovalCompletion {
                listing_source_id: fixture.listing_source_id,
                url: removed_by_kept.clone(),
                raw_input_sha256: vec![2; 32],
                expected_last_captured_raw_input_sha256: None,
                removed_by_templates: vec![kept.clone()],
                removed_by_redirect_target: None,
                retired_as_duplicate: None,
            })
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::Applied
    );

    assert_eq!(fixture.candidate_urls().await, vec![fixture.url.clone()]);
}

/// Restoring what an approval replaced re-arms as the approval did: a page a template the
/// approval added captured as removed is due at once once the restore retires the template, and a
/// page scraped without a capture waits for its next scrape.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_rearm_pages_of_the_templates_a_restore_retires() {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    let added = notice_schema("no longer available");
    fixture
        .review_repository
        .update_candidate_payload(
            fixture.review_id,
            ReviewActor::Human,
            candidate_version(&fixture.review_repository, fixture.review_id).await,
            json!({
                "schemas": [schema("h1.first")],
                "removed_page_schemas": [notice_template("no longer available")],
            }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&fixture.review_repository, fixture.review_id)
        .await
        .unwrap();
    let scraped_without_capture = fixture
        .add_product_url(&pool, "https://example.com/products/held")
        .await;
    let candidates = &fixture.candidates;
    candidates
        .mark_removed(&RemovalCompletion {
            listing_source_id: fixture.listing_source_id,
            url: fixture.url.clone(),
            raw_input_sha256: vec![1; 32],
            expected_last_captured_raw_input_sha256: None,
            removed_by_templates: vec![added.clone()],
            removed_by_redirect_target: None,
            retired_as_duplicate: None,
        })
        .await
        .unwrap();
    candidates
        .mark_scraped_without_capture(
            &fixture.listing_source_id,
            &scraped_without_capture,
            "MassRemovalHeld",
            "the mass-removal guard holds the removal",
            None,
        )
        .await
        .unwrap();
    assert!(
        fixture.candidate_urls().await.is_empty(),
        "a removal by a stored template waits for its next scrape"
    );

    fixture
        .review_repository
        .restore_approval(fixture.review_id, ReviewActor::Human, None)
        .await
        .unwrap();

    assert_eq!(fixture.candidate_urls().await, vec![fixture.url.clone()]);
}

/// Opens a product-schema review of the fixture's ListingSource with its live schema.
async fn open_schema_review(fixture: &WaitingPageFixture) -> CrawlerReviewId {
    fixture
        .review_repository
        .create_schema_review(
            &fixture.listing_source_id,
            "manual_schema_required",
            &[schema("h1.first")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_hold_back_a_released_page_when_a_scrape_that_overlapped_approval_waits() {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    assert_eq!(
        fixture.wait(3, -time::Duration::minutes(1)).await,
        CrawlerUrlWriteOutcome::Applied
    );

    // The page's retry found the review pending; the reviewer approves it before the scrape
    // records the next, longer wait.
    approve_acknowledging_coverage(&fixture.review_repository, fixture.review_id)
        .await
        .unwrap();
    assert_eq!(
        fixture.wait(4, time::Duration::hours(4)).await,
        CrawlerUrlWriteOutcome::NoopStale
    );

    assert_eq!(fixture.candidate_urls().await, vec![fixture.url.clone()]);
    assert_eq!(fixture.persisted_wait(&pool).await, (None, 0, None));
}

/// A scrape that records its wait while the verdict commits must not hold back the page the
/// verdict releases: the verdict releases the page in the transaction that closes the review, so
/// the wait write waits for it and then finds the review closed.
async fn assert_wait_written_while_the_verdict_commits_leaves_the_page_released(
    verdict: ClosingVerdict,
) {
    let pool = get_postgres_client().await;
    let fixture = std::sync::Arc::new(WaitingPageFixture::new(&pool).await);
    assert_eq!(
        fixture.wait(3, -time::Duration::minutes(1)).await,
        CrawlerUrlWriteOutcome::Applied
    );
    // Holding the page's row stops the verdict at releasing the page, after it has closed the
    // review but before it commits.
    let mut page_lock = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM listing_source_urls WHERE url = $1 FOR UPDATE")
        .bind(fixture.url.as_str())
        .execute(&mut *page_lock)
        .await
        .unwrap();
    let closing = tokio::spawn({
        let fixture = fixture.clone();
        async move { verdict.close(&fixture).await }
    });
    wait_for_review_wait_lock_waiters(&pool, 1).await;
    assert_eq!(
        fixture
            .review_repository
            .get_review(fixture.review_id)
            .await
            .unwrap()
            .review
            .status,
        STATUS_PENDING_REVIEW,
        "{verdict:?} must release the page before it commits the closed review"
    );
    // The page's retry found the review pending and records its next, longer wait now.
    let wait = tokio::spawn({
        let fixture = fixture.clone();
        async move { fixture.wait(4, time::Duration::hours(4)).await }
    });
    wait_for_review_wait_lock_waiters(&pool, 2).await;

    page_lock.commit().await.unwrap();

    closing.await.unwrap().unwrap();
    assert_eq!(wait.await.unwrap(), CrawlerUrlWriteOutcome::NoopStale);
    assert_eq!(fixture.persisted_wait(&pool).await, (None, 0, None));
    assert_eq!(fixture.candidate_urls().await, vec![fixture.url.clone()]);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_hold_back_a_released_page_when_its_wait_is_written_while_the_approval_commits()
{
    assert_wait_written_while_the_verdict_commits_leaves_the_page_released(ClosingVerdict::Approve)
        .await;
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_hold_back_a_released_page_when_its_wait_is_written_while_the_rejection_commits()
{
    assert_wait_written_while_the_verdict_commits_leaves_the_page_released(ClosingVerdict::Reject)
        .await;
}

/// Waits until `count` statements that write a page's review wait or release it are blocked
/// on a lock. `pg_stat_activity` shows only the first kilobyte of a statement, so the URL
/// failure write that records a wait is found by the tag it starts with.
async fn wait_for_review_wait_lock_waiters(pool: &PgPool, count: i64) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() \
               AND wait_event_type = 'Lock' \
               AND (query LIKE '/* crawler_url_failure_write */%' \
                    OR query LIKE '%schema_review_wait_streak%')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{count} review wait statements never waited on a lock");
}

/// Approving a manual review whose candidate declares removed-page templates stores the
/// templates and releases the pages backed off on the review in one transaction. While the
/// stored templates do not decode, the replacement fails and the approval changes nothing: the
/// review stays pending and its pages keep their wait. Once the stored row decodes, the same
/// approval does both, keeping the template stored after the review opened.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_removed_page_templates_and_release_backed_off_pages_in_one_approval() {
    let pool = get_postgres_client().await;
    let fixture = WaitingPageFixture::new(&pool).await;
    let notice_page = fixture
        .add_product_url(&pool, "https://example.com/products/sold-chair")
        .await;
    assert_eq!(
        fixture.wait(3, time::Duration::hours(2)).await,
        CrawlerUrlWriteOutcome::Applied
    );
    assert_eq!(
        fixture
            .wait_on(&notice_page, 1, time::Duration::minutes(30))
            .await,
        CrawlerUrlWriteOutcome::Applied
    );
    let waiting_pages = [fixture.url.clone(), notice_page];
    let mut waits = Vec::new();
    for url in &waiting_pages {
        waits.push(persisted_url_wait(&pool, url).await);
    }
    let generated = RemovedPageSchema {
        selector: "#main h1".into(),
        text: Some("Page not found".to_owned()),
        regex: None,
    };
    // The stored templates are an object where the list of templates belongs.
    let undecodable = json!(generated);
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas \
         (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(fixture.listing_source_id.as_uuid())
    .bind(&undecodable)
    .execute(&pool)
    .await
    .unwrap();
    // The reviewer keeps the live schema, drops the starter schema and declares the notice
    // page removed.
    fixture
        .review_repository
        .update_candidate_payload(
            fixture.review_id,
            ReviewActor::Human,
            candidate_version(&fixture.review_repository, fixture.review_id).await,
            json!({
                "schemas": [schema("h1.first")],
                "removed_page_schemas": [notice_template("no longer available")],
            }),
        )
        .await
        .unwrap();

    let refused = approve_acknowledging_coverage(&fixture.review_repository, fixture.review_id)
        .await
        .unwrap_err();

    assert!(
        matches!(
            refused,
            ReviewRepositoryError::Database(sqlx::Error::Decode(_))
        ),
        "{refused:?}"
    );
    let review = fixture
        .review_repository
        .get_review(fixture.review_id)
        .await
        .unwrap()
        .review;
    assert_eq!(review.status, STATUS_PENDING_REVIEW);
    assert_eq!(
        stored_removed_page_templates(&pool, fixture.listing_source_id).await,
        undecodable
    );
    for (url, wait) in waiting_pages.iter().zip(&waits) {
        let kept = persisted_url_wait(&pool, url).await;
        assert_eq!(&kept, wait, "{url} must keep its wait");
        assert_eq!(kept.0.as_deref(), Some("PendingSchemaReview"));
        assert_eq!(kept.1, Some(*fixture.review_id.as_uuid()));
    }
    assert!(
        fixture.candidate_urls().await.is_empty(),
        "a failed approval must not release the backed-off pages"
    );

    sqlx::query(
        "UPDATE listing_source_removed_page_schemas SET removed_page_schema = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(fixture.listing_source_id.as_uuid())
    .bind(json!([generated]))
    .execute(&pool)
    .await
    .unwrap();
    approve_acknowledging_coverage(&fixture.review_repository, fixture.review_id)
        .await
        .unwrap();

    let review = fixture
        .review_repository
        .get_review(fixture.review_id)
        .await
        .unwrap()
        .review;
    assert_eq!(review.status, STATUS_APPROVED);
    assert_eq!(
        stored_removed_page_templates(&pool, fixture.listing_source_id).await,
        json!([notice_template("no longer available"), generated])
    );
    for url in &waiting_pages {
        assert_eq!(
            persisted_url_wait(&pool, url).await,
            (None, None, 0, None),
            "approval must release {url} and clear its wait"
        );
    }
    let mut released = fixture.candidate_urls().await;
    released.sort();
    let mut expected = waiting_pages.to_vec();
    expected.sort();
    assert_eq!(released, expected);
    let live = ListingSourceProductSchemaRepositoryImpl::new(&pool)
        .find_product_schema(&fixture.listing_source_id)
        .await
        .unwrap()
        .map(|live| live.product_schemas);
    assert_eq!(live, Some(vec![schema("h1.first")]));
}

async fn stored_removed_page_templates(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT removed_page_schema FROM listing_source_removed_page_schemas \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_report_approved_review_as_stale_when_its_stored_candidate_no_longer_decodes() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = review_repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1.first")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&review_repository, review_id)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE crawler_reviews SET candidate_payload = '{\"legacy_schema\": {}}' \
         WHERE review_id = $1",
    )
    .bind(review_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let replaced = review_repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, review_id).await,
            json!({ "schemas": [schema("h1.fixed")] }),
        )
        .await;

    assert!(matches!(
        replaced,
        Err(ReviewRepositoryError::StaleApprovedReview(id)) if id == review_id
    ));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn schema_review_creation_rejects_invalid_typed_schema() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;

    let result = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("[")],
            review_pages(),
            json!({}),
        )
        .await;

    assert!(matches!(
        result,
        Err(ReviewRepositoryError::InvalidProductSchemaCandidate)
    ));
    assert_eq!(review_count(&pool, listing_source_id).await, 0);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn approved_schema_field_edit_rejects_invalid_rule_without_mutating_live_or_audit_state() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let schema_repository = ListingSourceProductSchemaRepositoryImpl::new(&pool);
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let original_schema = schema("h1.original");
    let now = OffsetDateTime::now_utc();
    schema_repository
        .insert_product_schema(
            &listing_source_id,
            &ListingSourceProductSchema {
                listing_source_id,
                product_schemas: vec![original_schema.clone()],
                created: now,
                updated: now,
            },
        )
        .await
        .unwrap();
    let review_id = review_repository
        .create_schema_review_with_status(SchemaReviewWithStatusInput {
            listing_source_id: &listing_source_id,
            reason: "initial_schema_generation",
            schemas: std::slice::from_ref(&original_schema),
            pages: review_pages(),
            validation_summary: json!({ "auto_schema_evaluation": { "decision": "APPROVE" } }),
            status: STATUS_APPROVED,
            notes: None,
        })
        .await
        .unwrap();
    let before = review_repository.get_review(review_id).await.unwrap();

    let result = review_repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            candidate_version(&review_repository, review_id).await,
            0,
            "title",
            Some(rule("[")),
        )
        .await;

    assert!(matches!(
        result,
        Err(ReviewRepositoryError::RefusedProductSchemaCandidate(_))
    ));
    assert_eq!(
        schema_repository
            .find_product_schema(&listing_source_id)
            .await
            .unwrap()
            .unwrap()
            .product_schemas,
        vec![original_schema]
    );
    let after = review_repository.get_review(review_id).await.unwrap();
    assert_eq!(
        after.review.candidate_payload,
        before.review.candidate_payload
    );
    assert_eq!(
        after.review.validation_summary,
        before.review.validation_summary
    );
}

/// A listing page of rows keyed by `data-id`, each `(key, identity, title)`.
fn listing_page(path: &str, rows: &[(&str, &str, &str)]) -> SweptListingPage {
    let rows: String = rows
        .iter()
        .map(|(key, identity, title)| {
            format!(
                "<div class=\"row\" data-id=\"{key}\"><span class=\"id\">{identity}</span><h1>{title}</h1><span class=\"state\">In stock</span></div>"
            )
        })
        .collect();
    SweptListingPage {
        url: url::Url::parse(&format!("https://example.com{path}")).unwrap(),
        html: format!("<html><body>{rows}</body></html>"),
    }
}

/// The live matrix applies the candidate's identity rule to every row of the swept listing pages
/// under the ListingSource's stored listing-row rule, and records an identity rows of different
/// items share, which the approval guard refuses.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_record_an_identity_the_rows_of_different_items_share() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_state = 'MATCHED', url_pattern = '^/[a-z]+/$', \
         url_pattern_matching = 'PATH_AND_QUERY_FULL_MATCH', url_pattern_listing_rows = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!({ "row": "div.row", "key": { "type": "ATTRIBUTE", "name": "data-id" } }))
    .execute(&pool)
    .await
    .unwrap();
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({ "manual_schema_edits": [] }),
        )
        .await
        .unwrap();
    let pages = repository.get_review_pages(review_id).await.unwrap();
    let swept = vec![
        listing_page(
            "/silber/",
            &[("99b73cf", "TPL", "Teedose"), ("04a1e9f", "S-1", "Schale")],
        ),
        listing_page(
            "/uhren/",
            &[
                ("99b73cf", "TPL", "Stockuhr"),
                ("0736902", "U-1", "Taschenuhr"),
            ],
        ),
    ];

    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| (page, review_pages()[0].raw_html.clone()))
                .collect(),
            Vec::new(),
            swept,
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    let shared = &evaluated
        .matrix
        .live_evaluation
        .expect("live evaluation")
        .shared_row_identities;
    assert_eq!(
        shared
            .iter()
            .map(|shared| (
                shared.identity.as_str(),
                shared
                    .rows
                    .iter()
                    .map(|row| row.url.as_str())
                    .collect::<Vec<_>>()
            ))
            .collect::<Vec<_>>(),
        vec![(
            "TPL",
            vec![
                "https://example.com/silber/?aura-row=99b73cf",
                "https://example.com/uhren/?aura-row=99b73cf"
            ]
        )]
    );
}

/// The row-identity sweep finds further listing pages through one of the ListingSource's own row
/// items per page still listed whose last scrape did not fail, never another source's or a URL
/// the spider classified as something else.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_read_only_the_listing_row_item_urls_of_the_reviews_listing_source() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    let other_listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, created, updated) \
         VALUES ($1, 'Other source', 'other-source', TRUE, NOW(), NOW())",
    )
    .bind(other_listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (source, url, url_class) in [
        (
            listing_source_id,
            "https://example.com/silber/?aura-row=a1",
            "product",
        ),
        (
            listing_source_id,
            "https://example.com/products/1",
            "product",
        ),
        (
            listing_source_id,
            "https://example.com/silber/?aura-row=a2",
            "product",
        ),
        (
            listing_source_id,
            "https://example.com/alt/?aura-row=d4",
            "product",
        ),
        (
            listing_source_id,
            "https://example.com/kaputt/?aura-row=e5",
            "product",
        ),
        (
            listing_source_id,
            "https://example.com/uhren/?aura-row=b2",
            "category",
        ),
        (
            other_listing_source_id,
            "https://other.example/silber/?aura-row=c3",
            "product",
        ),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls (listing_source_id, url, url_class, raw_source_record_key) \
             VALUES ($1, $2, $3, $2)",
        )
        .bind(source.as_uuid())
        .bind(url)
        .bind(url_class)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE listing_source_urls SET crawler_disposition = 'DUPLICATE' WHERE url = $1")
        .bind("https://example.com/alt/?aura-row=d4")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE listing_source_urls SET last_error_kind = 'NOT_FOUND' WHERE url = $1")
        .bind("https://example.com/kaputt/?aura-row=e5")
        .execute(&pool)
        .await
        .unwrap();
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({ "manual_schema_edits": [] }),
        )
        .await
        .unwrap();

    let urls = repository.listing_row_item_urls(review_id).await.unwrap();

    assert_eq!(
        urls.iter().map(url::Url::as_str).collect::<Vec<_>>(),
        vec!["https://example.com/silber/?aura-row=a1"]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn schema_matrix_write_skips_stale_candidate_snapshot() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({
                "auto_schema_evaluation": { "decision": "APPROVE" },
                "manual_schema_edits": []
            }),
        )
        .await
        .unwrap();

    let pages = repository.get_review_pages(review_id).await.unwrap();
    let review_page_id = pages[0].review_page_id;
    let matrix = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| {
                    (
                        page,
                        "<html><body><span class=\"id\">SKU</span><h1>Title</h1><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"></body></html>".to_owned(),
                    )
                })
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    assert_eq!(matrix.matrix.review_id, Some(review_id));
    assert_eq!(
        matrix.matrix.candidates[0].pages[0].page_reference,
        SchemaPageReference::Persisted { review_page_id }
    );
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h2")] }),
        )
        .await
        .unwrap();
    let candidate_version: i64 =
        sqlx::query_scalar("SELECT candidate_version FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(candidate_version, 2);

    let stale_store = repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, matrix)
        .await;
    assert!(matches!(
        stale_store,
        Err(ReviewRepositoryError::CandidateChangedDuringEvaluation {
            candidate_version: 2
        })
    ));

    let validation_summary: serde_json::Value =
        sqlx::query_scalar("SELECT validation_summary FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        validation_summary,
        json!({
            "auto_schema_evaluation": { "decision": "APPROVE" },
            "manual_schema_edits": []
        })
    );

    let pages = repository.get_review_pages(review_id).await.unwrap();
    let fresh_matrix = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| {
                    (
                        page,
                        "<html><body><span class=\"id\">SKU</span><h2>Title</h2><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"></body></html>".to_owned(),
                    )
                })
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, fresh_matrix)
        .await
        .unwrap();

    let validation_summary: serde_json::Value =
        sqlx::query_scalar("SELECT validation_summary FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        validation_summary["schema_matrix"]["review_id"],
        json!(review_id)
    );
    assert_eq!(
        validation_summary["schema_matrix"]["candidates"][0]["pages"][0]["page_reference"]["kind"],
        "persisted"
    );
    assert_eq!(
        validation_summary["schema_matrix"]["candidates"][0]["pages"][0]["page_reference"]["review_page_id"],
        json!(review_page_id)
    );
    assert_eq!(
        validation_summary["auto_schema_evaluation"]["decision"],
        "APPROVE"
    );
    assert_eq!(validation_summary["manual_schema_edits"], json!([]));
}

/// A validation summary as schema generation records it: the generated matrix, the summary
/// that judges it and the LLM evaluation.
fn generated_validation_summary() -> serde_json::Value {
    json!({
        "auto_schema_evaluation": { "decision": "APPROVE" },
        "schema_matrix": { "review_id": null, "candidates": [] },
        "schema_matrix_summary": { "deterministic_approval_ok": false }
    })
}

async fn generated_schema_review(
    pool: &PgPool,
    repository: &CrawlerReviewRepository,
) -> CrawlerReviewId {
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(pool, listing_source_id).await;
    repository
        .create_schema_review(
            &listing_source_id,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            generated_validation_summary(),
        )
        .await
        .unwrap()
}

async fn stored_validation_summary(pool: &PgPool, review_id: CrawlerReviewId) -> serde_json::Value {
    sqlx::query_scalar("SELECT validation_summary FROM crawler_reviews WHERE review_id = $1")
        .bind(review_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn schema_matrix_write_drops_the_generated_matrix_summary() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let review_id = generated_schema_review(&pool, &repository).await;
    let pages = repository.get_review_pages(review_id).await.unwrap();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| {
                    (
                        page,
                        "<html><body><span class=\"id\">SKU</span><h1>Title</h1><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"></body></html>".to_owned(),
                    )
                })
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    let stored = repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, evaluated)
        .await
        .unwrap();

    assert_eq!(
        stored_validation_summary(&pool, review_id).await,
        json!({
            "auto_schema_evaluation": { "decision": "APPROVE" },
            "schema_matrix": stored.matrix,
        })
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn candidate_change_drops_the_generated_matrix_summary_with_the_cached_matrix() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let review_id = generated_schema_review(&pool, &repository).await;

    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h2")] }),
        )
        .await
        .unwrap();

    assert_eq!(
        stored_validation_summary(&pool, review_id).await,
        json!({ "auto_schema_evaluation": { "decision": "APPROVE" } })
    );
}

/// Approves the review's current candidate version as `actor`, as an approver who just read it.
async fn approve(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    notes: Option<&str>,
    incomplete_coverage: IncompleteCoverage,
) -> Result<(), ReviewRepositoryError> {
    let expected_candidate_version = repository.candidate_version(review_id).await?;
    repository
        .approve_review(
            review_id,
            actor,
            Approval {
                expected_candidate_version,
                notes,
                incomplete_coverage,
            },
        )
        .await
}

/// Approves the review the way a reviewer who confirmed its incomplete coverage does: with an
/// acknowledgement of the coverage the refused approval reports.
async fn approve_acknowledging_coverage(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> Result<(), ReviewRepositoryError> {
    match approve(
        repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    {
        Err(ReviewRepositoryError::IncompleteCoverage { coverage, .. }) => {
            approve(
                repository,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Acknowledged(coverage),
            )
            .await
        }
        decided => decided,
    }
}

/// A product page whose title sits in a `title_tag` element.
fn coverage_page(slug: &str, title_tag: &str) -> SchemaReviewPageInput {
    SchemaReviewPageInput {
        url: format!("https://example.com/products/{slug}"),
        role: PAGE_ROLE_PRIMARY.to_string(),
        raw_html: format!(
            "<html><body><span class=\"id\">{slug}</span><{title_tag}>{slug}</{title_tag}><span class=\"state\">In stock</span><img class=\"product\" src=\"{slug}.jpg\"></body></html>"
        ),
    }
}

/// Evaluates the review's candidate on `pages`, the HTML its review pages serve, and stores the
/// matrix as a refresh does.
async fn store_schema_matrix(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    pages: &[SchemaReviewPageInput],
) {
    let live_pages = repository
        .get_review_pages(review_id)
        .await
        .unwrap()
        .into_iter()
        .map(|page| {
            let html = pages
                .iter()
                .find(|input| input.url == page.url)
                .map(|input| input.raw_html.clone())
                .unwrap();
            (page, html)
        })
        .collect();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            live_pages,
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, evaluated)
        .await
        .unwrap();
}

async fn review_status(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) -> String {
    repository
        .get_review(review_id)
        .await
        .unwrap()
        .review
        .status
}

/// Approval reads the stored matrix and the review's pages under its row lock. A candidate that
/// leaves a review page uncovered stays pending and out of the live schemas until the approver
/// acknowledges the review's coverage.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_approve_a_candidate_that_leaves_a_review_page_uncovered_only_when_acknowledged() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let pages = vec![coverage_page("chair", "h1"), coverage_page("table", "h2")];
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            pages.clone(),
            json!({}),
        )
        .await
        .unwrap();
    store_schema_matrix(&repository, review_id, &pages).await;

    let refused = approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await;

    assert!(
        matches!(
            refused,
            Err(ReviewRepositoryError::IncompleteCoverage {
                coverage: ReviewPageCoverage {
                    covered: 1,
                    removed: 0,
                    total: 2,
                    not_evaluated: 0,
                },
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        review_status(&repository, review_id).await,
        STATUS_PENDING_REVIEW
    );
    let live_schemas = ListingSourceProductSchemaRepositoryImpl::new(&pool);
    assert!(
        live_schemas
            .find_product_schema(&listing_source_id)
            .await
            .unwrap()
            .is_none()
    );

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Acknowledged(ReviewPageCoverage {
            covered: 1,
            removed: 0,
            total: 2,
            not_evaluated: 0,
        }),
    )
    .await
    .unwrap();

    assert_eq!(review_status(&repository, review_id).await, STATUS_APPROVED);
    assert!(
        live_schemas
            .find_product_schema(&listing_source_id)
            .await
            .unwrap()
            .is_some()
    );
}

/// Without a stored matrix no review page is evaluated; once a stored matrix covers every page,
/// approval needs no acknowledgement.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_approve_without_acknowledgement_once_the_stored_matrix_covers_every_review_page() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let pages = vec![coverage_page("chair", "h1"), coverage_page("table", "h1")];
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            pages.clone(),
            json!({}),
        )
        .await
        .unwrap();

    let without_matrix = approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await;
    assert!(
        matches!(
            without_matrix,
            Err(ReviewRepositoryError::IncompleteCoverage {
                coverage: ReviewPageCoverage {
                    covered: 0,
                    removed: 0,
                    total: 2,
                    not_evaluated: 2,
                },
                ..
            })
        ),
        "{without_matrix:?}"
    );

    store_schema_matrix(&repository, review_id, &pages).await;
    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    assert_eq!(review_status(&repository, review_id).await, STATUS_APPROVED);
}

/// The live matrix compares each page's extraction with the identity the page's listing
/// was captured under, read from the crawler URL of the review's ListingSource that names
/// the page, however the two URLs spell it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn live_schema_matrix_should_report_an_identity_that_differs_from_the_captured_one() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "example.com").await;
    let captured_url = "https://example.com/products/1";
    let uncaptured_url = "https://example.com/products/2";
    // A reviewer page is stored as fetched: the shop redirects to the trailing slash that a
    // crawler URL stored before the crawler kept the slash lacks.
    let respelled_crawler_url = "https://example.com/products/3";
    let respelled_page_url = "https://example.com/products/3/";
    // A seed page stored without the slash names a crawler URL the spider has since moved to
    // the slashed spelling the shop links.
    let slashed_crawler_url = "https://example.com/products/4/";
    let unslashed_page_url = "https://example.com/products/4";
    for (url, identity) in [
        (captured_url, Some("53036")),
        (uncaptured_url, None),
        (respelled_crawler_url, Some("53037")),
        (slashed_crawler_url, Some("53038")),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, url_class, raw_source_record_key, last_source_listing_id) \
             VALUES ($1, $2, 'product', $2, $3)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(url)
        .bind(identity)
        .execute(&pool)
        .await
        .unwrap();
    }
    let html = "<html><body><span class=\"id\">product-53036</span><h1>Chair</h1><span class=\"state\">Sold</span><img class=\"product\" src=\"a.jpg\"></body></html>";
    let pages = [
        captured_url,
        uncaptured_url,
        respelled_page_url,
        unslashed_page_url,
    ]
    .into_iter()
    .map(|url| SchemaReviewPageInput {
        url: url.to_owned(),
        role: PAGE_ROLE_PRIMARY.to_owned(),
        raw_html: html.to_owned(),
    })
    .collect();
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            pages,
            json!({}),
        )
        .await
        .unwrap();

    let pages = repository.get_review_pages(review_id).await.unwrap();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| (page, html.to_owned()))
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    let findings: Vec<(String, serde_json::Value)> = evaluated.matrix.candidates[0]
        .pages
        .iter()
        .map(|page| {
            (
                page.url.clone(),
                serde_json::to_value(&page.identity_agreement_findings).unwrap(),
            )
        })
        .collect();
    assert!(findings.contains(&(
        captured_url.to_owned(),
        json!([{
            "field": "source_listing_id",
            "check": "DIFFERS_FROM_CAPTURED_IDENTITY",
            "values": ["53036"]
        }])
    )));
    assert!(findings.contains(&(uncaptured_url.to_owned(), json!([]))));
    assert!(findings.contains(&(
        respelled_page_url.to_owned(),
        json!([{
            "field": "source_listing_id",
            "check": "DIFFERS_FROM_CAPTURED_IDENTITY",
            "values": ["53037"]
        }])
    )));
    assert!(findings.contains(&(
        unslashed_page_url.to_owned(),
        json!([{
            "field": "source_listing_id",
            "check": "DIFFERS_FROM_CAPTURED_IDENTITY",
            "values": ["53038"]
        }])
    )));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn concurrent_schema_reviews_return_same_pending_review_without_duplicate_pages() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;

    let schema = schema("h1");
    let first_repo = review_repository.clone();
    let first_schema = schema.clone();
    let second_repo = review_repository.clone();
    let second_schema = schema.clone();

    let (first, second) = tokio::join!(
        async move {
            first_repo
                .create_schema_review(
                    &listing_source_id,
                    "initial_schema_generation",
                    &[first_schema],
                    review_pages(),
                    json!({ "source": "first" }),
                )
                .await
        },
        async move {
            second_repo
                .create_schema_review(
                    &listing_source_id,
                    "initial_schema_generation",
                    &[second_schema],
                    review_pages(),
                    json!({ "source": "second" }),
                )
                .await
        }
    );

    let first_id = first.unwrap();
    let second_id = second.unwrap();

    assert_eq!(first_id, second_id);
    assert_eq!(
        pending_review_count(&pool, listing_source_id, "PRODUCT_SCHEMA").await,
        1
    );
    assert_eq!(review_page_count(&pool, first_id).await, 1);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn concurrent_url_pattern_reviews_return_same_pending_review_without_duplicate_urls() {
    let pool = get_postgres_client().await;
    let review_repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "review-pattern.example.com").await;

    let pattern = Regex::new("/product/").unwrap();
    let urls = vec![
        "https://example.com/product/1".to_string(),
        "https://example.com/about".to_string(),
    ];
    let first_repo = review_repository.clone();
    let first_urls = urls.clone();
    let second_repo = review_repository.clone();
    let second_urls = urls.clone();

    let (first, second) = tokio::join!(
        async move {
            first_repo
                .create_url_pattern_review(
                    &listing_source_id,
                    "url_pattern_generation",
                    UrlPatternDecision::inferred(Some(&pattern)),
                    &first_urls,
                    None,
                )
                .await
        },
        async move {
            let pattern = Regex::new("/product/").unwrap();
            second_repo
                .create_url_pattern_review(
                    &listing_source_id,
                    "url_pattern_generation",
                    UrlPatternDecision::inferred(Some(&pattern)),
                    &second_urls,
                    None,
                )
                .await
        }
    );

    let first_id = first.unwrap();
    let second_id = second.unwrap();

    assert_eq!(first_id, second_id);
    assert_eq!(
        pending_review_count(&pool, listing_source_id, "URL_PATTERN").await,
        1
    );
    assert_eq!(review_url_count(&pool, first_id).await, 2);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn invalid_edited_url_pattern_is_rejected_without_changing_live_pattern() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "typed-pattern.example.com").await;
    let pattern = Regex::new("/products/").unwrap();
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&pattern)),
            &["https://typed-pattern.example.com/products/1".to_owned()],
            None,
        )
        .await
        .unwrap();

    let result = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "[".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await;

    assert!(matches!(
        result,
        Err(ReviewRepositoryError::InvalidUrlPatternCandidate)
    ));
    let live_pattern: Option<String> =
        sqlx::query_scalar("SELECT url_pattern FROM listing_sources WHERE listing_source_id = $1")
            .bind(listing_source_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(live_pattern.is_none());
}

/// A URL-pattern candidate edit is decoded and stored as the candidate it decodes to, so a key
/// the candidate does not have is refused rather than stored.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_url_pattern_candidate_edit_with_an_unknown_key() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "unknown-key.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::NoPattern,
            &["https://unknown-key.example.com/products/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    let opened = repository.get_review(review_id).await.unwrap().review;
    let edit = json!({
        "decision": { "type": "PATTERN", "value": "/products/" },
        "current_pattern": null,
    });
    let mut with_unknown_key = edit.clone();
    with_unknown_key["note"] = json!("not a candidate key");

    let refused = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            opened.candidate_version,
            with_unknown_key,
        )
        .await;
    let unchanged = repository.get_review(review_id).await.unwrap().review;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            opened.candidate_version,
            edit.clone(),
        )
        .await
        .unwrap();

    assert!(matches!(
        refused,
        Err(ReviewRepositoryError::InvalidUrlPatternCandidate)
    ));
    assert_eq!(unchanged.candidate_payload, opened.candidate_payload);
    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .candidate_payload,
        edit
    );
}

/// The sample's candidate matches, classes and product count after each URL-pattern edit.
async fn candidate_classification(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> (
    Vec<(String, Option<bool>, Option<String>)>,
    serde_json::Value,
) {
    let detail = repository.get_review(review_id).await.unwrap();
    let mut urls: Vec<_> = detail
        .urls
        .into_iter()
        .map(|url| (url.url, url.candidate_pattern_match, url.candidate_class))
        .collect();
    urls.sort();
    (
        urls,
        detail.review.validation_summary["candidate_product_count"].clone(),
    )
}

/// Saving a URL-pattern decision classifies the review's sample again under it in the edit's
/// transaction, so the console shows the candidate's matches, classes and product count of the
/// decision the review holds, not those of the decision it was opened with.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_reclassify_the_sample_when_a_url_pattern_decision_is_saved() {
    let pool = get_postgres_client().await;
    let repository =
        CrawlerReviewRepository::new(pool.clone()).with_url_classifier(UrlClassifier::PatternOnly);
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "reclassify.example.com").await;
    let sample = [
        "https://reclassify.example.com/about",
        "https://reclassify.example.com/product/chair",
        "https://reclassify.example.com/product/table",
    ]
    .map(str::to_owned);
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "manual_url_pattern_required",
            UrlPatternDecision::Undecided,
            &sample,
            None,
        )
        .await
        .unwrap();
    let other = Some(UrlClass::Other.to_string());
    let product = Some(UrlClass::ProductListing.to_string());
    let unmatched = |taken: [Option<bool>; 3]| {
        sample
            .iter()
            .zip(taken)
            .map(|(url, taken)| {
                let class = if taken == Some(true) {
                    &product
                } else {
                    &other
                };
                (url.clone(), taken, class.clone())
            })
            .collect::<Vec<_>>()
    };
    let opened = candidate_classification(&repository, review_id).await;

    let pattern_version = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "decision": { "type": "PATTERN", "value": "/product/[\\w-]+$" }, "current_pattern": null }),
        )
        .await
        .unwrap();
    let with_pattern = candidate_classification(&repository, review_id).await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            pattern_version,
            json!({ "decision": { "type": "NO_PATTERN" }, "current_pattern": null }),
        )
        .await
        .unwrap();
    let without_pattern = candidate_classification(&repository, review_id).await;

    assert_eq!(opened, (unmatched([None; 3]), json!(0)));
    assert_eq!(
        with_pattern,
        (unmatched([Some(false), Some(true), Some(true)]), json!(2))
    );
    assert_eq!(without_pattern, opened);
    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .validation_summary["sample_count"],
        json!(3)
    );
}

/// An edit refused for a pattern that is no regex writes nothing, so the sample stays classified
/// under the decision the review holds.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_sample_classification_when_a_url_pattern_edit_is_refused() {
    let pool = get_postgres_client().await;
    let repository =
        CrawlerReviewRepository::new(pool.clone()).with_url_classifier(UrlClassifier::PatternOnly);
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "refused.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::Pattern {
                value: "/product/".to_owned(),
                exclude: None,
                matching: UrlPatternMatching::FullUrlSearch,
                requires_product_markup: false,
                listing_rows: None,
                product_page_selector: None,
            },
            &["https://refused.example.com/product/chair".to_owned()],
            None,
        )
        .await
        .unwrap();
    let opened = candidate_classification(&repository, review_id).await;

    let refused = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "decision": { "type": "PATTERN", "value": "(" }, "current_pattern": null }),
        )
        .await;

    assert!(matches!(
        refused,
        Err(ReviewRepositoryError::InvalidUrlPatternCandidate)
    ));
    assert_eq!(
        candidate_classification(&repository, review_id).await,
        opened
    );
    assert_eq!(opened.1, json!(1));
}

/// Labelling a URL-pattern review, or approving it under the agent approval guard, checks URLs
/// against the crawl host of the review's ListingSource. Once the scope left the source without a
/// crawl root, both fail with the error that names the uncrawled source, not as an unknown review
/// or a database error, and leave the review pending.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_labels_and_guarded_approval_when_the_review_source_has_no_crawl_root() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(
        AgentDecisionPolicy::new(CrawlerAuthoringMode::Agent, AgentLimits::default()),
    );
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "uncrawled.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::NoPattern,
            &["https://uncrawled.example.com/products/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE listing_sources SET crawl_root_url = NULL, crawl_host = NULL \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let approved_by_agent = repository
        .approve_review(
            review_id,
            ReviewActor::AgentReviewer,
            Approval {
                expected_candidate_version: candidate_version(&repository, review_id).await,
                notes: Some("checked on the live pages"),
                incomplete_coverage: IncompleteCoverage::Refuse,
            },
        )
        .await;
    let labelled = repository
        .set_sample_labels(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            Vec::new(),
        )
        .await;

    assert!(
        matches!(
            approved_by_agent,
            Err(ReviewRepositoryError::UrlPatternReviewSourceNotCrawled(id)) if id == review_id
        ),
        "{approved_by_agent:?}"
    );
    assert!(
        matches!(
            labelled,
            Err(ReviewRepositoryError::UrlPatternReviewSourceNotCrawled(id)) if id == review_id
        ),
        "{labelled:?}"
    );
    assert_eq!(
        review_status(&repository, review_id).await,
        STATUS_PENDING_REVIEW
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_roll_back_pattern_approval_when_status_update_fails() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "atomic-pattern.example.com").await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern = '/old/', url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&Regex::new("/new/").unwrap())),
            &["https://atomic-pattern.example.com/new/1".to_owned()],
            Some(&ProductUrlPattern::parse("/old/").unwrap()),
        )
        .await
        .unwrap();
    sqlx::query(
        "CREATE FUNCTION fail_review_approval() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF NEW.status = 'APPROVED' THEN RAISE EXCEPTION 'injected approval failure'; END IF; \
           RETURN NEW; \
         END; $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    // The backing UUID comes from a generated typed ID, so this audited DDL is safe.
    sqlx::query(AssertSqlSafe(format!(
        "CREATE TRIGGER fail_review_approval BEFORE UPDATE ON crawler_reviews \
         FOR EACH ROW WHEN (NEW.review_id = '{}'::uuid) \
         EXECUTE FUNCTION fail_review_approval()",
        review_id.as_uuid()
    )))
    .execute(&pool)
    .await
    .unwrap();

    let result = approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await;

    assert!(result.is_err());
    let pattern: (Option<String>, String) = sqlx::query_as(
        "SELECT url_pattern, url_pattern_state FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pattern, (Some("/old/".to_owned()), "MATCHED".to_owned()));
    let status: String =
        sqlx::query_scalar("SELECT status FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, STATUS_PENDING_REVIEW);
    sqlx::query("DROP TRIGGER fail_review_approval ON crawler_reviews")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION fail_review_approval()")
        .execute(&pool)
        .await
        .unwrap();
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_allow_only_one_concurrent_review_approval() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "concurrent-approval.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&Regex::new("/product/").unwrap())),
            &["https://concurrent-approval.example.com/product/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    let first = repository.clone();
    let second = repository.clone();

    let (first, second) = tokio::join!(
        async move {
            approve(
                &first,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Refuse,
            )
            .await
        },
        async move {
            approve(
                &second,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Refuse,
            )
            .await
        }
    );

    assert!(first.is_ok() ^ second.is_ok());
    assert!(matches!(
        first.err().or(second.err()),
        Some(ReviewRepositoryError::NotPending(id)) if id == review_id
    ));
    let status: String =
        sqlx::query_scalar("SELECT status FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, STATUS_APPROVED);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn approved_no_pattern_clears_stale_live_pattern_and_sets_no_pattern_state() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "no-pattern.example.com").await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern = '/stale/', url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::NoPattern,
            &["https://no-pattern.example.com/about".to_owned()],
            Some(&ProductUrlPattern::parse("/stale/").unwrap()),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    let row: (Option<String>, String) = sqlx::query_as(
        "SELECT url_pattern, url_pattern_state FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (None, "NO_PATTERN".to_owned()));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_approve_manual_url_pattern_review_only_after_operator_decides() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "manual-pattern.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "manual_url_pattern_required",
            UrlPatternDecision::Undecided,
            &[
                "https://manual-pattern.example.com/item/1".to_owned(),
                "https://manual-pattern.example.com/about".to_owned(),
            ],
            None,
        )
        .await
        .unwrap();

    let undecided_approval = approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();
    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    assert!(matches!(
        undecided_approval,
        Err(ReviewRepositoryError::InvalidUrlPatternCandidate)
    ));
    let (pattern, state): (Option<String>, String) = sqlx::query_as(
        "SELECT url_pattern, url_pattern_state FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pattern.as_deref(), Some("/item/"));
    assert_eq!(state, "MATCHED");
}

/// Marks the ListingSource's crawl as a crawl left it when it stopped at a pending URL-pattern
/// review.
async fn mark_crawl_waiting_for_url_pattern_review(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) {
    sqlx::query(
        "UPDATE listing_sources \
         SET last_crawl_outcome = $2, next_crawl_at = NOW() + INTERVAL '7 days', \
             crawl_failure_count = 1, last_crawl_error_kind = 'RateLimited' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(AWAITING_URL_PATTERN_REVIEW_CRAWL_OUTCOME)
    .execute(pool)
    .await
    .unwrap();
}

/// The ListingSource's crawl state as the spider scheduler reads it and the ListingSource overview
/// shows it.
#[derive(Debug, sqlx::FromRow)]
struct CrawlSchedule {
    last_crawl_outcome: Option<String>,
    next_crawl_at: Option<OffsetDateTime>,
    crawl_failure_count: i32,
    last_crawl_error_kind: Option<String>,
}

async fn crawl_schedule(pool: &PgPool, listing_source_id: ListingSourceId) -> CrawlSchedule {
    sqlx::query_as(
        "SELECT last_crawl_outcome, next_crawl_at, crawl_failure_count, last_crawl_error_kind \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn stored_url_classes(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT url, url_class FROM listing_source_urls WHERE listing_source_id = $1 ORDER BY url",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn undecided_url_pattern_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: ListingSourceId,
    sample: &[String],
) -> CrawlerReviewId {
    repository
        .create_url_pattern_review(
            &listing_source_id,
            "manual_url_pattern_required",
            UrlPatternDecision::Undecided,
            sample,
            None,
        )
        .await
        .unwrap()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_rank_the_listing_source_whose_crawl_waits_for_an_operator_first() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let reviewed_source = ListingSourceId::new();
    insert_listing_source(&pool, reviewed_source).await;
    set_crawl_root(&pool, reviewed_source, "reviewed.example.com").await;
    undecided_url_pattern_review(
        &repository,
        reviewed_source,
        &["https://reviewed.example.com/item/1".to_owned()],
    )
    .await;
    let stopped_source = ListingSourceId::new();
    insert_listing_source(&pool, stopped_source).await;
    set_crawl_root(&pool, stopped_source, "stopped.example.com").await;
    SpiderCandidateServiceImpl::new(pool.clone())
        .mark_crawl_needs_operator(
            &CrawledRoot::new(stopped_source, crawl_root_url("stopped.example.com")),
            "RobotsBlocked",
            5,
        )
        .await
        .unwrap();

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery {
            window: ListWindow::new(1, 0).unwrap(),
            ..ListingSourceQuery::default()
        })
        .await
        .unwrap();

    assert_eq!(overview.total, 2);
    let overview = overview.items;
    assert_eq!(
        overview
            .iter()
            .map(|source| source.listing_source_id)
            .collect::<Vec<_>>(),
        vec![stopped_source],
        "a crawl waiting for an operator outranks a pending review on the first page"
    );
    assert_eq!(
        overview[0].crawl_root_url,
        Some(crawl_root_url("stopped.example.com"))
    );
    let crawl_state = &overview[0].crawl_state;
    assert_eq!(
        crawl_state.last_crawl_outcome.as_deref(),
        Some(NEEDS_OPERATOR_CRAWL_OUTCOME)
    );
    assert_eq!(
        crawl_state.last_crawl_error_kind.as_deref(),
        Some("RobotsBlocked")
    );
    assert_eq!(crawl_state.crawl_failure_count, 5);
    assert_eq!(crawl_state.next_crawl_at, None);
}

/// Inserts the URL `url` of the ListingSource as `url_class` with `disposition`, last scraped at
/// `last_scraped`.
async fn insert_scraped_url(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
    url: &str,
    url_class: &str,
    disposition: &str,
    last_scraped: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO listing_source_urls \
         (listing_source_id, url, url_class, crawler_disposition, raw_source_record_key, last_scraped) \
         VALUES ($1, $2, $3, $4, $2, $5::timestamptz)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url)
    .bind(url_class)
    .bind(disposition)
    .bind(last_scraped)
    .execute(pool)
    .await
    .unwrap();
}

/// The health view's row: the scraper circuit's failure streak and kind of each ListingSource, and
/// the latest scrape of a product page the ListingSource still scrapes, not of another URL class
/// or of a URL retired as a duplicate.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_each_sources_scrape_failure_streak_and_the_last_successful_scrape() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "failing.example.com").await;
    let healthy = ListingSourceId::new();
    insert_listing_source(&pool, healthy).await;
    set_crawl_root(&pool, healthy, "healthy.example.com").await;
    sqlx::query(
        "UPDATE listing_sources \
         SET scrape_failure_streak = 3, last_scrape_error_kind = 'HTTP_503', \
             last_scrape_status_code = 503, next_scrape_at = NOW() + INTERVAL '1 hour' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (url, url_class, disposition, last_scraped) in [
        (
            "https://failing.example.com/item/1",
            "product",
            "ACTIVE",
            Some("2026-10-30T08:00:00Z"),
        ),
        (
            "https://failing.example.com/item/2",
            "product",
            "DORMANT_SOLD",
            Some("2026-10-30T09:00:00Z"),
        ),
        (
            "https://failing.example.com/item/3",
            "product",
            "ACTIVE",
            None,
        ),
        (
            "https://failing.example.com/item/4",
            "product",
            "DUPLICATE",
            Some("2026-10-30T11:00:00Z"),
        ),
        (
            "https://failing.example.com/category",
            "category",
            "ACTIVE",
            Some("2026-10-30T10:00:00Z"),
        ),
    ] {
        insert_scraped_url(
            &pool,
            listing_source_id,
            url,
            url_class,
            disposition,
            last_scraped,
        )
        .await;
    }

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let row = |listing_source_id: ListingSourceId| {
        overview
            .iter()
            .find(|source| source.listing_source_id == listing_source_id)
            .unwrap()
    };
    assert_eq!(
        row(listing_source_id).last_successful_scrape,
        Some(
            OffsetDateTime::parse(
                "2026-10-30T09:00:00Z",
                &time::format_description::well_known::Rfc3339
            )
            .unwrap()
        )
    );
    assert_eq!(
        [listing_source_id, healthy].map(|listing_source_id| {
            let crawl_state = &row(listing_source_id).crawl_state;
            (
                crawl_state.scrape_failure_streak,
                crawl_state.last_scrape_error_kind.clone(),
            )
        }),
        [(3, Some("HTTP_503".to_owned())), (0, None)]
    );
}

/// Marks a stored product URL with its last error kind, and with the pending review it waits on.
async fn set_url_error_kind(
    pool: &PgPool,
    url: &str,
    error_kind: &str,
    waited_on: Option<CrawlerReviewId>,
) {
    sqlx::query(
        "UPDATE listing_source_urls \
         SET last_error_kind = $2, schema_review_waited_on = $3, \
             schema_review_wait_streak = CASE WHEN $3::uuid IS NULL THEN 0 ELSE 1 END \
         WHERE url = $1",
    )
    .bind(url)
    .bind(error_kind)
    .bind(waited_on.map(|review_id| *review_id.as_uuid()))
    .execute(pool)
    .await
    .unwrap();
}

/// Stores a live product schema, so the ListingSource no longer waits on its first one.
async fn store_live_product_schema(pool: &PgPool, listing_source_id: ListingSourceId) {
    sqlx::query(
        "INSERT INTO listing_source_product_schemas \
         (listing_source_id, product_schema, created, updated) VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(serde_json::to_value(vec![schema("h1")]).unwrap())
    .execute(pool)
    .await
    .unwrap();
}

/// Blocked means URLs actually waiting on a pending review: a pending review nothing waits on, or
/// a wait on a review that was decided since, blocks nothing. The blocked time is the age of the
/// oldest pending review a URL waits on.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_only_urls_waiting_on_a_pending_review_as_blocked() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let blocked = ListingSourceId::new();
    insert_listing_source(&pool, blocked).await;
    store_live_product_schema(&pool, blocked).await;
    set_crawl_root(&pool, blocked, "blocked.example.com").await;
    let pending = pending_schema_review(&repository, &blocked).await;
    let decided = repository
        .create_schema_review_with_status(SchemaReviewWithStatusInput {
            listing_source_id: &blocked,
            reason: "initial_schema_generation",
            schemas: &[schema("h1")],
            pages: review_pages(),
            validation_summary: json!({}),
            status: STATUS_APPROVED,
            notes: None,
        })
        .await
        .unwrap();
    sqlx::query(
        "UPDATE crawler_reviews SET created = NOW() - INTERVAL '3 hours' WHERE review_id = $1",
    )
    .bind(pending.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let idle = ListingSourceId::new();
    insert_listing_source(&pool, idle).await;
    store_live_product_schema(&pool, idle).await;
    set_crawl_root(&pool, idle, "idle.example.com").await;
    pending_schema_review(&repository, &idle).await;
    for (listing_source_id, url) in [
        (blocked, "https://blocked.example.com/item/1"),
        (blocked, "https://blocked.example.com/item/2"),
        (blocked, "https://blocked.example.com/item/3"),
        (idle, "https://idle.example.com/item/1"),
    ] {
        insert_scraped_url(&pool, listing_source_id, url, "product", "ACTIVE", None).await;
    }
    set_url_error_kind(
        &pool,
        "https://blocked.example.com/item/1",
        "PendingSchemaReview",
        Some(pending),
    )
    .await;
    set_url_error_kind(
        &pool,
        "https://blocked.example.com/item/2",
        "PendingSchemaReview",
        Some(pending),
    )
    .await;
    set_url_error_kind(
        &pool,
        "https://blocked.example.com/item/3",
        "PendingSchemaReview",
        Some(decided),
    )
    .await;

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let blocked_row = overview
        .iter()
        .find(|source| source.listing_source_id == blocked)
        .unwrap();
    assert_eq!(blocked_row.blocked_urls, 2);
    let since = blocked_row
        .blocked_since
        .expect("a blocked source has a blocked time");
    assert!(
        OffsetDateTime::now_utc() - since > time::Duration::hours(2),
        "blocked since the oldest pending review"
    );
    assert_eq!(blocked_row.pending_reviews, 1);
    assert_eq!(
        overview_of(&pool, blocked)
            .await
            .url_error_kinds
            .iter()
            .map(|entry| (entry.kind.as_str(), entry.count))
            .collect::<Vec<_>>(),
        vec![("PendingSchemaReview", 3)]
    );
    let idle_row = overview
        .iter()
        .find(|source| source.listing_source_id == idle)
        .unwrap();
    assert_eq!(idle_row.pending_reviews, 1);
    assert_eq!(
        idle_row.blocked_urls, 0,
        "a pending review nothing waits on blocks nothing"
    );
    assert_eq!(idle_row.blocked_since, None);
    assert_eq!(
        overview[0].listing_source_id, blocked,
        "a blocked source comes first"
    );
}

/// A ListingSource waiting on its first product schema before it has any product URL has nothing
/// blocked, so it has neither a blocked time nor a blocking review.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_block_nothing_of_a_source_waiting_on_its_first_schema_without_product_urls() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "empty.example.com").await;
    pending_schema_review(&repository, &listing_source_id).await;
    insert_scraped_url(
        &pool,
        listing_source_id,
        "https://empty.example.com/category",
        "category",
        "ACTIVE",
        None,
    )
    .await;

    let source = overview_of(&pool, listing_source_id).await;

    assert_eq!(source.blocked_urls, 0);
    assert_eq!(source.blocked_since, None);
    assert_eq!(source.blocking_review_id, None);
    assert_eq!(source.pending_reviews, 1);
}

/// A ListingSource without a product schema scrapes none of its URLs while its first
/// product-schema review is pending, although only the page that opened the review recorded the
/// wait: every product URL of it is blocked, since that review was created.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_every_product_url_of_a_source_waiting_on_its_first_schema_as_blocked() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "first.example.com").await;
    let review = pending_schema_review(&repository, &listing_source_id).await;
    sqlx::query(
        "UPDATE crawler_reviews SET created = NOW() - INTERVAL '3 hours' WHERE review_id = $1",
    )
    .bind(review.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (url, url_class) in [
        ("https://first.example.com/item/1", "product"),
        ("https://first.example.com/item/2", "product"),
        ("https://first.example.com/item/3", "product"),
        ("https://first.example.com/category", "category"),
    ] {
        insert_scraped_url(&pool, listing_source_id, url, url_class, "ACTIVE", None).await;
    }
    set_url_error_kind(
        &pool,
        "https://first.example.com/item/1",
        "PendingSchemaReview",
        Some(review),
    )
    .await;

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let source = &overview[0];
    assert_eq!(source.blocked_urls, 3, "every product URL, counted once");
    assert_eq!(source.blocking_review_id, Some(review));
    let since = source
        .blocked_since
        .expect("a blocked source has a blocked time");
    assert!(OffsetDateTime::now_utc() - since > time::Duration::hours(2));

    store_live_product_schema(&pool, listing_source_id).await;
    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;
    assert_eq!(
        overview[0].blocked_urls, 1,
        "with a schema stored, only the page that recorded the wait is blocked"
    );
}

/// A URL the mass-removal guard held is listed per source and does not move the last successful
/// scrape, although the scraper records its attempt as `last_scraped`.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_held_removals_without_moving_the_last_successful_scrape() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "held.example.com").await;
    for (url, last_scraped) in [
        ("https://held.example.com/item/1", "2026-10-30T08:00:00Z"),
        ("https://held.example.com/item/2", "2026-10-31T08:00:00Z"),
        ("https://held.example.com/item/3", "2026-10-31T09:00:00Z"),
    ] {
        insert_scraped_url(
            &pool,
            listing_source_id,
            url,
            "product",
            "ACTIVE",
            Some(last_scraped),
        )
        .await;
    }
    set_url_error_kind(
        &pool,
        "https://held.example.com/item/2",
        "MassRemovalHeld",
        None,
    )
    .await;
    set_url_error_kind(
        &pool,
        "https://held.example.com/item/3",
        "MassRemovalHeld",
        None,
    )
    .await;

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let source = &overview[0];
    assert_eq!(source.held_removal_urls, 2);
    assert_eq!(
        source.held_since,
        Some(
            OffsetDateTime::parse(
                "2026-10-31T08:00:00Z",
                &time::format_description::well_known::Rfc3339
            )
            .unwrap()
        ),
        "the earliest `last_scraped` of the held URLs"
    );
    assert_eq!(
        overview_of(&pool, listing_source_id)
            .await
            .url_error_kinds
            .iter()
            .map(|entry| (entry.kind.as_str(), entry.count))
            .collect::<Vec<_>>(),
        vec![("MassRemovalHeld", 2)]
    );
    assert_eq!(
        source.last_successful_scrape,
        Some(
            OffsetDateTime::parse(
                "2026-10-30T08:00:00Z",
                &time::format_description::well_known::Rfc3339
            )
            .unwrap()
        )
    );
}

/// The blocking review is the oldest pending one the blocked URLs wait on, the review
/// `blocked_since` dates; an unblocked source has none.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_name_the_oldest_blocking_review_of_a_blocked_listing_source() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let blocked = ListingSourceId::new();
    insert_listing_source(&pool, blocked).await;
    store_live_product_schema(&pool, blocked).await;
    set_crawl_root(&pool, blocked, "blocked-oldest.example.com").await;
    let newer = pending_schema_review(&repository, &blocked).await;
    let older = pending_schema_review(&repository, &blocked).await;
    sqlx::query(
        "UPDATE crawler_reviews SET created = NOW() - INTERVAL '5 hours' WHERE review_id = $1",
    )
    .bind(older.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE crawler_reviews SET created = NOW() - INTERVAL '1 hour' WHERE review_id = $1",
    )
    .bind(newer.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (url, review) in [
        ("https://blocked-oldest.example.com/item/1", newer),
        ("https://blocked-oldest.example.com/item/2", older),
    ] {
        insert_scraped_url(&pool, blocked, url, "product", "ACTIVE", None).await;
        set_url_error_kind(&pool, url, "PendingSchemaReview", Some(review)).await;
    }
    let unblocked = ListingSourceId::new();
    insert_listing_source(&pool, unblocked).await;
    store_live_product_schema(&pool, unblocked).await;
    pending_schema_review(&repository, &unblocked).await;
    // Without a product schema, the pending first review blocks every product URL although
    // none of them recorded the wait.
    let first = ListingSourceId::new();
    insert_listing_source(&pool, first).await;
    set_crawl_root(&pool, first, "blocked-first.example.com").await;
    let first_review = pending_schema_review(&repository, &first).await;
    insert_scraped_url(
        &pool,
        first,
        "https://blocked-first.example.com/item/1",
        "product",
        "ACTIVE",
        None,
    )
    .await;

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let first_row = overview
        .iter()
        .find(|source| source.listing_source_id == first)
        .unwrap();
    assert_eq!(first_row.blocked_urls, 1);
    assert_eq!(first_row.blocking_review_id, Some(first_review));
    let blocked_row = overview
        .iter()
        .find(|source| source.listing_source_id == blocked)
        .unwrap();
    assert_eq!(blocked_row.blocking_review_id, Some(older));
    let created: OffsetDateTime =
        sqlx::query_scalar("SELECT created FROM crawler_reviews WHERE review_id = $1")
            .bind(older.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(blocked_row.blocked_since, Some(created));
    let unblocked_row = overview
        .iter()
        .find(|source| source.listing_source_id == unblocked)
        .unwrap();
    assert_eq!(unblocked_row.blocked_urls, 0);
    assert_eq!(unblocked_row.blocking_review_id, None);
    assert_eq!(unblocked_row.held_since, None);
}

/// The cooldown end and the start of the failure streak are listed per ListingSource, and absent
/// on a source whose circuit is closed.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_report_the_scrape_cooldown_end_and_failing_since_per_source() {
    let pool = get_postgres_client().await;
    let failing = ListingSourceId::new();
    insert_listing_source(&pool, failing).await;
    set_crawl_root(&pool, failing, "cooldown.example.com").await;
    let closed = ListingSourceId::new();
    insert_listing_source(&pool, closed).await;
    set_crawl_root(&pool, closed, "closed.example.com").await;
    sqlx::query(
        "UPDATE listing_sources \
         SET scrape_failure_streak = 5, last_scrape_error_kind = 'HTTP_503', \
             next_scrape_at = '2026-11-01T12:00:00Z', \
             scrape_failing_since = '2026-11-01T10:00:00Z' \
         WHERE listing_source_id = $1",
    )
    .bind(failing.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap()
        .items;

    let rfc3339 = |value: &str| {
        OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).unwrap()
    };
    let crawl_state = |listing_source_id: ListingSourceId| {
        &overview
            .iter()
            .find(|source| source.listing_source_id == listing_source_id)
            .unwrap()
            .crawl_state
    };
    let failing_row = crawl_state(failing);
    assert_eq!(
        failing_row.scrape_paused_until,
        Some(rfc3339("2026-11-01T12:00:00Z"))
    );
    assert_eq!(
        failing_row.scrape_failing_since,
        Some(rfc3339("2026-11-01T10:00:00Z"))
    );
    let closed_row = crawl_state(closed);
    assert_eq!(closed_row.scrape_failure_streak, 0);
    assert_eq!(closed_row.scrape_paused_until, None);
    assert_eq!(closed_row.scrape_failing_since, None);
}

/// A failing, blocked or held ListingSource of an enabled one is ranked ahead of the healthy ones,
/// however many there are, and the `needs_attention` health filter lists exactly those.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_rank_a_failing_blocked_or_held_listing_source_ahead_of_the_healthy_ones() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let mut healthy = Vec::new();
    for index in 0..5 {
        let source = ListingSourceId::new();
        insert_listing_source(&pool, source).await;
        set_crawl_root(&pool, source, &format!("healthy{index}.example.com")).await;
        healthy.push(source);
    }
    let failing = ListingSourceId::new();
    insert_listing_source(&pool, failing).await;
    set_crawl_root(&pool, failing, "failing.example.com").await;
    sqlx::query(
        "UPDATE listing_sources SET scrape_failure_streak = 2, last_scrape_error_kind = 'TIMEOUT' \
         WHERE listing_source_id = $1",
    )
    .bind(failing.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let blocked = ListingSourceId::new();
    insert_listing_source(&pool, blocked).await;
    set_crawl_root(&pool, blocked, "blocked.example.com").await;
    let review = pending_schema_review(&repository, &blocked).await;
    insert_scraped_url(
        &pool,
        blocked,
        "https://blocked.example.com/item/1",
        "product",
        "ACTIVE",
        None,
    )
    .await;
    set_url_error_kind(
        &pool,
        "https://blocked.example.com/item/1",
        "PendingSchemaReview",
        Some(review),
    )
    .await;
    let held = ListingSourceId::new();
    insert_listing_source(&pool, held).await;
    set_crawl_root(&pool, held, "held.example.com").await;
    insert_scraped_url(
        &pool,
        held,
        "https://held.example.com/item/1",
        "product",
        "ACTIVE",
        None,
    )
    .await;
    set_url_error_kind(
        &pool,
        "https://held.example.com/item/1",
        "MassRemovalHeld",
        None,
    )
    .await;

    let overview = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery::default())
        .await
        .unwrap();

    let ranked = overview
        .items
        .iter()
        .map(|source| source.listing_source_id)
        .collect::<Vec<_>>();
    assert_eq!(
        ranked[..3],
        [failing, blocked, held],
        "the three that need attention come before the healthy ones, in the console's order of severity"
    );
    assert_eq!(overview.total, 3 + i64::try_from(healthy.len()).unwrap());
    assert!(healthy.iter().all(|source| ranked[3..].contains(source)));
    let attention = ListingSourceOverviewReader::new(pool.clone())
        .list_listing_sources(&ListingSourceQuery {
            status: Some(SourceStatus::NeedsAttention),
            ..ListingSourceQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(attention.total, 3);
    assert_eq!(attention.items.len(), 3);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_pending_reviews_of_disabled_listing_sources_after_those_of_enabled_ones() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let enabled_source = ListingSourceId::new();
    insert_listing_source(&pool, enabled_source).await;
    let disabled_source = ListingSourceId::new();
    insert_listing_source(&pool, disabled_source).await;
    sqlx::query("UPDATE listing_sources SET crawl_enabled = FALSE WHERE listing_source_id = $1")
        .bind(disabled_source.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let enabled_pending = pending_schema_review(&repository, &enabled_source).await;
    let disabled_pending = pending_schema_review(&repository, &disabled_source).await;
    let closed = repository
        .create_schema_review_with_status(SchemaReviewWithStatusInput {
            listing_source_id: &enabled_source,
            reason: "initial_schema_generation",
            schemas: &[schema("h1")],
            pages: review_pages(),
            validation_summary: json!({}),
            status: STATUS_APPROVED,
            notes: None,
        })
        .await
        .unwrap();

    let queue = ReviewQueueReader::of(&repository)
        .list_reviews(&ReviewQuery::default())
        .await
        .unwrap();

    assert_eq!(queue.total, 3);
    assert_eq!(
        queue
            .items
            .iter()
            .map(|review| (review.review_id, review.listing_source_crawl_enabled))
            .collect::<Vec<_>>(),
        vec![
            (enabled_pending, true),
            (disabled_pending, false),
            (closed, true)
        ],
        "pending reviews of crawl-enabled ListingSources come first, then those of disabled ones, then closed ones"
    );
}

/// The queue reads, of a review's validation summary, only the outcome of the LLM evaluation of a
/// generated schema, so its rows stay as small with a stored schema matrix as without one; a
/// review that no LLM evaluated has none.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_only_the_llm_evaluation_outcome_of_each_review_in_the_queue() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let generated_source = ListingSourceId::new();
    insert_listing_source(&pool, generated_source).await;
    let manual_source = ListingSourceId::new();
    insert_listing_source(&pool, manual_source).await;
    let generated = repository
        .create_schema_review(
            &generated_source,
            "initial_schema_generation",
            &[schema("h1")],
            review_pages(),
            json!({
                "auto_schema_evaluation": {
                    "decision": "NEEDS_HUMAN_REVIEW",
                    "confidence": "MEDIUM",
                    "approved_by_llm": false,
                    "summary": "The price selector matches the shipping cost.",
                    "risks": ["price"]
                },
                "schema_matrix": { "review_id": null, "candidates": [] }
            }),
        )
        .await
        .unwrap();
    let manual = pending_schema_review(&repository, &manual_source).await;

    let queue = ReviewQueueReader::of(&repository)
        .list_reviews(&ReviewQuery::default())
        .await
        .unwrap();

    let outcome_of = |review_id: CrawlerReviewId| {
        queue
            .items
            .iter()
            .find(|review| review.review_id == review_id)
            .unwrap_or_else(|| panic!("review {review_id} is not listed"))
            .auto_schema_evaluation
    };
    assert_eq!(
        outcome_of(generated),
        Some(AutoSchemaEvaluationOutcome {
            decision: SchemaLlmEvaluationDecision::NeedsHumanReview,
            confidence: SchemaLlmEvaluationConfidence::Medium,
            approved_by_llm: false,
        })
    );
    assert_eq!(outcome_of(manual), None);
}

/// A stored LLM evaluation the queue cannot read is invalid persisted state, as an invalid review
/// id is, and fails the queue instead of reading as no evaluation, naming the review to fix.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_surface_a_persisted_llm_evaluation_the_queue_cannot_read() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = CrawlerReviewId::new();
    sqlx::query(
        "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, validation_summary) \
         VALUES ($1, $2, 'PRODUCT_SCHEMA', 'PENDING_REVIEW', 'initial_schema_generation', '{}'::jsonb, \
                 '{\"auto_schema_evaluation\": {\"decision\": \"MAYBE\", \"confidence\": \"HIGH\"}}'::jsonb)",
    )
    .bind(review_id.as_uuid())
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let result = ReviewQueueReader::of(&repository)
        .list_reviews(&ReviewQuery::default())
        .await;

    assert!(
        matches!(&result, Err(sqlx::Error::Decode(error)) if error.to_string().contains(&review_id.to_string())),
        "{result:?}"
    );
}

/// Rejects a manual product-schema review over `page_url`: the operator's verdict that the page is
/// no product page.
async fn reject_manual_review_over(
    repository: &CrawlerReviewRepository,
    listing_source_id: ListingSourceId,
    page_url: &str,
) {
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            vec![SchemaReviewPageInput {
                url: page_url.to_owned(),
                role: PAGE_ROLE_TRIGGERING_GENERATION_PAGE.to_owned(),
                raw_html: "<h1>Our story</h1>".to_owned(),
            }],
            json!({ "manual_authoring": true }),
        )
        .await
        .unwrap();
    repository
        .reject_review(
            review_id,
            ReviewActor::Human,
            Some("not a product page"),
            None,
        )
        .await
        .unwrap();
}

/// An operator's rejection outranks the URL pattern: a crawl stores a page a rejection covers, in
/// any spelling, as `other`, so the scraper does not fetch it again only to classify it `other`.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_a_rejected_page_as_other_when_a_crawl_finds_it_again() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "rejected-crawl.example.com").await;
    reject_manual_review_over(
        &repository,
        listing_source_id,
        "https://www.rejected-crawl.example.com/item/1",
    )
    .await;
    let urls = [
        "https://rejected-crawl.example.com/item/1/",
        "https://rejected-crawl.example.com/item/2",
    ]
    .map(|url| url::Url::parse(url).unwrap());

    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::ProductListing; 2]),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (urls[0].to_string(), "other".to_owned()),
            (urls[1].to_string(), "product".to_owned()),
        ]
    );
}

/// A rejection keeps its page `other` however the page is spelled or canonicalized: a crawl does
/// not move a rejected page onto its canonical URL, nor a page onto a rejected canonical URL.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_a_page_as_fetched_when_a_rejection_covers_it_or_its_canonical_url() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "rejected-canonical.example.com").await;
    let page = |path: &str| {
        url::Url::parse(&format!("https://rejected-canonical.example.com{path}")).unwrap()
    };
    reject_manual_review_over(
        &repository,
        listing_source_id,
        page("/collections/a/products/1").as_str(),
    )
    .await;
    reject_manual_review_over(&repository, listing_source_id, page("/products/2").as_str()).await;

    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &[
                DiscoveredUrl {
                    url: page("/collections/a/products/1"),
                    url_class: UrlClass::ProductListing,
                    canonical: Some(page("/products/1")),
                },
                DiscoveredUrl {
                    url: page("/collections/a/products/2"),
                    url_class: UrlClass::ProductListing,
                    canonical: Some(page("/products/2")),
                },
            ],
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (
                page("/collections/a/products/1").to_string(),
                "other".to_owned()
            ),
            (
                page("/collections/a/products/2").to_string(),
                "product".to_owned()
            ),
        ]
    );
}

/// Approving a URL pattern classifies the stored URLs as a crawl would, so a page a rejection
/// covers stays `other`.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_a_rejected_page_other_when_url_pattern_is_approved() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "rejected-pattern.example.com").await;
    let urls = [
        "https://rejected-pattern.example.com/item/1",
        "https://rejected-pattern.example.com/item/2",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::Other; 2]),
            None,
        )
        .await
        .unwrap();
    reject_manual_review_over(
        &repository,
        listing_source_id,
        "http://rejected-pattern.example.com/item/2/",
    )
    .await;
    let review_id = undecided_url_pattern_review(
        &repository,
        listing_source_id,
        &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
    )
    .await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (urls[0].to_string(), "product".to_owned()),
            (urls[1].to_string(), "other".to_owned()),
        ]
    );
}

/// A row stored before `cur` counted as a presentation parameter keeps it in its URL. When an
/// approved pattern makes a product of such a row, the approval collapses it onto its current
/// spelling, as a spider pass does with product rows: it moves there while no row has that
/// spelling and is retired as `DUPLICATE` otherwise. A row that does not become a product stays.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_collapse_old_spellings_that_become_products_when_url_pattern_is_approved() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "spelling-pattern.example.com").await;
    let shop = "https://spelling-pattern.example.com";
    let stored = [
        "/item/twin-1?cur=EUR",
        "/item/twin-1",
        "/item/alone-2?cur=GBP",
        "/about?cur=EUR",
    ]
    .map(|path| format!("{shop}{path}"));
    sqlx::query(
        "INSERT INTO listing_source_urls (listing_source_id, url, raw_source_record_key, url_class) \
         SELECT $1, url, url, 'other' FROM UNNEST($2::text[]) AS stored(url)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(&stored)
    .execute(&pool)
    .await
    .unwrap();
    let review_id = undecided_url_pattern_review(&repository, listing_source_id, &stored).await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT url, url_class, crawler_disposition, raw_source_record_key \
         FROM listing_source_urls WHERE listing_source_id = $1 ORDER BY url",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    let row = |url: &str, class: &str, disposition: &str, key: &str| {
        (
            format!("{shop}{url}"),
            class.to_owned(),
            disposition.to_owned(),
            format!("{shop}{key}"),
        )
    };
    assert_eq!(
        rows,
        vec![
            row("/about?cur=EUR", "info", "ACTIVE", "/about?cur=EUR"),
            row(
                "/item/alone-2",
                "product",
                "ACTIVE",
                "/item/alone-2?cur=GBP"
            ),
            row("/item/twin-1", "product", "ACTIVE", "/item/twin-1"),
            row(
                "/item/twin-1?cur=EUR",
                "product",
                "DUPLICATE",
                "/item/twin-1?cur=EUR"
            ),
        ]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_classify_stored_urls_and_release_waiting_crawl_when_url_pattern_is_approved() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "waiting-pattern.example.com").await;
    let urls = [
        "https://waiting-pattern.example.com/item/1",
        "https://waiting-pattern.example.com/item/2",
        "https://waiting-pattern.example.com/item/sold",
        "https://waiting-pattern.example.com/about",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    // Stored by the waiting crawl without a pattern, so nothing is a product yet.
    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::Other; 4]),
            None,
        )
        .await
        .unwrap();
    url_repository
        .set_disposition(
            &listing_source_id,
            &urls[2],
            CrawlerDisposition::DormantSold,
        )
        .await
        .unwrap();
    mark_crawl_waiting_for_url_pattern_review(&pool, listing_source_id).await;
    let review_id = undecided_url_pattern_review(
        &repository,
        listing_source_id,
        &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
    )
    .await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (urls[3].to_string(), "info".to_owned()),
            (urls[0].to_string(), "product".to_owned()),
            (urls[1].to_string(), "product".to_owned()),
            (urls[2].to_string(), "other".to_owned()),
        ],
        "approval classifies the stored active URLs as the spider would; a sold URL keeps its class"
    );
    let schedule = crawl_schedule(&pool, listing_source_id).await;
    assert_eq!(
        schedule.next_crawl_at, None,
        "the decided review releases the crawl"
    );
    assert_eq!(
        schedule.last_crawl_outcome, None,
        "the source no longer reports a wait on the decided review"
    );
    assert_eq!(
        (
            schedule.crawl_failure_count,
            schedule.last_crawl_error_kind.as_deref()
        ),
        (1, Some("RateLimited")),
        "earlier failure state is left as it was"
    );
}

/// An approved pattern's exclusion goes live with it and takes the URLs it matches out of the
/// product class the pattern gave them, the way a narrower pattern does.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_the_exclusion_and_reclassify_the_urls_it_takes_when_a_url_pattern_is_approved()
 {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "excluding.example.com").await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern = '/item/', url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let urls = [
        "https://excluding.example.com/item/ring",
        "https://excluding.example.com/item/the-ring-gift-card",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::ProductListing; 2]),
            Some(
                &ProductUrlPattern::parse_matching("/item/", UrlPatternMatching::FullUrlSearch)
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
    let review_id = undecided_url_pattern_review(
        &repository,
        listing_source_id,
        &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
    )
    .await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: Some("gift-card".to_owned()),
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: Some("/item/".to_owned()),
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    let live: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT url_pattern, url_pattern_exclude FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        live,
        (Some("/item/".to_owned()), Some("gift-card".to_owned()))
    );
    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (urls[0].to_string(), "product".to_owned()),
            (urls[1].to_string(), "other".to_owned()),
        ],
        "the exclusion takes the gift card out of the product class"
    );
}

/// A pattern that requires product markup goes live with the requirement, and a later approval of
/// a plain pattern clears it; the requirement classifies no URL, so the shared shape makes every
/// stored URL a product URL for the scraper to judge.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_and_clear_the_product_markup_requirement_with_the_approved_pattern() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "root-slugs.example.com").await;
    let urls = [
        "https://root-slugs.example.com/boite-sac-a-main/",
        "https://root-slugs.example.com/decoration/",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    UrlMetadataRepositoryImpl::new(pool.clone())
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::Other; 2]),
            None,
        )
        .await
        .unwrap();
    let approve_decision = |requires_product_markup: bool| {
        let repository = repository.clone();
        let urls = urls.clone();
        async move {
            let review_id = undecided_url_pattern_review(
                &repository,
                listing_source_id,
                &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )
            .await;
            repository
                .update_candidate_payload(
                    review_id,
                    ReviewActor::Human,
                    candidate_version(&repository, review_id).await,
                    json!({
                        "decision": {
                            "type": "PATTERN",
                            "value": "/[^/?#]+/?",
                            "matching": "PATH_AND_QUERY_FULL_MATCH",
                            "requires_product_markup": requires_product_markup,
                        },
                        "current_pattern": null,
                    }),
                )
                .await
                .unwrap();
            approve(
                &repository,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Refuse,
            )
            .await
            .unwrap();
        }
    };
    let requirement = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT url_pattern_requires_product_markup FROM listing_sources \
             WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    approve_decision(true).await;

    assert!(requirement().await);
    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        urls.iter()
            .map(|url| (url.to_string(), "product".to_owned()))
            .collect::<Vec<_>>(),
        "the requirement classifies no URL"
    );

    approve_decision(false).await;

    assert!(!requirement().await);
}

/// A pattern with a product page selector goes live with it, which the scraper's live pattern
/// reads, and a later approval of a pattern that requires product markup instead clears it; the
/// selector classifies no URL.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_and_clear_the_product_page_selector_with_the_approved_pattern() {
    use crawler::spider::classification::url_pattern_repository::{
        ListingSourceUrlPatternRepository, ListingSourceUrlPatternRepositoryImpl,
    };
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "posts.example.com").await;
    let urls = [
        "https://posts.example.com/a-propos/",
        "https://posts.example.com/vase-art-nouveau/",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    UrlMetadataRepositoryImpl::new(pool.clone())
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::Other; 2]),
            None,
        )
        .await
        .unwrap();
    let approve_decision = |reading: serde_json::Value| {
        let repository = repository.clone();
        let urls = urls.clone();
        async move {
            let review_id = undecided_url_pattern_review(
                &repository,
                listing_source_id,
                &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )
            .await;
            let mut decision = json!({
                "type": "PATTERN",
                "value": "/[^/?#]+/?",
                "matching": "PATH_AND_QUERY_FULL_MATCH",
            });
            decision
                .as_object_mut()
                .unwrap()
                .extend(reading.as_object().unwrap().clone());
            repository
                .update_candidate_payload(
                    review_id,
                    ReviewActor::Human,
                    candidate_version(&repository, review_id).await,
                    json!({"decision": decision, "current_pattern": null}),
                )
                .await
                .unwrap();
            approve(
                &repository,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Refuse,
            )
            .await
            .unwrap();
        }
    };
    let live = || async {
        ListingSourceUrlPatternRepositoryImpl::new(pool.clone())
            .find_pattern(&listing_source_id)
            .await
            .unwrap()
            .unwrap()
    };

    approve_decision(json!({"product_page_selector": " body.single-post "})).await;

    let stored = live().await;
    assert_eq!(
        stored.url_pattern_product_page_selector.as_deref(),
        Some("body.single-post"),
        "stored as the selector's constructor trimmed it"
    );
    assert!(!stored.url_pattern_requires_product_markup);
    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        urls.iter()
            .map(|url| (url.to_string(), "product".to_owned()))
            .collect::<Vec<_>>(),
        "the selector classifies no URL"
    );

    approve_decision(json!({"requires_product_markup": true})).await;

    let stored = live().await;
    assert_eq!(stored.url_pattern_product_page_selector, None);
    assert!(stored.url_pattern_requires_product_markup);
}

/// A human-approved listing-row rule goes live with its pattern: the fetchers read it by host, the
/// scraper stores a listing page's item URLs under it as product URLs, and a later approval of a
/// pattern without a rule clears it and refuses item URLs stored under the old rule.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_and_clear_the_listing_row_rule_with_the_approved_pattern() {
    use crawler::spider::classification::listing_row_rules_repository::ListingRowRulesRepositoryImpl;
    use crawler::spider::classification::listing_rows::{ListingRowRules, ListingRows, RowKey};
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "rows.example.com").await;
    let store = url::Url::parse("https://rows.example.com/gemaelde/").unwrap();
    UrlMetadataRepositoryImpl::new(pool.clone())
        .upsert_links_batch(
            &listing_source_id,
            &discovered(std::slice::from_ref(&store), &[UrlClass::Other]),
            None,
        )
        .await
        .unwrap();
    let rule = ListingRows {
        row: "div[id^=cc-m-product-]".to_owned(),
        key: RowKey::Attribute {
            name: "id".to_owned(),
        },
    };
    let approve_decision = |listing_rows: Option<serde_json::Value>| {
        let repository = repository.clone();
        let store = store.clone();
        async move {
            let review_id =
                undecided_url_pattern_review(&repository, listing_source_id, &[store.to_string()])
                    .await;
            let mut decision = json!({
                "type": "PATTERN",
                "value": "/gemaelde/",
                "matching": "PATH_AND_QUERY_FULL_MATCH",
            });
            if let Some(listing_rows) = listing_rows {
                decision["listing_rows"] = listing_rows;
            }
            repository
                .update_candidate_payload(
                    review_id,
                    ReviewActor::Human,
                    candidate_version(&repository, review_id).await,
                    json!({"decision": decision, "current_pattern": null}),
                )
                .await
                .unwrap();
            approve(
                &repository,
                review_id,
                ReviewActor::Human,
                None,
                IncompleteCoverage::Refuse,
            )
            .await
            .unwrap();
        }
    };
    let rules = ListingRowRulesRepositoryImpl::new(pool.clone());
    let rows_pattern =
        ProductUrlPattern::parse_matching("/gemaelde/", UrlPatternMatching::PathAndQueryFullMatch)
            .unwrap()
            .with_listing_rows(Some(rule.clone()))
            .unwrap();
    let items = ["cc-m-product-1", "cc-m-product-2"]
        .map(|key| crawler::spider::classification::listing_rows::item_url(&store, key));
    let scraper_candidates = ScraperCandidateServiceImpl::new(pool.clone());

    approve_decision(Some(serde_json::to_value(&rule).unwrap())).await;

    assert_eq!(
        rules.listing_rows_on("www.rows.example.com").await.unwrap(),
        Some(rule.clone())
    );
    scraper_candidates
        .register_listing_row_urls(&listing_source_id, &rows_pattern, &items)
        .await
        .unwrap();
    let classes = stored_url_classes(&pool, listing_source_id).await;
    for item in &items {
        assert!(
            classes.contains(&(item.to_string(), "product".to_owned())),
            "{item} is stored as a product URL: {classes:?}"
        );
    }

    approve_decision(None).await;

    assert_eq!(
        rules.listing_rows_on("rows.example.com").await.unwrap(),
        None
    );
    assert!(
        scraper_candidates
            .register_listing_row_urls(&listing_source_id, &rows_pattern, &items)
            .await
            .is_err(),
        "a listing page scraped under the old rule stores no item URL"
    );
}

/// In `agent` mode the review rail classifies as the spider does there, by the pattern alone: the
/// review's URL sample carries no keyword class, approval makes the URLs the pattern takes
/// product URLs and leaves every other one unclassified, on a shop whose host the keywords read
/// as a category, and restoring the decision it replaced leaves every URL unclassified again.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_classify_the_sample_and_stored_urls_by_the_pattern_alone_in_agent_mode() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone())
        .with_url_classifier(UrlClassifier::for_authoring(CrawlerAuthoringMode::Agent));
    let url_repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "antique-shop.example.com").await;
    let urls = [
        "https://antique-shop.example.com/item/1",
        "https://antique-shop.example.com/item/2",
        "https://antique-shop.example.com/about",
    ]
    .map(|url| url::Url::parse(url).unwrap());
    url_repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &[UrlClass::Other; 3]),
            None,
        )
        .await
        .unwrap();
    let review_id = undecided_url_pattern_review(
        &repository,
        listing_source_id,
        &urls.iter().map(ToString::to_string).collect::<Vec<_>>(),
    )
    .await;
    let sample_classes: Vec<Option<String>> = repository
        .get_review(review_id)
        .await
        .unwrap()
        .urls
        .into_iter()
        .map(|url| url.candidate_class)
        .collect();
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "decision": { "type": "PATTERN", "value": "/item/" }, "current_pattern": null }),
        )
        .await
        .unwrap();

    approve(
        &repository,
        review_id,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();

    let approved_classes = stored_url_classes(&pool, listing_source_id).await;
    repository
        .restore_approval(review_id, ReviewActor::Human, None)
        .await
        .unwrap();

    assert_eq!(sample_classes, vec![Some("other".to_owned()); 3]);
    assert_eq!(
        approved_classes,
        vec![
            (urls[2].to_string(), "other".to_owned()),
            (urls[0].to_string(), "product".to_owned()),
            (urls[1].to_string(), "product".to_owned()),
        ]
    );
    assert_eq!(
        stored_url_classes(&pool, listing_source_id).await,
        vec![
            (urls[2].to_string(), "other".to_owned()),
            (urls[0].to_string(), "other".to_owned()),
            (urls[1].to_string(), "other".to_owned()),
        ],
        "restoring leaves every URL unclassified, where the keywords read the shop's host as a category"
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_release_waiting_crawl_without_changing_pattern_when_url_pattern_is_rejected() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "rejected-pattern.example.com").await;
    mark_crawl_waiting_for_url_pattern_review(&pool, listing_source_id).await;
    let review_id = undecided_url_pattern_review(
        &repository,
        listing_source_id,
        &["https://rejected-pattern.example.com/item/1".to_owned()],
    )
    .await;

    repository
        .reject_review(review_id, ReviewActor::Human, Some("not a shop"), None)
        .await
        .unwrap();

    let schedule = crawl_schedule(&pool, listing_source_id).await;
    assert_eq!(schedule.next_crawl_at, None);
    assert_eq!(
        schedule.last_crawl_outcome, None,
        "the source no longer reports a wait on the rejected review"
    );
    let (pattern, state): (Option<String>, String) = sqlx::query_as(
        "SELECT url_pattern, url_pattern_state FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((pattern, state.as_str()), (None, "UNKNOWN"));
    assert!(matches!(
        repository
            .reject_review(review_id, ReviewActor::Human, None, None)
            .await,
        Err(ReviewRepositoryError::NotPending(_))
    ));
}

/// What the ListingSource of a restored URL-pattern approval waits on when the approval is
/// restored.
#[derive(Clone, Copy, Debug)]
enum WaitAtRestore {
    /// A newer review of the source, opened by a crawl after the approval, that is still pending.
    NewerPendingReview,
    /// No pending review: the recorded wait outlived the review it waited on.
    NoPendingReview,
}

/// Approves a URL pattern for a ListingSource, leaves the source's crawl waiting as `wait` says,
/// restores the approval and returns the source's crawl state after the restore.
async fn crawl_schedule_after_url_pattern_restore(wait: WaitAtRestore) -> CrawlSchedule {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "restored-pattern.example.com").await;
    let sample = ["https://restored-pattern.example.com/item/1".to_owned()];
    let approved = undecided_url_pattern_review(&repository, listing_source_id, &sample).await;
    repository
        .update_candidate_payload(
            approved,
            ReviewActor::Human,
            candidate_version(&repository, approved).await,
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: "/item/".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::FullUrlSearch,
                    requires_product_markup: false,
                    listing_rows: None,
                    product_page_selector: None,
                },
                current_pattern: None,
                current_exclude: None,
                current_matching: UrlPatternMatching::FullUrlSearch,
                current_requires_product_markup: false,
                current_listing_rows: None,
                current_product_page_selector: None,
                sample_labels: None,
            }),
        )
        .await
        .unwrap();
    approve(
        &repository,
        approved,
        ReviewActor::Human,
        None,
        IncompleteCoverage::Refuse,
    )
    .await
    .unwrap();
    match wait {
        WaitAtRestore::NewerPendingReview => {
            let newer = undecided_url_pattern_review(&repository, listing_source_id, &sample).await;
            let wait_write = SpiderCandidateServiceImpl::new(pool.clone())
                .mark_crawl_awaiting_url_pattern_review(
                    &CrawledRoot::new(
                        listing_source_id,
                        crawl_root_url("restored-pattern.example.com"),
                    ),
                    &newer,
                    None,
                    OffsetDateTime::now_utc() + time::Duration::days(7),
                )
                .await
                .unwrap();
            assert_eq!(wait_write, UrlPatternReviewWaitWrite::Recorded);
        }
        WaitAtRestore::NoPendingReview => {
            mark_crawl_waiting_for_url_pattern_review(&pool, listing_source_id).await;
        }
    }

    repository
        .restore_approval(approved, ReviewActor::Human, None)
        .await
        .unwrap();
    crawl_schedule(&pool, listing_source_id).await
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_clear_a_wait_without_a_pending_review_when_a_url_pattern_approval_is_restored() {
    let schedule = crawl_schedule_after_url_pattern_restore(WaitAtRestore::NoPendingReview).await;

    assert_eq!(schedule.next_crawl_at, None);
    assert_eq!(
        schedule.last_crawl_outcome, None,
        "the source reports no wait on a review it no longer has"
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_wait_on_a_newer_pending_review_when_url_pattern_approval_is_restored() {
    let schedule =
        crawl_schedule_after_url_pattern_restore(WaitAtRestore::NewerPendingReview).await;

    assert_eq!(
        schedule.next_crawl_at, None,
        "the restore releases the source as the approval did"
    );
    assert_eq!(
        schedule.last_crawl_outcome.as_deref(),
        Some(AWAITING_URL_PATTERN_REVIEW_CRAWL_OUTCOME),
        "the source still waits on the newer review"
    );
}

async fn pending_schema_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: &ListingSourceId,
) -> CrawlerReviewId {
    repository
        .create_schema_review(
            listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap()
}

/// Two writers that read the same candidate version, such as a reviewer and the review agent,
/// edit at once: the review's row lock applies one edit and refuses the other with the version
/// it would overwrite, instead of letting it silently replace the first. The test holds the
/// review row until both edits wait on it, so both are in flight before either applies.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_the_second_of_two_concurrent_edits_based_on_the_same_candidate_version() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;
    let read_version = candidate_version(&repository, review_id).await;
    let mut review_lock = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM crawler_reviews WHERE review_id = $1 FOR UPDATE")
        .bind(review_id.as_uuid())
        .execute(&mut *review_lock)
        .await
        .unwrap();

    let (candidate_edit, field_edit, ()) = tokio::join!(
        repository.update_candidate_payload(
            review_id,
            ReviewActor::Human,
            read_version,
            json!({ "schemas": [schema("h1.candidate-edit")] }),
        ),
        repository.update_schema_field(
            review_id,
            ReviewActor::Human,
            read_version,
            0,
            "title",
            Some(rule("h1.field-edit")),
        ),
        async {
            wait_for_review_lock_waiters(&pool, 2).await;
            review_lock.commit().await.unwrap();
        },
    );

    let (applied, applied_title, refused) = match (candidate_edit, field_edit) {
        (Ok(applied), Err(refused)) => (applied, "h1.candidate-edit", refused),
        (Err(refused), Ok(applied)) => (applied, "h1.field-edit", refused),
        outcome => panic!("exactly one of the edits must apply: {outcome:?}"),
    };
    assert_eq!(applied, read_version + 1);
    assert!(
        matches!(
            refused,
            ReviewRepositoryError::StaleCandidateVersion { review_id: refused_id, expected, current }
                if refused_id == review_id && expected == read_version && current == applied
        ),
        "{refused:?}"
    );
    let review = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(review.candidate_version, applied);
    assert_eq!(
        review.candidate_payload["schemas"][0]["title"]["selector"],
        applied_title
    );
}

/// Waits until `count` statements on reviews are blocked on a lock.
async fn wait_for_review_lock_waiters(pool: &PgPool, count: i64) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() \
               AND wait_event_type = 'Lock' \
               AND query LIKE '%crawler_reviews%'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{count} review statements never waited on a lock");
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_repair_request_without_a_note_or_once_the_review_is_closed() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    for note in [None, Some(" \n ")] {
        assert!(matches!(
            repository
                .request_repair(review_id, ReviewActor::Human, note)
                .await,
            Err(ReviewRepositoryError::MissingRepairNote)
        ));
    }
    let review = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(review.repair_request, None);

    repository
        .reject_review(review_id, ReviewActor::Human, None, None)
        .await
        .unwrap();
    assert!(matches!(
        repository.request_repair(review_id, ReviewActor::Human, Some("fix the title")).await,
        Err(ReviewRepositoryError::NotPending(id)) if id == review_id
    ));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_repair_requested_review_pending_editable_and_approvable() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    repository
        .request_repair(
            review_id,
            ReviewActor::Human,
            Some("title misses sold pages"),
        )
        .await
        .unwrap();
    repository
        .request_repair(
            review_id,
            ReviewActor::Human,
            Some("title and state miss sold pages"),
        )
        .await
        .unwrap();
    let repaired = schema("h1.product-title");
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [repaired.clone()] }),
        )
        .await
        .unwrap();
    let waiting = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(waiting.status, STATUS_PENDING_REVIEW);
    assert_eq!(
        waiting
            .repair_request
            .as_ref()
            .map(|request| request.note.as_str()),
        Some("title and state miss sold pages")
    );
    assert_eq!(
        repository
            .latest_pending_review_id(&listing_source_id, "PRODUCT_SCHEMA")
            .await
            .unwrap(),
        Some(review_id)
    );
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    let approved = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(approved.status, STATUS_APPROVED);
    assert_eq!(approved.repair_request, waiting.repair_request);
    let live = ListingSourceProductSchemaRepositoryImpl::new(&pool)
        .find_product_schema(&listing_source_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.product_schemas, vec![repaired]);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_to_store_a_repair_request_without_both_its_time_and_note() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    for half_recorded in [
        "UPDATE crawler_reviews SET repair_requested = NOW() WHERE review_id = $1",
        "UPDATE crawler_reviews SET repair_note = 'fix the title' WHERE review_id = $1",
        "UPDATE crawler_reviews SET repair_requested = NOW(), repair_note = ' ' WHERE review_id = $1",
    ] {
        let error = sqlx::query(half_recorded)
            .bind(review_id.as_uuid())
            .execute(&pool)
            .await
            .expect_err(half_recorded);
        assert_eq!(
            error
                .as_database_error()
                .and_then(|error| error.constraint()),
            Some("crawler_reviews_repair_request_shape_check"),
            "{half_recorded}"
        );
    }
}

fn notice_template(text: &str) -> serde_json::Value {
    json!({ "selector": "p.notice", "text": text })
}

fn notice_schema(text: &str) -> RemovedPageSchema {
    RemovedPageSchema {
        selector: "p.notice".into(),
        text: Some(text.to_owned()),
        regex: None,
    }
}

async fn store_removed_page_templates(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
    removed_page_schemas: Vec<RemovedPageSchema>,
) {
    let repository = RemovedPageSchemaRepositoryImpl::new(pool);
    if repository
        .find_removed_page_schema(&listing_source_id)
        .await
        .unwrap()
        .is_some()
    {
        repository
            .update_removed_page_schema(&listing_source_id, &removed_page_schemas)
            .await
            .unwrap();
        return;
    }
    let now = OffsetDateTime::now_utc();
    repository
        .insert_removed_page_schema(
            &listing_source_id,
            &ListingSourceRemovedPageSchema {
                listing_source_id,
                removed_page_schemas,
                created: now,
                updated: now,
            },
        )
        .await
        .unwrap();
}

async fn stored_removed_page_schemas(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> Option<Vec<RemovedPageSchema>> {
    RemovedPageSchemaRepositoryImpl::new(pool)
        .find_removed_page_schema(&listing_source_id)
        .await
        .unwrap()
        .map(|row| row.removed_page_schemas)
}

/// A review opens with the stored removed-page templates in its candidate. The reviewer edits
/// one and retires another, approval replaces the stored list with the reviewed one, the review
/// keeps it, and an approved review cannot change it afterwards.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_replace_stored_removed_page_templates_with_the_reviewed_list_on_approval() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    store_removed_page_templates(
        &pool,
        listing_source_id,
        vec![notice_schema("sold"), notice_schema("withdrawn")],
    )
    .await;

    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    let opened = repository.get_review(review_id).await.unwrap();
    assert_eq!(
        opened.review.candidate_payload["removed_page_schemas"],
        json!([notice_template("sold"), notice_template("withdrawn")])
    );
    let candidate = json!({
        "schemas": [schema("h1")],
        "removed_page_schemas": [notice_template("sold out")],
    });
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            candidate.clone(),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(vec![notice_schema("sold out")])
    );
    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(detail.review.candidate_payload, candidate);
    let refused = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({
                "schemas": [schema("h1")],
                "removed_page_schemas": [notice_template("no longer available")],
            }),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        refused,
        ReviewRepositoryError::ApprovedRemovedPageTemplatesChanged(id) if id == review_id
    ));
}

/// An explicitly empty reviewed list retires every stored template.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_retire_every_stored_removed_page_template_when_the_reviewed_list_is_empty() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    store_removed_page_templates(&pool, listing_source_id, vec![notice_schema("sold")]).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h1")], "removed_page_schemas": [] }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(Vec::new())
    );
}

/// A candidate posted without `removed_page_schemas`, as a reviewer who edits only the schemas
/// sends it, keeps the templates the candidate holds, so approval keeps the stored ones.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_stored_templates_through_approval_when_a_candidate_leaves_them_out() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let stored = vec![notice_schema("sold"), notice_schema("withdrawn")];
    store_removed_page_templates(&pool, listing_source_id, stored.clone()).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h1.edited")] }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(stored.clone())
    );
    let live = ListingSourceProductSchemaRepositoryImpl::new(&pool)
        .find_product_schema(&listing_source_id)
        .await
        .unwrap()
        .map(|live| live.product_schemas);
    assert_eq!(live, Some(vec![schema("h1.edited")]));
    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(
        detail.review.candidate_payload["removed_page_schemas"],
        json!(stored)
    );
}

/// An approved review's templates are read-only, but a candidate that leaves them out does not
/// change them: the schema edit goes live and the templates stay as they are.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_accept_a_schema_edit_of_an_approved_review_that_leaves_its_templates_out() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    store_removed_page_templates(&pool, listing_source_id, vec![notice_schema("sold")]).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h1.edited")] }),
        )
        .await
        .unwrap();

    let live = ListingSourceProductSchemaRepositoryImpl::new(&pool)
        .find_product_schema(&listing_source_id)
        .await
        .unwrap()
        .map(|live| live.product_schemas);
    assert_eq!(live, Some(vec![schema("h1.edited")]));
    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(vec![notice_schema("sold")])
    );
    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(
        detail.review.candidate_payload,
        json!({
            "schemas": [schema("h1.edited")],
            "removed_page_schemas": [notice_template("sold")],
        })
    );
}

/// A stored template that today's validation rejects refuses approval only: a field edit that
/// leaves the templates alone still saves, and the template still blocks the approval.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_accept_a_schema_field_edit_while_a_stored_template_fails_validation() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let rejected = RemovedPageSchema {
        selector: "p.notice".into(),
        text: None,
        regex: Some(".*".to_owned()),
    };
    store_removed_page_templates(&pool, listing_source_id, vec![rejected.clone()]).await;
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();

    repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            0,
            "price",
            Some(rule("span.price")),
        )
        .await
        .unwrap();
    let refused = approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap_err();

    let review = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(
        review.candidate_payload["schemas"][0]["price"],
        json!(rule("span.price"))
    );
    assert_eq!(
        review.candidate_payload["removed_page_schemas"],
        json!([rejected])
    );
    assert!(
        matches!(
            refused,
            ReviewRepositoryError::InvalidRemovedPageTemplate { index: 0, .. }
        ),
        "{refused:?}"
    );
    assert_eq!(review.status, STATUS_PENDING_REVIEW);
}

/// Templates another writer stores or retires while a review is pending survive its approval:
/// the reviewed list is rebased onto them instead of reverting them.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_template_changes_made_while_the_review_was_pending() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    store_removed_page_templates(
        &pool,
        listing_source_id,
        vec![notice_schema("sold"), notice_schema("withdrawn")],
    )
    .await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({
                "schemas": [schema("h1")],
                "removed_page_schemas": [notice_template("withdrawn"), notice_template("reserved")],
            }),
        )
        .await
        .unwrap();
    // A generated template is stored and "withdrawn" retired after the review opened.
    store_removed_page_templates(
        &pool,
        listing_source_id,
        vec![notice_schema("sold"), notice_schema("page not found")],
    )
    .await;

    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();

    let stored = vec![notice_schema("reserved"), notice_schema("page not found")];
    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(stored.clone())
    );
    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(
        detail.review.candidate_payload["removed_page_schemas"],
        json!(stored)
    );
}

/// A later review that changed the stored templates cannot be overwritten through an older
/// approved review: its templates stay read-only and its schema edits are stale.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_let_an_older_approved_review_overwrite_a_newer_template_list() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let older = pending_schema_review(&repository, &listing_source_id).await;
    let older_candidate = json!({
        "schemas": [schema("h1")],
        "removed_page_schemas": [notice_template("sold")],
    });
    repository
        .update_candidate_payload(
            older,
            ReviewActor::Human,
            candidate_version(&repository, older).await,
            older_candidate.clone(),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, older)
        .await
        .unwrap();
    let newer = pending_schema_review(&repository, &listing_source_id).await;
    repository
        .update_candidate_payload(
            newer,
            ReviewActor::Human,
            candidate_version(&repository, newer).await,
            json!({
                "schemas": [schema("h1.newer")],
                "removed_page_schemas": [notice_template("reserved")],
            }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, newer)
        .await
        .unwrap();

    let template_edit = repository
        .update_candidate_payload(
            older,
            ReviewActor::Human,
            candidate_version(&repository, older).await,
            json!({
                "schemas": [schema("h1")],
                "removed_page_schemas": [notice_template("withdrawn")],
            }),
        )
        .await
        .unwrap_err();
    let schema_edit = repository
        .update_candidate_payload(
            older,
            ReviewActor::Human,
            candidate_version(&repository, older).await,
            json!({
                "schemas": [schema("h1.edited")],
                "removed_page_schemas": [notice_template("sold")],
            }),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        template_edit,
        ReviewRepositoryError::ApprovedRemovedPageTemplatesChanged(id) if id == older
    ));
    assert!(matches!(
        schema_edit,
        ReviewRepositoryError::StaleApprovedReview(id) if id == older
    ));
    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(vec![notice_schema("reserved")])
    );
}

/// The schema matrix evaluates the stored templates the candidate starts from, so a stored
/// template that matches a product page shows as over-broad before approval.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_show_a_stored_template_that_matches_a_product_page_in_the_schema_matrix() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    store_removed_page_templates(&pool, listing_source_id, vec![notice_schema("sold")]).await;
    let html = "<html><body><span class=\"id\">SKU</span><h1>Chair</h1><span class=\"state\">In stock</span><img class=\"product\" src=\"a.jpg\"><aside><p class=\"notice\">Sold</p></aside></body></html>";
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            vec![SchemaReviewPageInput {
                url: "https://example.com/products/1".to_owned(),
                role: PAGE_ROLE_PRIMARY.to_owned(),
                raw_html: html.to_owned(),
            }],
            json!({}),
        )
        .await
        .unwrap();
    let pages = repository.get_review_pages(review_id).await.unwrap();

    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages
                .into_iter()
                .map(|page| (page, html.to_owned()))
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    assert_eq!(
        serde_json::to_value(&evaluated.matrix.removed_page_matches).unwrap(),
        json!([{
            "page_reference": evaluated.matrix.removed_page_matches[0].page_reference,
            "url": "https://example.com/products/1",
            "role": PAGE_ROLE_PRIMARY,
            "outcome": "PRODUCT_STILL_EXTRACTS",
            "templates": [{ "template_index": 0, "notices": ["sold"] }],
        }])
    );
}

/// Opening a review fails while the stored removed-page templates do not decode, instead of
/// starting the candidate from a list that approval would then overwrite.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_to_open_a_schema_review_while_the_stored_templates_do_not_decode() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas \
         (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!({ "selector": "#main h1", "text": "Page not found" }))
    .execute(&pool)
    .await
    .unwrap();

    let refused = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap_err();

    assert!(
        matches!(
            refused,
            ReviewRepositoryError::Database(sqlx::Error::Decode(_))
        ),
        "{refused:?}"
    );
    assert_eq!(review_count(&pool, listing_source_id).await, 0);
}

/// A stored template that today's validation rejects, such as a regex stored before regexes
/// that match any text were refused, opens in the candidate like any stored one. The review and
/// its matrix still load, so the reviewer sees the template, and approval refuses it until the
/// reviewer edits or retires it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_a_stored_template_that_validation_now_rejects_editable_until_approval() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let rejected = json!({ "selector": "p.notice", "regex": ".*" });
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas \
         (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!([rejected]))
    .execute(&pool)
    .await
    .unwrap();
    let review_id = repository
        .create_schema_review(
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            review_pages(),
            json!({}),
        )
        .await
        .unwrap();

    let opened = repository.get_review(review_id).await.unwrap();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            opened
                .pages
                .iter()
                .cloned()
                .zip(review_pages().into_iter().map(|page| page.raw_html))
                .collect(),
            Vec::new(),
            Vec::new(),
            time::OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let refused = approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap_err();

    assert_eq!(
        opened.review.candidate_payload["removed_page_schemas"],
        json!([rejected])
    );
    assert!(
        opened
            .candidate_error
            .as_deref()
            .is_some_and(|error| error.starts_with("invalid removed-page template 0:")),
        "{:?}",
        opened.candidate_error
    );
    assert!(evaluated.matrix.removed_page_matches.is_empty());
    assert!(
        matches!(
            refused,
            ReviewRepositoryError::InvalidRemovedPageTemplate { index: 0, .. }
        ),
        "{refused:?}"
    );
    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .status,
        STATUS_PENDING_REVIEW
    );
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({ "schemas": [schema("h1")], "removed_page_schemas": [] }),
        )
        .await
        .unwrap();
    approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap();
    assert_eq!(
        stored_removed_page_schemas(&pool, listing_source_id).await,
        Some(Vec::new())
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_pending_candidate_whose_removed_page_regex_matches_any_text() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;

    let refused = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({
                "schemas": [schema("h1")],
                "removed_page_schemas": [{ "selector": "body", "regex": ".*" }],
            }),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        refused,
        ReviewRepositoryError::InvalidRemovedPageTemplate { index: 0, .. }
    ));
    let detail = repository.get_review(review_id).await.unwrap();
    assert!(
        detail
            .review
            .candidate_payload
            .get("removed_page_schemas")
            .is_none()
    );
}

/// A stored removed-page row that no longer decodes fails the approval instead of being
/// overwritten with the reviewed templates: the review stays pending and nothing goes live.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_review_pending_when_the_stored_removed_page_templates_do_not_decode() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let review_id = pending_schema_review(&repository, &listing_source_id).await;
    let corrupt = json!({ "selector": "#main h1", "text": "Page not found" });
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas \
         (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(&corrupt)
    .execute(&pool)
    .await
    .unwrap();
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            candidate_version(&repository, review_id).await,
            json!({
                "schemas": [schema("h1")],
                "removed_page_schemas": [notice_template("sold")],
            }),
        )
        .await
        .unwrap();

    let refused = approve_acknowledging_coverage(&repository, review_id)
        .await
        .unwrap_err();

    assert!(
        matches!(
            refused,
            ReviewRepositoryError::Database(sqlx::Error::Decode(_))
        ),
        "{refused:?}"
    );
    let review = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(review.status, STATUS_PENDING_REVIEW);
    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT removed_page_schema FROM listing_source_removed_page_schemas \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, corrupt);
    assert!(
        ListingSourceProductSchemaRepositoryImpl::new(&pool)
            .find_product_schema(&listing_source_id)
            .await
            .unwrap()
            .is_none()
    );
}

/// The overview of `listing_source_id` as `ListingSourceOverviewReader::find_listing_source` reads it.
async fn overview_of(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> crawler::review::model::ListingSourceOverview {
    ListingSourceOverviewReader::new(pool.clone())
        .find_listing_source(listing_source_id)
        .await
        .unwrap()
        .expect("the source exists")
}

/// Confirming makes the held removals of the source due at once, in the confirmation's
/// transaction, and leaves every other URL as it is; revoking clears the confirmation.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_confirm_a_mass_removal_and_rearm_its_held_urls() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "clearance.example.com").await;
    for url in [
        "https://clearance.example.com/item/1",
        "https://clearance.example.com/item/2",
        "https://clearance.example.com/item/3",
    ] {
        insert_scraped_url(
            &pool,
            listing_source_id,
            url,
            "product",
            "ACTIVE",
            Some("2026-10-31T08:00:00Z"),
        )
        .await;
    }
    for held in [
        "https://clearance.example.com/item/1",
        "https://clearance.example.com/item/2",
    ] {
        set_url_error_kind(&pool, held, "MassRemovalHeld", None).await;
    }

    let confirmation = repository
        .confirm_mass_removal(
            &listing_source_id,
            ReviewActor::Human,
            MassRemovalConfirmationHours::try_from_hours(24).unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(confirmation.rearmed_held_urls, 2);
    let never_scraped: Vec<String> = sqlx::query_scalar(
        "SELECT url FROM listing_source_urls \
         WHERE listing_source_id = $1 AND last_scraped IS NULL ORDER BY url",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        never_scraped,
        vec![
            "https://clearance.example.com/item/1",
            "https://clearance.example.com/item/2"
        ]
    );
    let source = overview_of(&pool, listing_source_id).await;
    assert_eq!(source.mass_removal_confirmed_by, Some(ReviewActor::Human));
    let until = source.mass_removal_confirmed_until.unwrap();
    assert_eq!(until, confirmation.mass_removal_confirmed_until);
    let remaining = until - OffsetDateTime::now_utc();
    assert!(
        remaining > time::Duration::hours(23) && remaining <= time::Duration::hours(24),
        "{remaining}"
    );

    repository
        .revoke_mass_removal_confirmation(&listing_source_id, ReviewActor::Human)
        .await
        .unwrap();

    let source = overview_of(&pool, listing_source_id).await;
    assert_eq!(source.mass_removal_confirmed_until, None);
    assert_eq!(source.mass_removal_confirmed_by, None);
    let unknown = ListingSourceId::new();
    assert!(matches!(
        repository
            .confirm_mass_removal(
                &unknown,
                ReviewActor::Human,
                MassRemovalConfirmationHours::try_from_hours(1).unwrap()
            )
            .await,
        Err(ReviewRepositoryError::ListingSourceNotFound(id)) if id == unknown
    ));
    assert!(matches!(
        repository
            .revoke_mass_removal_confirmation(&unknown, ReviewActor::Human)
            .await,
        Err(ReviewRepositoryError::ListingSourceNotFound(id)) if id == unknown
    ));
}

/// The source's episode of held mass removals and whether the scraper's own confirmation is
/// vetoed.
async fn mass_removal_episode(
    pool: &sqlx::PgPool,
    listing_source_id: ListingSourceId,
) -> (bool, bool) {
    sqlx::query_as(
        "SELECT mass_removal_held_since IS NOT NULL, mass_removal_self_confirmation_vetoed \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// An operator's revocation ends the source's episode of held mass removals and vetoes the
/// scraper's own confirmation, so revoking a self-confirmation is not undone by the scraper three
/// days later; an operator's confirmation ends the episode and lifts the veto.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_veto_the_scrapers_own_confirmation_once_an_operator_revokes_one() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    let hold_since_three_days = || async {
        sqlx::query(
            "UPDATE listing_sources \
             SET mass_removal_held_since = NOW() - INTERVAL '3 days', \
                 mass_removal_last_held = NOW(), mass_removal_live_pages = 40 \
             WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    };
    hold_since_three_days().await;

    repository
        .revoke_mass_removal_confirmation(&listing_source_id, ReviewActor::Human)
        .await
        .unwrap();

    assert_eq!(
        mass_removal_episode(&pool, listing_source_id).await,
        (false, true)
    );
    hold_since_three_days().await;

    repository
        .confirm_mass_removal(
            &listing_source_id,
            ReviewActor::Human,
            MassRemovalConfirmationHours::try_from_hours(1).unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        mass_removal_episode(&pool, listing_source_id).await,
        (false, false)
    );
}

/// The overview reports what the guard applies: a confirmation that ran out reads as none.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_list_an_expired_mass_removal_confirmation() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    sqlx::query(
        "UPDATE listing_sources \
         SET mass_removal_confirmed_until = NOW() - INTERVAL '1 second', \
             mass_removal_confirmed_by = 'HUMAN' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let source = overview_of(&pool, listing_source_id).await;

    assert_eq!(source.mass_removal_confirmed_until, None);
    assert_eq!(source.mass_removal_confirmed_by, None);
}

/// A source the crawler is working on right now is listed with the component and since when, and
/// the `activity` filter lists only the sources a component works on; a source nothing works on
/// carries neither.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_report_and_filter_the_sources_the_crawler_works_on_right_now() {
    let pool = get_postgres_client().await;
    let sources = [
        ListingSourceId::new(),
        ListingSourceId::new(),
        ListingSourceId::new(),
    ];
    for listing_source_id in sources {
        insert_listing_source(&pool, listing_source_id).await;
    }
    let work_locks = Arc::new(LocalLockManager::new());
    let reader =
        ListingSourceOverviewReader::new(pool.clone()).with_work_locks(Arc::clone(&work_locks));
    let list = |activity: Option<SourceActivity>| {
        let reader = reader.clone();
        async move {
            reader
                .list_listing_sources(&ListingSourceQuery {
                    activity,
                    ..ListingSourceQuery::default()
                })
                .await
                .unwrap()
        }
    };

    assert_eq!(list(Some(SourceActivity::Idle)).await.total, 3);
    let scraped_id = sources[0];
    let crawled_id = sources[1];
    let _scrape = WorkLock::try_acquire(&work_locks, WorkLockScope::Scraper, scraped_id).unwrap();
    let _crawl = WorkLock::try_acquire(&work_locks, WorkLockScope::Spider, crawled_id).unwrap();

    let ids =
        |page: &crawler::review::model::ListPage<crawler::review::model::ListingSourceOverview>| {
            let mut ids = page
                .items
                .iter()
                .map(|source| source.listing_source_id)
                .collect::<Vec<_>>();
            ids.sort_by_key(|id| id.to_string());
            ids
        };
    let all = list(None).await;
    assert_eq!(all.total, 3);
    let scraping = list(Some(SourceActivity::Scraping)).await;
    assert_eq!((scraping.total, ids(&scraping)), (1, vec![scraped_id]));
    let crawling = list(Some(SourceActivity::Crawling)).await;
    assert_eq!((crawling.total, ids(&crawling)), (1, vec![crawled_id]));
    let idle = list(Some(SourceActivity::Idle)).await;
    assert_eq!((idle.total, ids(&idle)), (1, vec![sources[2]]));
    let running = all
        .items
        .iter()
        .find(|source| source.listing_source_id == scraped_id)
        .expect("the scraped source is listed");
    let since = running.scraping_since.expect("scraping since");
    assert!(
        (OffsetDateTime::now_utc() - since).abs() < time::Duration::seconds(10),
        "{since}"
    );
    assert_eq!(running.crawling_since, None);
    let idle = all
        .items
        .iter()
        .find(|source| source.listing_source_id == sources[2])
        .expect("the idle source is listed");
    assert!(idle.scraping_since.is_none() && idle.crawling_since.is_none());
}

/// A crawl's sitemap sections replace those an earlier crawl recorded on a pending URL-pattern
/// review and keep the rest of its validation summary; a decided review keeps its summary.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_record_sitemap_sections_only_on_a_pending_url_pattern_review() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_listing_source(&pool, listing_source_id).await;
    set_crawl_root(&pool, listing_source_id, "sitemap-sections.example.com").await;
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "url_pattern_generation",
            UrlPatternDecision::inferred(Some(&Regex::new("/product/").unwrap())),
            &["https://sitemap-sections.example.com/product/1".to_owned()],
            None,
        )
        .await
        .unwrap();
    let section = |file: &str| SitemapSection {
        url: format!("https://sitemap-sections.example.com/{file}"),
        pages: 1,
        examples: vec!["https://sitemap-sections.example.com/product/1".to_owned()],
    };
    let summary = || async {
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .validation_summary
    };

    assert!(
        repository
            .record_sitemap_sections(review_id, &[section("page-sitemap.xml")])
            .await
            .unwrap()
    );
    assert!(
        repository
            .record_sitemap_sections(review_id, &[section("product-sitemap.xml")])
            .await
            .unwrap()
    );
    let recorded = summary().await;
    assert_eq!(
        sitemap_sections_of(&recorded),
        [section("product-sitemap.xml")]
    );
    assert_eq!(recorded["sample_count"], 1);
    assert_eq!(recorded["candidate_product_count"], 1);

    repository
        .reject_review(
            review_id,
            ReviewActor::Human,
            Some("not the catalogue"),
            None,
        )
        .await
        .unwrap();
    assert!(
        !repository
            .record_sitemap_sections(review_id, &[section("post-sitemap.xml")])
            .await
            .unwrap()
    );
    assert_eq!(summary().await, recorded);
}
