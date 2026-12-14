//! The review agents' decisions in `agent` authoring mode and a human's restore: the reviewer agent
//! approves and rejects, and the author agent never; the reviewer agent changes no candidate;
//! every approval names the candidate version it was based on; an agent approval passes the
//! four-eyes rule and the approval guard on the server's own live evaluation; the agents'
//! decisions of an hour are capped from the event trail; a review the agents sent back and forth
//! through needs-repair up to the cap waits for a human, who hands it back; and a human restores
//! what an approval replaced while it is still live.

use crawler::CrawlerReviewId;
use crawler::authoring::CrawlerAuthoringMode;
use crawler::review::agent_decisions::{AgentDecisionPolicy, AgentLimits};
use crawler::review::approval_guard::{FailedApprovalCheck, GuardedPage};
use crawler::review::approval_guard::{SelectorMatch, SurveyedRows};
use crawler::review::captured_identity_sample::SampledCapturedPage;
use crawler::review::model::{
    HandoverCategory, HandoverCause, HandoverReason, PAGE_ROLE_PRIMARY, PageSize,
    PendingReviewSummary, PendingReviewTotals, ReviewActor, ReviewEventAction, ReviewWaiting,
    STATUS_APPROVED, STATUS_PENDING_REVIEW, SampleLabelInput, SampleUrlLabel,
    SchemaReviewPageInput, SourceLabel, SourceLabelNote, SourceLabelRequest, UrlPatternDecision,
};
use crawler::review::page_coverage::IncompleteCoverage;
use crawler::review::readers::{
    ConsoleOverviewReader, ListingSourceDetailReader, ListingSourceOverviewReader, ReviewQuery,
    ReviewQueueReader,
};
use crawler::review::repository::{
    Approval, CrawlerReviewRepository, PendingReviewQuery, ReviewRepositoryError, SampleFetch,
};
use crawler::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crawler::scraper::css_selector::product_schema_repository::{
    ListingSourceProductSchemaRepository, ListingSourceProductSchemaRepositoryImpl,
};
use crawler::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crawler::scraper::css_selector::rule::{ExtractionCardinality, ExtractionKind, ExtractionRule};
use crawler::spider::classification::listing_rows::RowSurvey;
use crawler::spider::classification::product_url_pattern::ProductUrlPattern;
use crawler::spider::classification::url_classifier::UrlClassifier;
use listing_source_core::ListingSourceId;
use regex::Regex;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::num::NonZeroU32;
use std::time::Duration;
use test_api::*;
use time::OffsetDateTime;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

fn rule(selector: &str) -> ExtractionRule {
    ExtractionRule {
        selector: selector.into(),
        additional_selectors: vec![],
        extract: ExtractionKind::Text,
        cardinality: ExtractionCardinality::First,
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
        images: Some(ExtractionRule {
            selector: "img.product".into(),
            additional_selectors: vec![],
            extract: ExtractionKind::Attribute { name: "src".into() },
            cardinality: ExtractionCardinality::All,
        }),
        raw_attributes: Default::default(),
        sanitize: Default::default(),
    }
}

fn notice_template(text: &str) -> RemovedPageSchema {
    RemovedPageSchema {
        selector: "p.notice".into(),
        text: Some(text.to_owned()),
        regex: None,
    }
}

/// The product page the shop serves at `url`: a chair in stock, titled in an `h1`, or a sold
/// table titled in an `h2`, so a schema per template covers each and a review that holds both
/// tests a sold page.
fn shop_page(url: &str) -> String {
    let (slug, title_tag, state) = if url.contains("table") {
        ("table", "h2", "Sold")
    } else {
        ("chair", "h1", "In stock")
    };
    format!(
        "<html><body><span class=\"id\">{slug}</span><{title_tag}>{slug}</{title_tag}><span class=\"state\">{state}</span><img class=\"product\" src=\"{slug}.jpg\"></body></html>"
    )
}

fn page(slug: &str) -> SchemaReviewPageInput {
    let url = format!("https://example.com/products/{slug}");
    SchemaReviewPageInput {
        raw_html: shop_page(&url),
        url,
        role: PAGE_ROLE_PRIMARY.to_owned(),
    }
}

/// The decision policy of `agent` authoring mode with `limits`, as the crawler builds it.
fn agent_mode(limits: AgentLimits) -> AgentDecisionPolicy {
    AgentDecisionPolicy::new(CrawlerAuthoringMode::Agent, limits)
}

/// A repository of `agent` authoring mode taking the review agent's guarded decisions, at most
/// `max_decisions_per_hour`.
fn guarded(pool: &PgPool, max_decisions_per_hour: u32) -> CrawlerReviewRepository {
    CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(agent_mode(AgentLimits {
        max_decisions_per_hour: NonZeroU32::new(max_decisions_per_hour).unwrap_or(NonZeroU32::MIN),
        ..AgentLimits::default()
    }))
}

/// A crawl-enabled ListingSource crawled from `https://example.com/`.
async fn listing_source(pool: &PgPool) -> ListingSourceId {
    listing_source_on(pool, "example.com").await
}

/// A crawl-enabled ListingSource crawled from `https://{crawl_host}/`, a host no other
/// ListingSource may crawl.
async fn listing_source_on(pool: &PgPool, crawl_host: &str) -> ListingSourceId {
    let listing_source_id = ListingSourceId::new();
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
          crawl_root_url, crawl_host, created, updated) \
         VALUES ($1, 'Agent source', $2, TRUE, 'https://' || $3 || '/', $3, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(format!("agent-source-{}", listing_source_id.as_uuid()))
    .bind(crawl_host)
    .execute(pool)
    .await
    .unwrap();
    listing_source_id
}

async fn set_live_schemas(
    pool: &PgPool,
    listing_source_id: &ListingSourceId,
    schemas: &[ProductCssSelectorSchema],
) {
    sqlx::query(
        "INSERT INTO listing_source_product_schemas (listing_source_id, product_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW()) \
         ON CONFLICT (listing_source_id) DO UPDATE SET product_schema = EXCLUDED.product_schema",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!(schemas))
    .execute(pool)
    .await
    .unwrap();
}

async fn live_schemas(
    pool: &PgPool,
    listing_source_id: &ListingSourceId,
) -> Option<Vec<ProductCssSelectorSchema>> {
    ListingSourceProductSchemaRepositoryImpl::new(pool)
        .find_product_schema(listing_source_id)
        .await
        .unwrap()
        .map(|live| live.product_schemas)
}

async fn stored_removed_page_schemas(
    pool: &PgPool,
    listing_source_id: &ListingSourceId,
) -> Option<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT removed_page_schema FROM listing_source_removed_page_schemas \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn pending_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: &ListingSourceId,
    reason: &str,
    schemas: &[ProductCssSelectorSchema],
    pages: Vec<SchemaReviewPageInput>,
) -> CrawlerReviewId {
    repository
        .create_schema_review(listing_source_id, reason, schemas, pages, json!({}))
        .await
        .unwrap()
}

async fn version(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) -> i64 {
    repository.candidate_version(review_id).await.unwrap()
}

fn approval(expected_candidate_version: i64) -> Approval<'static> {
    Approval {
        expected_candidate_version,
        notes: Some("checked on the live pages"),
        incomplete_coverage: IncompleteCoverage::Refuse,
    }
}

/// Records that the console projected each of `urls` for the review, as an agent's
/// `inspect_page` does.
async fn inspect_pages(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    urls: &[String],
) {
    for url in urls {
        repository
            .record_inspected_page(review_id, &url.parse().unwrap(), true)
            .await
            .unwrap();
    }
}

/// The author agent's record that it inspected eight pages of the shop and found no sold page.
async fn record_no_sold_page(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) {
    let urls = [
        "chair", "lamp", "vase", "table", "mirror", "clock", "desk", "bench",
    ]
    .map(|slug| format!("https://example.com/products/{slug}"))
    .to_vec();
    inspect_pages(repository, review_id, &urls).await;
    repository
        .record_no_sold_page(
            review_id,
            ReviewActor::AgentAuthor,
            urls,
            "searched the listing and the sold section; no item is marked sold",
        )
        .await
        .unwrap();
}

/// Approves the review's current version as a human who confirmed its coverage, as the console
/// does.
async fn approve_as_human(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) {
    let expected_candidate_version = version(repository, review_id).await;
    let incomplete_coverage = match repository
        .approve_review(
            review_id,
            ReviewActor::Human,
            approval(expected_candidate_version),
        )
        .await
    {
        Ok(()) => return,
        Err(ReviewRepositoryError::IncompleteCoverage { coverage, .. }) => {
            IncompleteCoverage::Acknowledged(coverage)
        }
        Err(error) => panic!("human approval: {error}"),
    };
    repository
        .approve_review(
            review_id,
            ReviewActor::Human,
            Approval {
                incomplete_coverage,
                ..approval(expected_candidate_version)
            },
        )
        .await
        .unwrap();
}

/// Evaluates the review's candidate on its pages as the shop serves them, fetched at
/// `fetched_at`, and stores the matrix as a refresh does.
async fn store_live_matrix(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    fetched_at: OffsetDateTime,
) {
    let pages = repository
        .get_review_pages(review_id)
        .await
        .unwrap()
        .into_iter()
        .map(|page| {
            let html = shop_page(&page.url);
            (page, html)
        })
        .collect();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(review_id, pages, Vec::new(), Vec::new(), fetched_at)
        .await
        .unwrap();
    repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, evaluated)
        .await
        .unwrap();
}

async fn trail(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> Vec<(ReviewActor, ReviewEventAction)> {
    repository
        .get_review(review_id)
        .await
        .unwrap()
        .events
        .iter()
        .map(|event| (event.actor, event.action))
        .collect()
}

fn failed_checks(refusal: Result<(), ReviewRepositoryError>) -> Vec<FailedApprovalCheck> {
    match refusal {
        Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. }) => failed_checks
            .into_iter()
            .map(|check| match check {
                // The states are proven by the guard's unit tests, not by these scenarios.
                FailedApprovalCheck::NoSoldPageTested { .. } => {
                    FailedApprovalCheck::NoSoldPageTested {
                        states_seen: Vec::new(),
                    }
                }
                other => other,
            })
            .collect(),
        other => panic!("expected the approval guard to refuse: {other:?}"),
    }
}

/// An approval names the version its approver read: an edit made since is never approved
/// unseen, for a human as for the agent.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_an_approval_of_another_candidate_version_from_anyone() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            1,
            0,
            "title",
            Some(rule("h1.edited")),
        )
        .await
        .unwrap();

    for actor in [ReviewActor::Human, ReviewActor::AgentReviewer] {
        let refused = repository
            .approve_review(review_id, actor, approval(1))
            .await;
        assert!(
            matches!(
                refused,
                Err(ReviewRepositoryError::StaleCandidateVersion {
                    expected: 1,
                    current: 2,
                    ..
                })
            ),
            "{actor}: {refused:?}"
        );
    }
    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .status,
        STATUS_PENDING_REVIEW
    );
    assert_eq!(live_schemas(&pool, &listing_source_id).await, None);
}

/// Approval moves the review past the approved version, so an edit someone based on the pending
/// review is refused instead of rewriting the live schemas it never saw become live.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_an_edit_based_on_the_pending_review_once_it_is_approved() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let read_while_pending = version(&repository, review_id).await;

    approve_as_human(&repository, review_id).await;
    let edit = repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            read_while_pending,
            0,
            "title",
            Some(rule("h1.unseen")),
        )
        .await;

    assert!(
        matches!(
            edit,
            Err(ReviewRepositoryError::StaleCandidateVersion { current, .. })
                if current == read_while_pending + 1
        ),
        "{edit:?}"
    );
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1")])
    );
}

/// The guard's dry run changes nothing, so it reads the live schemas and the stored removed-page
/// templates without the row locks an approval holds, and answers while another transaction
/// holds them instead of queueing behind it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_answer_the_dry_run_while_another_transaction_locks_the_live_configuration() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    set_live_schemas(&pool, &listing_source_id, &[schema("h1")]).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM listing_source_product_schemas WHERE listing_source_id = $1 FOR UPDATE",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&mut *holder)
    .await
    .unwrap();

    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        repository.approval_failures(review_id),
    )
    .await;
    holder.rollback().await.unwrap();

    assert!(
        matches!(
            answer
                .as_ref()
                .map(|checks| checks.as_ref().map(Vec::as_slice)),
            Ok(Ok([FailedApprovalCheck::LiveMatrixMissing]))
        ),
        "{answer:?}"
    );
}

/// The agent approves only on the server's own live evaluation of exactly what goes live, of
/// every current review page, recent enough, with every page covered: never on an
/// acknowledgement, a missing, outdated or expired matrix, or a page no schema covers.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_the_agent_approval_only_once_a_current_live_matrix_passes_the_guard() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair"), page("table")],
    )
    .await;
    let pages = repository.get_review_pages(review_id).await.unwrap();
    let table = pages
        .iter()
        .find(|page| page.url.ends_with("table"))
        .unwrap();

    let without_matrix = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;
    let acknowledged = repository
        .approve_review(
            review_id,
            ReviewActor::AgentReviewer,
            Approval {
                incomplete_coverage: IncompleteCoverage::Acknowledged(
                    crawler::review::page_coverage::ReviewPageCoverage {
                        covered: 0,
                        removed: 0,
                        total: 2,
                        not_evaluated: 2,
                    },
                ),
                ..approval(1)
            },
        )
        .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    let uncovered = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;

    assert_eq!(
        failed_checks(without_matrix),
        vec![FailedApprovalCheck::LiveMatrixMissing]
    );
    assert!(
        matches!(
            repository
                .approval_failures(review_id)
                .await
                .unwrap()
                .as_slice(),
            [
                FailedApprovalCheck::PagesNotCovered { .. },
                FailedApprovalCheck::NoSoldPageTested { .. }
            ]
        ),
        "the dry run answers what the approval refused with"
    );
    assert!(
        matches!(
            acknowledged,
            Err(ReviewRepositoryError::AgentCoverageAcknowledgement)
        ),
        "{acknowledged:?}"
    );
    assert_eq!(
        failed_checks(uncovered),
        vec![
            FailedApprovalCheck::PagesNotCovered {
                pages: vec![GuardedPage {
                    review_page_id: table.review_page_id,
                    url: table.url.clone(),
                }],
            },
            FailedApprovalCheck::NoSoldPageTested {
                states_seen: Vec::new(),
            },
        ]
    );

    let edited = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            1,
            json!({ "schemas": [schema("h1"), schema("h2")] }),
        )
        .await
        .unwrap();
    let dropped = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(edited))
        .await;
    store_live_matrix(
        &repository,
        review_id,
        OffsetDateTime::now_utc() - Duration::from_secs(2 * 60 * 60),
    )
    .await;
    let expired = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(edited))
        .await;

    assert_eq!(
        failed_checks(dropped),
        vec![FailedApprovalCheck::LiveMatrixMissing]
    );
    assert!(
        matches!(
            failed_checks(expired).as_slice(),
            [FailedApprovalCheck::LiveMatrixExpired { .. }]
        ),
        "an evaluation older than the allowed age vouches for nothing"
    );
    assert!(
        matches!(
            repository
                .approval_failures(review_id)
                .await
                .unwrap()
                .as_slice(),
            [FailedApprovalCheck::LiveMatrixExpired { .. }]
        ),
        "the dry run says the same of an expired matrix"
    );
    assert_eq!(
        trail(&repository, review_id).await,
        vec![(ReviewActor::AgentAuthor, ReviewEventAction::CandidateEdited)]
    );

    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(edited))
        .await
        .unwrap();

    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(detail.review.status, STATUS_APPROVED);
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1"), schema("h2")])
    );
    let approved = detail.events.last().unwrap();
    assert_eq!(
        (approved.actor, approved.action),
        (ReviewActor::AgentReviewer, ReviewEventAction::Approved)
    );
    assert_eq!(
        approved.details["live_evaluation"]["candidate_version"],
        edited
    );
    assert_eq!(
        approved.details["coverage"],
        json!({ "covered": 2, "removed": 0, "total": 2, "not_evaluated": 0 })
    );
}

/// A candidate tested on no sold or unavailable page is approved only with the author's record
/// that it found none: recorded by the author agent or a human on a pending product-schema review,
/// on pages of the shop, and without moving the candidate or counting as authoring.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_the_approval_of_a_candidate_tested_on_no_sold_page_only_with_the_authors_record()
 {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    let shop = |slug: &str| format!("https://example.com/products/{slug}");
    // The eight distinct pages a record needs at least, `a` to `h`.
    let shops = |count: usize| {
        ["a", "b", "c", "d", "e", "f", "g", "h"][..count]
            .iter()
            .map(|slug| shop(slug))
            .collect::<Vec<_>>()
    };
    let record = |actor: ReviewActor, urls: Vec<String>| {
        repository.record_no_sold_page(review_id, actor, urls, "searched the listing")
    };

    let refused_approval = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;
    let reviewer = record(ReviewActor::AgentReviewer, shops(8)).await;
    let too_few = record(ReviewActor::AgentAuthor, shops(7)).await;
    let mut off_host_urls = shops(7);
    off_host_urls.push("https://elsewhere.example/c".to_owned());
    let off_host = record(ReviewActor::AgentAuthor, off_host_urls).await;

    assert_eq!(
        failed_checks(refused_approval),
        vec![FailedApprovalCheck::NoSoldPageTested {
            states_seen: Vec::new(),
        }]
    );
    assert!(
        matches!(
            reviewer,
            Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates)
        ),
        "{reviewer:?}"
    );
    assert!(
        matches!(too_few, Err(ReviewRepositoryError::NoSoldPageUrlCount)),
        "{too_few:?}"
    );
    assert!(
        matches!(
            off_host,
            Err(ReviewRepositoryError::ReviewPageUrlNotAllowed(_))
        ),
        "{off_host:?}"
    );
    let not_inspected = record(ReviewActor::AgentAuthor, shops(8)).await;
    assert!(
        matches!(
            &not_inspected,
            Err(ReviewRepositoryError::NoSoldPageUrlsNotInspected(urls)) if urls.len() == 8
        ),
        "{not_inspected:?}"
    );
    assert!(trail(&repository, review_id).await.is_empty());

    let mut inspected = shops(8);
    // Inspected in another spelling of the same page.
    inspected[1] = "http://www.example.com/products/b/".to_owned();
    inspect_pages(&repository, review_id, &inspected).await;
    let recorded = record(ReviewActor::AgentAuthor, shops(8)).await;
    assert_eq!(recorded.ok(), Some(8));
    assert_eq!(version(&repository, review_id).await, 1);
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await
        .unwrap();

    let detail = repository.get_review(review_id).await.unwrap();
    let recorded_event = &detail.events[0];
    assert_eq!(
        (recorded_event.actor, recorded_event.action),
        (
            ReviewActor::AgentAuthor,
            ReviewEventAction::NoSoldPageRecorded
        )
    );
    assert_eq!(recorded_event.details["checked_urls"], json!(shops(8)));
    assert_eq!(
        recorded_event.notes.as_deref(),
        Some("searched the listing")
    );
    assert_eq!(detail.review.status, STATUS_APPROVED);
}

/// Stores `url` as a product URL of the source whose listing was captured under
/// `captured_identity`.
async fn captured_product_url(
    pool: &PgPool,
    listing_source_id: &ListingSourceId,
    url: &str,
    captured_identity: &str,
) {
    sqlx::query(
        "INSERT INTO listing_source_urls \
         (listing_source_id, url, url_class, raw_source_record_key, last_source_listing_id) \
         VALUES ($1, $2, 'product', $2, $3)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url)
    .bind(captured_identity)
    .execute(pool)
    .await
    .unwrap();
}

/// The review's own pages were never captured, so only the sample of the source's other captured
/// product URLs, which a refresh draws and fetches with them, shows that the candidate's identity
/// rule derives another identity than the listings were captured under (#2983).
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_the_agent_approval_of_a_candidate_that_changes_the_captured_identities() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1"), schema("h2")],
        vec![page("chair"), page("table")],
    )
    .await;
    let lamp = "https://example.com/products/lamp";
    captured_product_url(&pool, &listing_source_id, lamp, "LAMP-7").await;
    captured_product_url(
        &pool,
        &listing_source_id,
        "https://example.com/products/chair",
        "chair",
    )
    .await;

    let sample = repository
        .captured_identity_sample_urls(review_id)
        .await
        .unwrap();
    assert_eq!(
        sample
            .iter()
            .map(|captured| (captured.url.as_str(), captured.captured_identity.as_str()))
            .collect::<Vec<_>>(),
        vec![(lamp, "LAMP-7")],
        "the sample leaves out the review's own pages"
    );
    let pages = repository
        .get_review_pages(review_id)
        .await
        .unwrap()
        .into_iter()
        .map(|page| {
            let html = shop_page(&page.url);
            (page, html)
        })
        .collect();
    let sampled = sample
        .into_iter()
        .map(|page| SampledCapturedPage {
            html: Some(shop_page(page.url.as_str())),
            page,
        })
        .collect();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages,
            sampled,
            Vec::new(),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, evaluated)
        .await
        .unwrap();

    let refused = failed_checks(
        repository
            .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
            .await,
    );

    let [
        FailedApprovalCheck::CapturedIdentityDiffers {
            sample_total,
            pages,
        },
    ] = refused.as_slice()
    else {
        panic!("expected only the captured identity check to fail: {refused:?}");
    };
    assert_eq!(*sample_total, 1);
    assert_eq!(
        (pages[0].url.as_str(), pages[0].captured_identity.as_str()),
        (lamp, "LAMP-7")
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
}

/// A listing captured under the hash of its URL, because its page showed no identity then, holds
/// no identity a rule could keep: the agents may approve a candidate that reads one from its page,
/// and the listing keeps its captured identity (#3222).
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_approve_a_candidate_that_reads_an_identity_from_a_listing_captured_under_its_url_hash()
 {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1"), schema("h2")],
        vec![page("chair"), page("table")],
    )
    .await;
    let lamp = "https://example.com/products/lamp";
    let url_hash: String = Sha256::digest(lamp.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    captured_product_url(&pool, &listing_source_id, lamp, &url_hash).await;

    let sample = repository
        .captured_identity_sample_urls(review_id)
        .await
        .unwrap();
    assert!(
        sample[0].captured_under_url_hash,
        "the sample recognises the URL-hash fallback: {sample:?}"
    );
    let pages = repository
        .get_review_pages(review_id)
        .await
        .unwrap()
        .into_iter()
        .map(|page| {
            let html = shop_page(&page.url);
            (page, html)
        })
        .collect();
    let sampled = sample
        .into_iter()
        .map(|page| SampledCapturedPage {
            html: Some(shop_page(page.url.as_str())),
            page,
        })
        .collect();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages,
            sampled,
            Vec::new(),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    repository
        .store_schema_matrix_if_current(review_id, ReviewActor::Human, evaluated)
        .await
        .unwrap();

    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await
        .unwrap();

    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .status,
        STATUS_APPROVED
    );
}

/// A review page whose listing was captured under the hash of its URL is no identity agreement
/// finding when the candidate reads an identity from it: the live matrix lists it apart and the
/// agents may approve; a review page captured under an identity its page showed still compares.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_a_review_page_captured_under_its_url_hash_apart_from_the_identity_findings() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1"), schema("h2")],
        vec![page("chair"), page("table")],
    )
    .await;
    let chair = "https://example.com/products/chair";
    let url_hash: String = Sha256::digest(chair.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    captured_product_url(&pool, &listing_source_id, chair, &url_hash).await;
    captured_product_url(
        &pool,
        &listing_source_id,
        "https://example.com/products/table",
        "T-1",
    )
    .await;
    let pages = repository
        .get_review_pages(review_id)
        .await
        .unwrap()
        .into_iter()
        .map(|page| {
            let html = shop_page(&page.url);
            (page, html)
        })
        .collect();

    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            pages,
            Vec::new(),
            Vec::new(),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();

    let findings_on = |slug: &str| -> Vec<String> {
        evaluated
            .matrix
            .candidates
            .iter()
            .flat_map(|candidate| &candidate.pages)
            .filter(|page| page.url.ends_with(slug))
            .flat_map(|page| page.identity_agreement_findings.as_slice())
            .map(|finding| format!("{:?}", finding.check))
            .collect()
    };
    assert_eq!(findings_on("chair"), Vec::<String>::new());
    assert_eq!(findings_on("table"), vec!["DiffersFromCapturedIdentity"]);
    let listed: Vec<(String, String)> = evaluated
        .matrix
        .url_hash_review_page_reads()
        .into_iter()
        .map(|(page, identity)| (page.captured_identity.clone(), identity))
        .collect();
    assert_eq!(listed, vec![(url_hash, "chair".to_owned())]);
}

/// A no-sold-page record stands until a human acts on the review: after a human's verdict hands
/// it back, the agents' approval needs a new record, and that record names only pages inspected
/// since then.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_a_no_sold_page_record_only_until_a_human_acts_on_the_review() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    record_no_sold_page(&repository, review_id).await;
    repository
        .request_repair(
            review_id,
            ReviewActor::Human,
            Some("the shop has a sold section"),
        )
        .await
        .unwrap();
    let urls = [
        "chair", "lamp", "vase", "table", "mirror", "clock", "desk", "bench",
    ]
    .map(|slug| format!("https://example.com/products/{slug}"))
    .to_vec();

    let handed_back = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;
    let inspected_before_the_human = repository
        .record_no_sold_page(
            review_id,
            ReviewActor::AgentAuthor,
            urls.clone(),
            "searched again",
        )
        .await;
    inspect_pages(&repository, review_id, &urls).await;
    repository
        .record_no_sold_page(review_id, ReviewActor::AgentAuthor, urls, "searched again")
        .await
        .unwrap();
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await
        .unwrap();

    assert_eq!(
        failed_checks(handed_back),
        vec![FailedApprovalCheck::NoSoldPageTested {
            states_seen: Vec::new(),
        }]
    );
    assert!(
        matches!(
            inspected_before_the_human,
            Err(ReviewRepositoryError::NoSoldPageUrlsNotInspected(_))
        ),
        "{inspected_before_the_human:?}"
    );
}

/// The author withdraws a no-sold-page record that no longer holds: the record stays in the trail
/// and no longer counts, so the agents' approval needs a review page that shows a sold page or a
/// new record. The reviewer agent may not withdraw it, and a review without a standing record
/// takes no withdrawal.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_stop_counting_a_no_sold_page_record_once_the_author_withdraws_it() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    let withdraw = |actor: ReviewActor, notes: &'static str| {
        repository.withdraw_no_sold_page(review_id, actor, notes)
    };

    let nothing_recorded = withdraw(ReviewActor::AgentAuthor, "a sold page exists").await;
    record_no_sold_page(&repository, review_id).await;
    let reviewer = withdraw(ReviewActor::AgentReviewer, "a sold page exists").await;
    let blank = withdraw(ReviewActor::AgentAuthor, "  ").await;
    withdraw(
        ReviewActor::AgentAuthor,
        "the reviewer found /products/sold-chair marked sold",
    )
    .await
    .unwrap();
    let withdrawn_twice = withdraw(ReviewActor::AgentAuthor, "a sold page exists").await;
    let refused_approval = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;
    record_no_sold_page(&repository, review_id).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await
        .unwrap();

    assert!(
        matches!(
            nothing_recorded,
            Err(ReviewRepositoryError::NoSoldPageRecordToWithdraw(_))
        ),
        "{nothing_recorded:?}"
    );
    assert!(
        matches!(
            reviewer,
            Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates)
        ),
        "{reviewer:?}"
    );
    assert!(
        matches!(
            blank,
            Err(ReviewRepositoryError::InvalidNoSoldPageWithdrawalNote)
        ),
        "{blank:?}"
    );
    assert!(
        matches!(
            withdrawn_twice,
            Err(ReviewRepositoryError::NoSoldPageRecordToWithdraw(_))
        ),
        "{withdrawn_twice:?}"
    );
    assert_eq!(
        failed_checks(refused_approval),
        vec![FailedApprovalCheck::NoSoldPageTested {
            states_seen: Vec::new(),
        }]
    );
    assert_eq!(
        trail(&repository, review_id)
            .await
            .into_iter()
            .filter(|(_, action)| matches!(
                action,
                ReviewEventAction::NoSoldPageRecorded | ReviewEventAction::NoSoldPageWithdrawn
            ))
            .collect::<Vec<_>>(),
        [
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::NoSoldPageRecorded
            ),
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::NoSoldPageWithdrawn
            ),
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::NoSoldPageRecorded
            ),
        ]
    );
}

/// A legacy single-schema append review makes exactly its candidate live, so its live matrix
/// evaluates that candidate and a live list changed since the evaluation does not outdate it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_evaluate_and_approve_exactly_the_candidate_of_a_legacy_append_review() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    set_live_schemas(&pool, &listing_source_id, &[schema("h2")]).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "append_schema_generation",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;

    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    record_no_sold_page(&repository, review_id).await;
    set_live_schemas(&pool, &listing_source_id, &[schema("h2.changed")]).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await
        .unwrap();

    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1")])
    );
}

/// The agent's approvals plus rejections of an hour are capped from the event trail, so a new
/// repository, as after a restart, counts the same decisions; humans keep deciding.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_cap_the_agent_decisions_of_an_hour_from_the_event_trail() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 2);
    let mut reviews = Vec::new();
    for index in 0..4 {
        let listing_source_id = listing_source_on(&pool, &format!("shop-{index}.example")).await;
        reviews.push(
            pending_review(
                &repository,
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1")],
                vec![page("chair")],
            )
            .await,
        );
    }

    for review_id in &reviews[..2] {
        repository
            .reject_review(
                *review_id,
                ReviewActor::AgentReviewer,
                Some("not a shop page"),
                None,
            )
            .await
            .unwrap();
    }
    let rejection = repository
        .reject_review(
            reviews[2],
            ReviewActor::AgentReviewer,
            Some("not a shop page"),
            None,
        )
        .await;
    let approval_after_restart = guarded(&pool, 2)
        .approve_review(reviews[3], ReviewActor::AgentReviewer, approval(1))
        .await;

    for refused in [rejection, approval_after_restart] {
        assert!(
            matches!(
                refused,
                Err(ReviewRepositoryError::AgentDecisionLimitReached { limit: 2, retry_after })
                    if retry_after > Duration::from_secs(3500)
                        && retry_after <= Duration::from_secs(3600)
            ),
            "{refused:?}"
        );
    }
    assert!(trail(&repository, reviews[2]).await.is_empty());
    repository
        .reject_review(reviews[2], ReviewActor::Human, None, None)
        .await
        .unwrap();
}

/// Concurrent agent decisions count one after the other, so together they never exceed the
/// cap: each counts the decisions the ones before it committed.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_never_exceed_the_hourly_cap_with_concurrent_agent_decisions() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 2);
    let mut reviews = Vec::new();
    for index in 0..5 {
        let listing_source_id =
            listing_source_on(&pool, &format!("concurrent-{index}.example")).await;
        reviews.push(
            pending_review(
                &repository,
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1")],
                vec![page("chair")],
            )
            .await,
        );
    }

    let decisions = futures::future::join_all(reviews.iter().map(|review_id| {
        let repository = repository.clone();
        let review_id = *review_id;
        tokio::spawn(async move {
            repository
                .reject_review(
                    review_id,
                    ReviewActor::AgentReviewer,
                    Some("not a shop page"),
                    None,
                )
                .await
        })
    }))
    .await;

    let (mut taken, mut capped) = (0, 0);
    for decision in decisions {
        match decision.unwrap_or_else(|error| panic!("decision task: {error}")) {
            Ok(()) => taken += 1,
            Err(ReviewRepositoryError::AgentDecisionLimitReached { limit: 2, .. }) => capped += 1,
            Err(error) => panic!("unexpected refusal: {error}"),
        }
    }
    assert_eq!((taken, capped), (2, 3));
    let recorded: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM crawler_review_events WHERE actor = 'AGENT_REVIEWER' AND action = 'REJECTED'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, 2);
}

/// A human restores the schema list and removed-page templates an agent approval replaced,
/// re-queues the pages waiting on a review as the approval did, and records it; the agent cannot
/// restore, and an approval is restored once.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_restore_what_an_agent_approval_replaced() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    set_live_schemas(&pool, &listing_source_id, &[schema("h1.old")]).await;
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!([notice_template("sold")]))
    .execute(&pool)
    .await
    .unwrap();
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1.old")],
        vec![page("chair")],
    )
    .await;
    let edited = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            1,
            json!({ "schemas": [schema("h1")], "removed_page_schemas": [] }),
        )
        .await
        .unwrap();
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    record_no_sold_page(&repository, review_id).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(edited))
        .await
        .unwrap();
    let waiting_url = "https://example.com/products/waiting";
    sqlx::query(
        "INSERT INTO listing_source_urls \
         (listing_source_id, url, url_class, raw_source_record_key, last_error_kind, \
          next_retry_at, schema_review_waited_on, schema_review_wait_streak) \
         VALUES ($1, $2, 'product', $2, 'PendingSchemaReview', NOW() + INTERVAL '1 hour', $3, 1)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(waiting_url)
    .bind(uuid::Uuid::now_v7())
    .execute(&pool)
    .await
    .unwrap();

    let by_agents = [
        repository
            .restore_approval(review_id, ReviewActor::AgentReviewer, None)
            .await,
        repository
            .restore_approval(review_id, ReviewActor::AgentAuthor, None)
            .await,
    ];
    repository
        .restore_approval(
            review_id,
            ReviewActor::Human,
            Some("agent schema misses sold pages"),
        )
        .await
        .unwrap();
    let again = repository
        .restore_approval(review_id, ReviewActor::Human, None)
        .await;

    for by_agent in by_agents {
        assert!(
            matches!(by_agent, Err(ReviewRepositoryError::RestoreNeedsHuman)),
            "{by_agent:?}"
        );
    }
    assert!(
        matches!(again, Err(ReviewRepositoryError::ApprovalAlreadyRestored(id)) if id == review_id),
        "{again:?}"
    );
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1.old")])
    );
    assert_eq!(
        stored_removed_page_schemas(&pool, &listing_source_id).await,
        Some(json!([notice_template("sold")]))
    );
    let (next_retry_at, last_error_kind): (Option<OffsetDateTime>, Option<String>) =
        sqlx::query_as(
            "SELECT next_retry_at, last_error_kind FROM listing_source_urls WHERE url = $1",
        )
        .bind(waiting_url)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((next_retry_at, last_error_kind), (None, None));
    let events = repository.get_review(review_id).await.unwrap().events;
    let (approval_event, restore_event) = (&events[events.len() - 2], &events[events.len() - 1]);
    assert_eq!(
        (approval_event.actor, approval_event.action),
        (ReviewActor::AgentReviewer, ReviewEventAction::Approved)
    );
    assert_eq!(
        (restore_event.actor, restore_event.action),
        (ReviewActor::Human, ReviewEventAction::Restored)
    );
    assert_eq!(
        restore_event.notes.as_deref(),
        Some("agent schema misses sold pages")
    );
    assert_eq!(
        restore_event.details,
        json!({
            "restored_event_id": approval_event.event_id,
            "replaced_product_schemas": [schema("h1")],
            "replaced_removed_page_schemas": [],
        })
    );
}

/// A restore never overwrites a newer change: once the live schemas changed after the approval,
/// it is refused and changes nothing. An approval that replaced no live list restores to none.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_restoring_over_a_newer_live_change_and_restore_no_list_to_none() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let edited_source = listing_source_on(&pool, "edited.example").await;
    let edited_review = pending_review(
        &repository,
        &edited_source,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    approve_as_human(&repository, edited_review).await;
    repository
        .update_schema_field(
            edited_review,
            ReviewActor::Human,
            version(&repository, edited_review).await,
            0,
            "title",
            Some(rule("h1.live")),
        )
        .await
        .unwrap();

    let refused = repository
        .restore_approval(edited_review, ReviewActor::Human, None)
        .await;

    assert!(
        matches!(
            refused,
            Err(ReviewRepositoryError::LiveConfigurationChangedSinceApproval(id)) if id == edited_review
        ),
        "{refused:?}"
    );
    let mut live_edit = schema("h1");
    live_edit.title = Some(rule("h1.live"));
    assert_eq!(
        live_schemas(&pool, &edited_source).await,
        Some(vec![live_edit])
    );

    let first_source = listing_source_on(&pool, "first.example").await;
    let first_review = pending_review(
        &repository,
        &first_source,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    approve_as_human(&repository, first_review).await;
    repository
        .restore_approval(first_review, ReviewActor::Human, None)
        .await
        .unwrap();

    assert_eq!(live_schemas(&pool, &first_source).await, None);
}

/// The removed-page templates are part of what an approval made live: once another writer
/// stored a template after the approval, a restore is refused and leaves both lists alone.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_restoring_once_the_stored_removed_page_templates_changed() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = listing_source(&pool).await;
    set_live_schemas(&pool, &listing_source_id, &[schema("h1.old")]).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    approve_as_human(&repository, review_id).await;
    sqlx::query(
        "INSERT INTO listing_source_removed_page_schemas (listing_source_id, removed_page_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!([notice_template("sold")]))
    .execute(&pool)
    .await
    .unwrap();

    let refused = repository
        .restore_approval(review_id, ReviewActor::Human, None)
        .await;

    assert!(
        matches!(
            refused,
            Err(ReviewRepositoryError::LiveConfigurationChangedSinceApproval(id)) if id == review_id
        ),
        "{refused:?}"
    );
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1")])
    );
    assert_eq!(
        stored_removed_page_schemas(&pool, &listing_source_id).await,
        Some(json!([notice_template("sold")]))
    );
    assert_eq!(
        trail(&repository, review_id).await,
        vec![(ReviewActor::Human, ReviewEventAction::Approved)]
    );
}

/// A restore of a URL-pattern approval brings back the source's decision and classifies the
/// source's stored URLs with it again, as the approval did with its own.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_restore_the_url_pattern_an_approval_replaced() {
    let pool = get_postgres_client().await;
    let repository = CrawlerReviewRepository::new(pool.clone());
    let listing_source_id = listing_source(&pool).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern = '/old/', url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (url, class) in [
        ("https://example.com/old/1", "product"),
        ("https://example.com/new/1", "other"),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, url_class, raw_source_record_key) \
             VALUES ($1, $2, $3, $2)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(url)
        .bind(class)
        .execute(&pool)
        .await
        .unwrap();
    }
    let review_id = repository
        .create_url_pattern_review(
            &listing_source_id,
            "manual_url_pattern_required",
            UrlPatternDecision::inferred(Some(&Regex::new("/new/").unwrap())),
            &["https://example.com/new/1".to_owned()],
            Some(&ProductUrlPattern::parse("/old/").unwrap()),
        )
        .await
        .unwrap();
    let classes = || async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT url, url_class FROM listing_source_urls \
             WHERE listing_source_id = $1 ORDER BY url",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let decision = || async {
        sqlx::query_as::<_, (Option<String>, String)>(
            "SELECT url_pattern, url_pattern_state FROM listing_sources \
             WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    approve_as_human(&repository, review_id).await;
    assert_eq!(
        decision().await,
        (Some("/new/".to_owned()), "MATCHED".to_owned())
    );
    repository
        .restore_approval(review_id, ReviewActor::Human, None)
        .await
        .unwrap();

    assert_eq!(
        decision().await,
        (Some("/old/".to_owned()), "MATCHED".to_owned())
    );
    assert_eq!(
        classes().await,
        vec![
            ("https://example.com/new/1".to_owned(), "other".to_owned()),
            ("https://example.com/old/1".to_owned(), "product".to_owned()),
        ]
    );
    assert_eq!(
        trail(&repository, review_id).await,
        vec![
            (ReviewActor::Human, ReviewEventAction::Approved),
            (ReviewActor::Human, ReviewEventAction::Restored),
        ]
    );
}

/// The crawl host of a shop whose name the keyword heuristic reads as a category.
const SHOP: &str = "antique-shop.example";

/// The URL of `path` on [`SHOP`].
fn shop_url(path: &str) -> String {
    format!("https://{SHOP}{path}")
}

const ITEM_PATHS: [&str; 3] = ["/item/oak-chair", "/item/pine-table", "/item/brass-lamp"];
const OTHER_PATHS: [&str; 3] = ["/item-category/chairs", "/shop", "/impressum"];

/// A pending, undecided URL-pattern review of [`SHOP`] whose sample holds its item pages and its
/// other pages, the crawl that stored them having stored them unclassified.
async fn shop_url_pattern_review(
    pool: &PgPool,
    repository: &CrawlerReviewRepository,
) -> (ListingSourceId, CrawlerReviewId) {
    let listing_source_id = listing_source_on(pool, SHOP).await;
    let sample: Vec<String> = ITEM_PATHS
        .iter()
        .chain(&OTHER_PATHS)
        .map(|path| shop_url(path))
        .collect();
    for url in &sample {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, url_class, raw_source_record_key) \
             VALUES ($1, $2, 'other', $2)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(url)
        .execute(pool)
        .await
        .unwrap();
    }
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
    (listing_source_id, review_id)
}

fn label(path: &str, label: SampleUrlLabel) -> SampleLabelInput {
    SampleLabelInput {
        url: shop_url(path),
        label,
        reason: "seen on the page".to_owned(),
    }
}

/// The shop's item pages labelled `PRODUCT` and its other pages `NOT_PRODUCT`.
fn shop_labels() -> Vec<SampleLabelInput> {
    ITEM_PATHS
        .iter()
        .map(|path| label(path, SampleUrlLabel::Product))
        .chain(
            OTHER_PATHS
                .iter()
                .map(|path| label(path, SampleUrlLabel::NotProduct)),
        )
        .collect()
}

/// Stages `pattern` as the decision of the review at `expected_candidate_version` as `actor`, and
/// returns the candidate version after it.
async fn decide(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    expected_candidate_version: i64,
    pattern: &str,
) -> i64 {
    repository
        .update_candidate_payload(
            review_id,
            actor,
            expected_candidate_version,
            json!({ "decision": { "type": "PATTERN", "value": pattern }, "current_pattern": null }),
        )
        .await
        .unwrap()
}

async fn candidate_sample_labels(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> serde_json::Value {
    repository
        .get_review(review_id)
        .await
        .unwrap()
        .review
        .candidate_payload["sample_labels"]
        .clone()
}

/// Only the author agent and humans label a pending review's sample, each label change based on
/// the candidate version it read, bumping it and recorded as the candidate edit of its actor, the
/// authoring change the four-eyes rule counts. The reviewer agent labels nothing, a label names
/// only a URL on the review source's crawl host, and a decided review's labels stay.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_let_only_the_author_agent_and_humans_label_the_sample_of_a_pending_review() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let (_, review_id) = shop_url_pattern_review(&pool, &repository).await;

    let by_reviewer = repository
        .set_sample_labels(review_id, ReviewActor::AgentReviewer, 1, shop_labels())
        .await;
    let outside = repository
        .set_sample_labels(
            review_id,
            ReviewActor::AgentAuthor,
            1,
            vec![SampleLabelInput {
                url: "https://elsewhere.example/item/oak-chair".to_owned(),
                ..label("/item/oak-chair", SampleUrlLabel::Product)
            }],
        )
        .await;
    let by_author = repository
        .set_sample_labels(review_id, ReviewActor::AgentAuthor, 1, shop_labels())
        .await
        .unwrap();
    let stale = repository
        .set_sample_labels(review_id, ReviewActor::AgentAuthor, 1, shop_labels())
        .await;
    let mut relabelled = shop_labels();
    relabelled.pop();
    let by_human = repository
        .set_sample_labels(review_id, ReviewActor::Human, by_author, relabelled)
        .await
        .unwrap();
    decide(
        &repository,
        review_id,
        ReviewActor::Human,
        by_human,
        "/item/[^/]+$",
    )
    .await;
    approve_as_human(&repository, review_id).await;
    let decided_version = version(&repository, review_id).await;
    let by_author_after = repository
        .set_sample_labels(
            review_id,
            ReviewActor::AgentAuthor,
            decided_version,
            shop_labels(),
        )
        .await;
    let by_human_after = repository
        .set_sample_labels(
            review_id,
            ReviewActor::Human,
            decided_version,
            shop_labels(),
        )
        .await;

    assert!(
        matches!(
            by_reviewer,
            Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates)
        ),
        "{by_reviewer:?}"
    );
    assert!(
        matches!(
            &outside,
            Err(ReviewRepositoryError::SampleLabelUrlNotAllowed(url))
                if url == "https://elsewhere.example/item/oak-chair"
        ),
        "{outside:?}"
    );
    assert_eq!((by_author, by_human), (2, 3));
    assert!(
        matches!(
            stale,
            Err(ReviewRepositoryError::StaleCandidateVersion {
                expected: 1,
                current: 2,
                ..
            })
        ),
        "{stale:?}"
    );
    assert!(
        matches!(
            by_author_after,
            Err(ReviewRepositoryError::AgentMayChangeOnlyPendingReviews(_))
        ),
        "{by_author_after:?}"
    );
    assert!(
        matches!(by_human_after, Err(ReviewRepositoryError::NotPending(_))),
        "{by_human_after:?}"
    );
    let detail = repository.get_review(review_id).await.unwrap();
    let labels = detail.review.candidate_payload["sample_labels"]["labels"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(labels.len(), 5, "the human's labels are the candidate's");
    let edits: Vec<_> = detail
        .events
        .iter()
        .map(|event| {
            (
                event.actor,
                event.action,
                event.candidate_version,
                event.details["sample_labels"].clone(),
            )
        })
        .collect();
    assert_eq!(
        edits[..2],
        [
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::CandidateEdited,
                2,
                json!({ "product": 3, "not_product": 3 }),
            ),
            (
                ReviewActor::Human,
                ReviewEventAction::CandidateEdited,
                3,
                json!({ "product": 3, "not_product": 2 }),
            ),
        ]
    );
    assert_eq!(
        trail(&repository, review_id).await[2..],
        [
            (ReviewActor::Human, ReviewEventAction::CandidateEdited),
            (ReviewActor::Human, ReviewEventAction::Approved),
        ]
    );
    assert!(ReviewEventAction::CHANGES_CANDIDATE.contains(&ReviewEventAction::CandidateEdited));
}

/// The labels change only through the sample labels: a decision edit keeps them, and one that
/// names other labels is refused rather than losing them.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_sample_labels_when_the_decision_changes() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let (_, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let labelled = repository
        .set_sample_labels(review_id, ReviewActor::AgentAuthor, 1, shop_labels())
        .await
        .unwrap();
    let labels = candidate_sample_labels(&repository, review_id).await;

    let decided = decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        labelled,
        "/item/[^/]+$",
    )
    .await;
    let with_other_labels = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            decided,
            json!({
                "decision": { "type": "PATTERN", "value": "/item/" },
                "current_pattern": null,
                "sample_labels": { "labelled_at": "2026-01-01T00:00:00Z", "labels": [] },
            }),
        )
        .await;
    let with_the_same_labels = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            decided,
            json!({
                "decision": { "type": "PATTERN", "value": "/item/" },
                "current_pattern": null,
                "sample_labels": labels,
            }),
        )
        .await;

    assert_eq!(decided, labelled + 1);
    assert!(
        matches!(
            with_other_labels,
            Err(ReviewRepositoryError::SampleLabelsChangedThroughCandidate)
        ),
        "{with_other_labels:?}"
    );
    assert_eq!(with_the_same_labels.ok(), Some(decided + 1));
    assert_eq!(
        candidate_sample_labels(&repository, review_id).await,
        labels
    );
}

/// A probe fetch recorded before the console read the page's product markup is no evidence
/// either way, so it is due again rather than read as a page without markup.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_fetch_a_probe_again_whose_recorded_fetch_predates_the_markup_reading() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let (_, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let version = repository
        .get_review(review_id)
        .await
        .unwrap()
        .review
        .candidate_version;
    decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        version,
        "/item/",
    )
    .await;
    record_fetches_without_redirect(&repository, review_id).await;
    assert!(
        repository
            .redirect_probes_due(review_id)
            .await
            .unwrap()
            .urls
            .is_empty()
    );

    sqlx::query(
        "UPDATE crawler_review_urls SET redirect_target_describes_one_product = NULL \
         WHERE review_id = $1",
    )
    .bind(review_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    assert!(
        !repository
            .redirect_probes_due(review_id)
            .await
            .unwrap()
            .urls
            .is_empty()
    );
}

/// Records, as the console's fetch before an agent approval does, that each sample URL whose
/// redirect the guard reads for the review's current candidate led to itself.
async fn record_fetches_without_redirect(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) {
    let due = repository
        .redirect_probes_due(review_id)
        .await
        .unwrap_or_else(|error| panic!("read the redirect probe URLs: {error}"));
    for url in due.urls {
        repository
            .record_sample_redirect(
                review_id,
                &SampleFetch {
                    url: &url,
                    final_url: &url,
                    describes_one_product: false,
                    rows: None,
                    selector_match: None,
                },
            )
            .await
            .unwrap_or_else(|error| panic!("record a sample URL's fetch: {error}"));
    }
}

/// In `agent` mode the reviewer agent approves a URL pattern on the local checks alone, never on
/// labels or on what the crawler guesses: a pattern that takes none or all of the review's stored
/// sample, or made-up paths, is refused, one that takes some of it is approved without a label, and the approval
/// classifies the source's URLs by the pattern alone.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_the_agent_url_pattern_approval_only_when_the_pattern_takes_some_of_the_sample()
{
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20)
        .with_url_classifier(UrlClassifier::for_authoring(CrawlerAuthoringMode::Agent));
    let (listing_source_id, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let reviewer_approves = |expected_candidate_version: i64| {
        let repository = repository.clone();
        async move {
            record_fetches_without_redirect(&repository, review_id).await;
            repository
                .approve_review(
                    review_id,
                    ReviewActor::AgentReviewer,
                    approval(expected_candidate_version),
                )
                .await
        }
    };

    let undecided = reviewer_approves(1).await;
    let takes_all = decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        1,
        "^https://",
    )
    .await;
    let every_url = reviewer_approves(takes_all).await;
    let takes_none = decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        takes_all,
        "/produkt/[^/]+$",
    )
    .await;
    let no_url = reviewer_approves(takes_none).await;
    let fitting = decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        takes_none,
        "/item/[^/]+$",
    )
    .await;
    reviewer_approves(fitting).await.unwrap();

    assert_eq!(
        failed_checks(undecided),
        vec![FailedApprovalCheck::CandidateUndecided]
    );
    assert_eq!(
        failed_checks(every_url),
        vec![
            FailedApprovalCheck::PatternMatchesEverySampleUrl { sample_total: 6 },
            FailedApprovalCheck::PatternTakesProbePaths {
                paths: vec![
                    "/",
                    "/aurahistoriaprobe",
                    "/aura-historia-probe",
                    "/aurahistoriaprobe/aurahistoriaprobe",
                    "/aura-historia-probe/aurahistoriaprobe",
                    "/aurahistoriaprobe/aurahistoriaprobe/aurahistoriaprobe",
                    "/aura-historia-probe?aura-historia=probe",
                ],
            },
        ]
    );
    assert_eq!(
        failed_checks(no_url),
        vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 6 }]
    );
    let mut classes: Vec<(String, String)> = sqlx::query_as(
        "SELECT url, url_class FROM listing_source_urls WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    classes.sort();
    let mut expected: Vec<(String, String)> = ITEM_PATHS
        .iter()
        .map(|path| (shop_url(path), "product".to_owned()))
        .chain(
            OTHER_PATHS
                .iter()
                .map(|path| (shop_url(path), "other".to_owned())),
        )
        .collect();
    expected.sort();
    assert_eq!(classes, expected);
    let events = repository.get_review(review_id).await.unwrap().events;
    let approved = events.last().unwrap();
    assert_eq!(
        (approved.actor, approved.action),
        (ReviewActor::AgentReviewer, ReviewEventAction::Approved)
    );
}

/// A label change is an authoring change: an agent whose own candidate edit changed the labels of
/// the version it approves is refused, however consistent the labels. No route lets the reviewer
/// agent label, so its label change is recorded here as the event the labels record.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_the_approval_of_an_agent_that_changed_the_labels_it_approves() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let (_, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let labelled = repository
        .set_sample_labels(review_id, ReviewActor::Human, 1, shop_labels())
        .await
        .unwrap();
    let decided = decide(
        &repository,
        review_id,
        ReviewActor::Human,
        labelled,
        "/item/[^/]+$",
    )
    .await;
    sqlx::query(
        "INSERT INTO crawler_review_events \
         (event_id, review_id, actor, action, candidate_version, details) \
         VALUES ($1, $2, 'AGENT_REVIEWER', 'CANDIDATE_EDITED', $3, \
                 '{\"sample_labels\": {\"product\": 3, \"not_product\": 3}}')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(review_id.as_uuid())
    .bind(labelled)
    .execute(&pool)
    .await
    .unwrap();

    let own_labels = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(decided))
        .await;

    assert_eq!(
        failed_checks(own_labels),
        vec![FailedApprovalCheck::ApproverIsAuthor]
    );
}

/// The reviewer agent only judges: every change of what a review approves, its candidate, a
/// schema field, a removed-page declaration or a page, is refused before anything is fetched or
/// stored, and records nothing; its needs-repair verdict is taken.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_every_candidate_change_of_the_reviewer_agent_without_an_event() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let added_url = url::Url::parse("https://example.com/products/table").unwrap();
    let added = repository
        .add_reviewer_page(
            review_id,
            ReviewActor::AgentAuthor,
            &added_url,
            &added_url,
            &shop_page(added_url.as_str()),
        )
        .await
        .unwrap();
    let other_url = url::Url::parse("https://example.com/products/other").unwrap();

    let refusals = [
        repository
            .update_candidate_payload(
                review_id,
                ReviewActor::AgentReviewer,
                1,
                json!({ "schemas": [schema("h1.reviewer")] }),
            )
            .await
            .map(|_| ()),
        repository
            .update_candidate_payload(
                review_id,
                ReviewActor::AgentReviewer,
                1,
                json!({ "schemas": [schema("h1")], "removed_page_schemas": [notice_template("sold")] }),
            )
            .await
            .map(|_| ()),
        repository
            .update_schema_field(
                review_id,
                ReviewActor::AgentReviewer,
                1,
                0,
                "title",
                Some(rule("h1.reviewer")),
            )
            .await
            .map(|_| ()),
        repository
            .check_reviewer_page_target(review_id, ReviewActor::AgentReviewer, &other_url)
            .await,
        repository
            .add_reviewer_page(
                review_id,
                ReviewActor::AgentReviewer,
                &other_url,
                &other_url,
                &shop_page(other_url.as_str()),
            )
            .await
            .map(|_| ()),
        repository
            .remove_reviewer_page(added.review_page_id, ReviewActor::AgentReviewer)
            .await,
    ];
    repository
        .request_repair(
            review_id,
            ReviewActor::AgentReviewer,
            Some("the table page needs its own schema"),
        )
        .await
        .unwrap();

    for refusal in &refusals {
        assert!(
            matches!(
                refusal,
                Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates)
            ),
            "{refusals:?}"
        );
    }
    let detail = repository.get_review(review_id).await.unwrap();
    assert_eq!(detail.review.candidate_version, 1);
    assert_eq!(detail.pages.len(), 2);
    assert_eq!(
        trail(&repository, review_id).await,
        vec![
            (ReviewActor::AgentAuthor, ReviewEventAction::PageAdded),
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
        ]
    );
}

/// The author agent stages for the reviewer agent or a human to decide: its approval and
/// rejection are refused whatever the review holds, and record nothing.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_every_verdict_of_the_author_agent() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;

    let approved = repository
        .approve_review(review_id, ReviewActor::AgentAuthor, approval(1))
        .await;
    let rejected = repository
        .reject_review(
            review_id,
            ReviewActor::AgentAuthor,
            Some("not a shop page"),
            None,
        )
        .await;

    for refusal in [approved, rejected] {
        assert!(
            matches!(refusal, Err(ReviewRepositoryError::AuthorMayNotDecide)),
            "{refusal:?}"
        );
    }
    assert_eq!(
        repository
            .get_review(review_id)
            .await
            .unwrap()
            .review
            .status,
        STATUS_PENDING_REVIEW
    );
    assert!(trail(&repository, review_id).await.is_empty());
}

/// Four eyes: the reviewer agent approves the version the author agent staged once it evaluated
/// it live; an edit the author makes after that evaluation is approved only as the new version,
/// on a new evaluation.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_the_reviewer_approval_only_of_the_author_version_it_evaluated() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1.wrong")],
        vec![page("chair")],
    )
    .await;
    let staged = repository
        .update_schema_field(
            review_id,
            ReviewActor::AgentAuthor,
            1,
            0,
            "title",
            Some(rule("h2")),
        )
        .await
        .unwrap();
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    let edited_after_evaluation = repository
        .update_schema_field(
            review_id,
            ReviewActor::AgentAuthor,
            staged,
            0,
            "title",
            Some(rule("h1")),
        )
        .await
        .unwrap();

    let evaluated_version = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    let unevaluated_version = repository
        .approve_review(
            review_id,
            ReviewActor::AgentReviewer,
            approval(edited_after_evaluation),
        )
        .await;
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;
    record_no_sold_page(&repository, review_id).await;
    repository
        .approve_review(
            review_id,
            ReviewActor::AgentReviewer,
            approval(edited_after_evaluation),
        )
        .await
        .unwrap();

    assert!(
        matches!(
            evaluated_version,
            Err(ReviewRepositoryError::StaleCandidateVersion { expected, current, .. })
                if expected == staged && current == edited_after_evaluation
        ),
        "{evaluated_version:?}"
    );
    assert_eq!(
        failed_checks(unevaluated_version),
        vec![FailedApprovalCheck::LiveMatrixMissing]
    );
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1")])
    );
    assert_eq!(
        trail(&repository, review_id).await,
        vec![
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::SchemaFieldEdited
            ),
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::SchemaFieldEdited
            ),
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::NoSoldPageRecorded
            ),
            (ReviewActor::AgentReviewer, ReviewEventAction::Approved),
        ]
    );
}

/// No agent approves its own work: an agent that changed the candidate version it approves, or
/// its pages, is refused with `APPROVER_IS_AUTHOR` however well the version passes the guard,
/// while a human approves the same version. No route lets the reviewer agent change a candidate,
/// so its change is recorded here as an event of its own.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_an_agent_approval_of_a_version_the_approving_agent_changed() {
    let pool = get_postgres_client().await;
    let repository = guarded(&pool, 20);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    for action in ["PAGE_REMOVED", "SCHEMA_FIELD_EDITED"] {
        sqlx::query(
            "INSERT INTO crawler_review_events \
             (event_id, review_id, actor, action, candidate_version, details) \
             VALUES ($1, $2, 'AGENT_REVIEWER', $3, 1, '{}')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(review_id.as_uuid())
        .bind(action)
        .execute(&pool)
        .await
        .unwrap();
    }
    store_live_matrix(&repository, review_id, OffsetDateTime::now_utc()).await;

    let own_change = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(1))
        .await;

    assert_eq!(
        failed_checks(own_change),
        vec![FailedApprovalCheck::ApproverIsAuthor]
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
        .approve_review(review_id, ReviewActor::Human, approval(1))
        .await
        .unwrap();
    assert_eq!(
        live_schemas(&pool, &listing_source_id).await,
        Some(vec![schema("h1")])
    );
}

/// A repository of `agent` authoring mode taking the agents' guarded decisions that hands a review
/// to a human after `max_repair_rounds` agent needs-repair verdicts.
fn capped(pool: &PgPool, max_repair_rounds: u32) -> CrawlerReviewRepository {
    CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(agent_mode(AgentLimits {
        max_repair_rounds: NonZeroU32::new(max_repair_rounds).unwrap_or(NonZeroU32::MIN),
        ..AgentLimits::default()
    }))
}

/// The review's agent rounds and whether it waits for a human, as its detail, the review list and,
/// while it is pending, the agents' queue report them; all must agree, and the queue names the
/// review's latest `HUMAN` event as when a human handed it back.
async fn agent_rounds(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> (u32, bool) {
    let detail = repository.get_review(review_id).await.unwrap();
    let handed_back = detail
        .events
        .iter()
        .rev()
        .find(|event| event.actor == ReviewActor::Human)
        .map(|event| event.created);
    let detail = detail.review;
    let listed = ReviewQueueReader::of(repository)
        .list_reviews(&ReviewQuery::default())
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|review| review.review_id == review_id)
        .unwrap_or_else(|| panic!("review {review_id} is not listed"));
    assert_eq!(
        listed.human_required, detail.human_required,
        "the list and the detail disagree"
    );
    let queued = queued_review(repository, review_id).await;
    if detail.status == STATUS_PENDING_REVIEW {
        let queued = queued.unwrap_or_else(|| panic!("review {review_id} is not in the queue"));
        assert_eq!(
            (
                queued.agent_rounds,
                queued.human_required,
                queued.handed_back
            ),
            (detail.agent_rounds, detail.human_required, handed_back),
            "the agents' queue and the detail disagree"
        );
    } else {
        assert_eq!(queued, None, "a closed review is in the agents' queue");
    }
    (detail.agent_rounds, detail.human_required)
}

/// The review as the agents' queue lists it, found under the `human_required` filter its own
/// `human_required` must match.
async fn queued_review(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> Option<PendingReviewSummary> {
    for human_required in [false, true] {
        let page = repository
            .list_pending_reviews(PendingReviewQuery {
                human_required: Some(human_required),
                after: None,
                page_size: PageSize::MAX,
            })
            .await
            .unwrap();
        if let Some(review) = page
            .reviews
            .into_iter()
            .find(|review| review.review_id == review_id)
        {
            assert_eq!(
                review.human_required, human_required,
                "the queue's filter and the review's flag disagree"
            );
            return Some(review);
        }
    }
    None
}

fn assert_human_required(
    refusal: &Result<(), ReviewRepositoryError>,
    review_id: CrawlerReviewId,
    rounds: u32,
) {
    assert!(
        matches!(
            refusal,
            Err(ReviewRepositoryError::HumanRequired {
                review_id: id,
                agent_rounds,
                handed_to_human: false,
                max_repair_rounds,
            }) if *id == review_id && *agent_rounds == rounds && *max_repair_rounds == rounds
        ),
        "{refusal:?}"
    );
}

/// Every needs-repair verdict of either agent is a round; the one that reaches the cap is taken,
/// and from then on every change and verdict of an agent on the review, of either role and on any
/// route, is refused before anything else is checked, records no event and changes nothing.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_every_agent_change_and_verdict_once_the_agents_reached_the_repair_cap() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 2);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let table = url::Url::parse("https://example.com/products/table").unwrap();
    let added = repository
        .add_reviewer_page(
            review_id,
            ReviewActor::Human,
            &table,
            &table,
            &shop_page(table.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (0, false));

    repository
        .request_repair(
            review_id,
            ReviewActor::AgentReviewer,
            Some("the title misses the table"),
        )
        .await
        .unwrap();
    repository
        .update_schema_field(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            0,
            "title",
            Some(rule("h1, h2")),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (1, false));
    repository
        .request_repair(
            review_id,
            ReviewActor::AgentAuthor,
            Some("the table page needs its own schema"),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (2, true));

    let before = repository.get_review(review_id).await.unwrap();
    let candidate_version = before.review.candidate_version;
    let lamp = url::Url::parse("https://example.com/products/lamp").unwrap();
    let live_pages = before
        .pages
        .iter()
        .map(|page| (page.clone(), shop_page(&page.url)))
        .collect();
    let evaluated = repository
        .evaluate_schema_matrix_for_live_pages(
            review_id,
            live_pages,
            Vec::new(),
            Vec::new(),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let refusals = [
        repository
            .update_candidate_payload(
                review_id,
                ReviewActor::AgentAuthor,
                candidate_version,
                json!({ "schemas": [schema("h1.agent")] }),
            )
            .await
            .map(|_| ()),
        repository
            .update_candidate_payload(
                review_id,
                ReviewActor::AgentAuthor,
                candidate_version,
                json!({
                    "schemas": [schema("h1")],
                    "removed_page_schemas": [notice_template("sold")],
                }),
            )
            .await
            .map(|_| ()),
        repository
            .update_schema_field(
                review_id,
                ReviewActor::AgentAuthor,
                candidate_version - 1,
                0,
                "title",
                Some(rule("h1.agent")),
            )
            .await
            .map(|_| ()),
        repository
            .check_reviewer_page_target(review_id, ReviewActor::AgentAuthor, &lamp)
            .await,
        repository
            .add_reviewer_page(
                review_id,
                ReviewActor::AgentAuthor,
                &lamp,
                &lamp,
                &shop_page(lamp.as_str()),
            )
            .await
            .map(|_| ()),
        repository
            .remove_reviewer_page(added.review_page_id, ReviewActor::AgentAuthor)
            .await,
        repository
            .check_live_job(review_id, ReviewActor::AgentReviewer)
            .await,
        repository
            .store_schema_matrix_if_current(review_id, ReviewActor::AgentReviewer, evaluated)
            .await
            .map(|_| ()),
        repository
            .request_repair(review_id, ReviewActor::AgentReviewer, Some("still wrong"))
            .await,
        repository
            .request_repair(review_id, ReviewActor::AgentAuthor, Some("still wrong"))
            .await,
        repository
            .approve_review(
                review_id,
                ReviewActor::AgentReviewer,
                approval(candidate_version),
            )
            .await,
        repository
            .reject_review(
                review_id,
                ReviewActor::AgentReviewer,
                Some("not a product page"),
                None,
            )
            .await,
    ];

    for refusal in &refusals {
        assert_human_required(refusal, review_id, 2);
    }
    let after = repository.get_review(review_id).await.unwrap();
    assert_eq!(after.review.status, STATUS_PENDING_REVIEW);
    assert_eq!(after.review.candidate_version, candidate_version);
    assert_eq!(
        after.review.candidate_payload,
        before.review.candidate_payload
    );
    assert_eq!(after.review.repair_request, before.review.repair_request);
    assert!(
        after
            .review
            .validation_summary
            .get("schema_matrix")
            .is_none(),
        "the agent's refresh stored no matrix"
    );
    assert_eq!(after.pages.len(), before.pages.len());
    assert_eq!(after.events.len(), before.events.len());

    let (_, url_pattern_review) = shop_url_pattern_review(&pool, &repository).await;
    for (actor, note) in [
        (ReviewActor::AgentAuthor, "label the category pages"),
        (ReviewActor::AgentReviewer, "the pattern takes /shop"),
    ] {
        repository
            .request_repair(url_pattern_review, actor, Some(note))
            .await
            .unwrap();
    }
    let labels = repository
        .set_sample_labels(
            url_pattern_review,
            ReviewActor::AgentAuthor,
            version(&repository, url_pattern_review).await,
            shop_labels(),
        )
        .await
        .map(|_| ());
    assert_human_required(&labels, url_pattern_review, 2);
    assert_eq!(
        trail(&repository, url_pattern_review).await,
        vec![
            (ReviewActor::AgentAuthor, ReviewEventAction::RepairRequested),
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
        ]
    );
}

/// An agent hands a review to a human at once with its reasoning as the event's note: the review
/// waits for a human as one at the cap does, without a needs-repair round, until a human changes
/// it; only an agent hands over, and only with a note.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_hand_a_review_to_a_human_at_once_without_counting_a_round() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    repository
        .request_repair(
            review_id,
            ReviewActor::AgentReviewer,
            Some("state is a button"),
        )
        .await
        .unwrap();

    let by_human = repository
        .hand_to_human(
            review_id,
            ReviewActor::Human,
            HandoverCause {
                reason: HandoverReason::NeedsHuman,
                category: HandoverCategory::PagesUnreadable,
            },
            Some("why"),
        )
        .await;
    let without_note = repository
        .hand_to_human(
            review_id,
            ReviewActor::AgentAuthor,
            HandoverCause {
                reason: HandoverReason::NeedsHuman,
                category: HandoverCategory::PagesUnreadable,
            },
            Some("  "),
        )
        .await;
    let by_reviewer = repository
        .hand_to_human(
            review_id,
            ReviewActor::AgentReviewer,
            HandoverCause {
                reason: HandoverReason::NeedsHuman,
                category: HandoverCategory::PagesUnreadable,
            },
            Some("the reviewer gives a verdict instead"),
        )
        .await;
    assert!(matches!(
        by_human,
        Err(ReviewRepositoryError::OnlyAgentsHandOver)
    ));
    assert!(matches!(
        without_note,
        Err(ReviewRepositoryError::MissingHandoverNote)
    ));
    assert!(matches!(
        by_reviewer,
        Err(ReviewRepositoryError::ReviewerMayNotHandOver)
    ));
    assert_eq!(agent_rounds(&repository, review_id).await, (1, false));

    repository
        .hand_to_human(
            review_id,
            ReviewActor::AgentAuthor,
            HandoverCause {
                reason: HandoverReason::NothingToStageAfterReview,
                category: HandoverCategory::CandidateAlreadyHolds,
            },
            Some("the button text is the only availability signal"),
        )
        .await
        .unwrap();

    assert_eq!(agent_rounds(&repository, review_id).await, (1, true));
    let events = repository.get_review(review_id).await.unwrap().events;
    let handed = events.last().unwrap();
    assert_eq!(
        (handed.actor, handed.action, handed.notes.as_deref()),
        (
            ReviewActor::AgentAuthor,
            ReviewEventAction::HandedToHuman,
            Some("the button text is the only availability signal")
        )
    );
    assert_eq!(handed.details["reason"], "NOTHING_TO_STAGE_AFTER_REVIEW");
    assert_eq!(handed.details["category"], "CANDIDATE_ALREADY_HOLDS");
    let again = repository
        .hand_to_human(
            review_id,
            ReviewActor::AgentAuthor,
            HandoverCause {
                reason: HandoverReason::NeedsHuman,
                category: HandoverCategory::PagesUnreadable,
            },
            Some("again"),
        )
        .await;
    let verdict = repository
        .request_repair(review_id, ReviewActor::AgentReviewer, Some("again"))
        .await;
    for refusal in [again, verdict] {
        assert!(
            matches!(refusal, Err(ReviewRepositoryError::HumanRequired { .. })),
            "{refusal:?}"
        );
    }
    assert_eq!(events.len(), 2);

    repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            version(&repository, review_id).await,
            0,
            "title",
            Some(rule("h1, h2")),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (0, false));
}

/// A human hands a review that waits for them back to the agents with any change or verdict of
/// their own, and the agents' rounds count again from it; a decided review waits for nobody.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_hand_the_review_back_to_the_agents_with_a_human_change_or_verdict() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 1);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let agent_repair = || {
        repository.request_repair(
            review_id,
            ReviewActor::AgentReviewer,
            Some("the title misses the chair"),
        )
    };

    agent_repair().await.unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (1, true));
    repository
        .request_repair(
            review_id,
            ReviewActor::Human,
            Some("take the h1 inside the product block"),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (0, false));
    let handed_back = queued_review(&repository, review_id)
        .await
        .and_then(|queued| queued.handed_back);
    assert!(handed_back.is_some(), "the queue names the hand-back");
    repository
        .update_schema_field(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            0,
            "title",
            Some(rule("h1.product")),
        )
        .await
        .unwrap();
    agent_repair().await.unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (1, true));

    repository
        .update_schema_field(
            review_id,
            ReviewActor::Human,
            version(&repository, review_id).await,
            0,
            "title",
            Some(rule("h1")),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (0, false));
    agent_repair().await.unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (1, true));

    approve_as_human(&repository, review_id).await;
    let approved = repository.get_review(review_id).await.unwrap().review;
    assert_eq!(approved.status, STATUS_APPROVED);
    assert!(!approved.human_required);
    assert_eq!(
        trail(&repository, review_id).await,
        vec![
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
            (ReviewActor::Human, ReviewEventAction::RepairRequested),
            (
                ReviewActor::AgentAuthor,
                ReviewEventAction::SchemaFieldEdited
            ),
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
            (ReviewActor::Human, ReviewEventAction::SchemaFieldEdited),
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
            (ReviewActor::Human, ReviewEventAction::Approved),
        ]
    );
}

/// The reviewer agent gives one verdict per state of the review: once it asked for a repair, a
/// further verdict of its own waits for the author's next change, so a rejection sent by mistake
/// after the repair request cannot close the review.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_second_reviewer_verdict_until_the_review_changes() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 10);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    repository
        .request_repair(
            review_id,
            ReviewActor::AgentReviewer,
            Some("add the identity"),
        )
        .await
        .unwrap();

    let judged_version = version(&repository, review_id).await;
    for second in [
        repository
            .reject_review(
                review_id,
                ReviewActor::AgentReviewer,
                Some("placeholder"),
                None,
            )
            .await,
        repository
            .request_repair(review_id, ReviewActor::AgentReviewer, Some("again"))
            .await,
    ] {
        assert!(
            matches!(
                second,
                Err(ReviewRepositoryError::ReviewerAlreadyJudged(id, version))
                    if id == review_id && version == judged_version
            ),
            "{second:?}"
        );
    }
    let review = repository.get_review(review_id).await.unwrap();
    assert_eq!(review.review.status, STATUS_PENDING_REVIEW);

    repository
        .update_schema_field(
            review_id,
            ReviewActor::AgentAuthor,
            judged_version,
            0,
            "title",
            Some(rule("h1, h2")),
        )
        .await
        .unwrap();
    repository
        .request_repair(review_id, ReviewActor::AgentReviewer, Some("the title"))
        .await
        .unwrap();
    let table = url::Url::parse("https://example.com/products/table").unwrap();
    repository
        .add_reviewer_page(
            review_id,
            ReviewActor::AgentAuthor,
            &table,
            &table,
            &shop_page(table.as_str()),
        )
        .await
        .unwrap();
    repository
        .reject_review(
            review_id,
            ReviewActor::AgentReviewer,
            Some("the shop sells services, not items"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        trail(&repository, review_id).await.last(),
        Some(&(ReviewActor::AgentReviewer, ReviewEventAction::Rejected))
    );
}

/// Concurrent agent needs-repair verdicts count one after the other under the review's row lock,
/// so exactly the one that reaches the cap is taken and the rest are refused without an event.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_exactly_the_verdict_that_reaches_the_repair_cap_when_agents_race() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 2);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    repository
        .request_repair(review_id, ReviewActor::AgentAuthor, Some("first round"))
        .await
        .unwrap();
    // Another writer holds the review until every racer waits on it, so the racers run together.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM crawler_reviews WHERE review_id = $1 FOR UPDATE")
        .bind(review_id.as_uuid())
        .execute(&mut *holder)
        .await
        .unwrap();

    let racers: Vec<_> = (0..5)
        .map(|_| {
            let repository = repository.clone();
            tokio::spawn(async move {
                repository
                    .request_repair(review_id, ReviewActor::AgentReviewer, Some("racing round"))
                    .await
            })
        })
        .collect();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting >= 5 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the racers never all waited on the review: {waiting}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    holder.rollback().await.unwrap();
    let verdicts = futures::future::join_all(racers).await;

    let (mut taken, mut refused) = (0, 0);
    for verdict in verdicts {
        match verdict.unwrap_or_else(|error| panic!("verdict task: {error}")) {
            Ok(()) => taken += 1,
            Err(ReviewRepositoryError::HumanRequired {
                agent_rounds: 2, ..
            }) => refused += 1,
            Err(error) => panic!("unexpected refusal: {error}"),
        }
    }
    assert_eq!((taken, refused), (1, 4));
    assert_eq!(agent_rounds(&repository, review_id).await, (2, true));
    assert_eq!(
        trail(&repository, review_id).await,
        vec![
            (ReviewActor::AgentAuthor, ReviewEventAction::RepairRequested),
            (
                ReviewActor::AgentReviewer,
                ReviewEventAction::RepairRequested
            ),
        ]
    );
}

/// The rounds count every agent actor's needs-repair verdicts, and only a human's event restarts
/// them: a needs-repair verdict of anyone else, such as the crawler's own, neither counts nor hands
/// the review back.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_every_agent_actors_rounds_since_the_latest_human_event() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source(&pool).await;
    let review_id = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    // A trail as stored, oldest first: each insert is its own transaction, so its time is later.
    for (actor, action) in [
        ("AGENT_REVIEWER", "REPAIR_REQUESTED"),
        ("HUMAN", "PAGE_ADDED"),
        ("AGENT_REVIEWER", "REPAIR_REQUESTED"),
        ("SYSTEM", "REPAIR_REQUESTED"),
        ("AGENT_AUTHOR", "SCHEMA_FIELD_EDITED"),
    ] {
        sqlx::query(
            "INSERT INTO crawler_review_events \
             (event_id, review_id, actor, action, candidate_version, details) \
             VALUES ($1, $2, $3, $4, 1, '{}')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(review_id.as_uuid())
        .bind(actor)
        .bind(action)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(agent_rounds(&repository, review_id).await, (1, false));

    repository
        .request_repair(review_id, ReviewActor::AgentAuthor, Some("second round"))
        .await
        .unwrap();
    repository
        .request_repair(review_id, ReviewActor::AgentReviewer, Some("third round"))
        .await
        .unwrap();

    assert_eq!(agent_rounds(&repository, review_id).await, (3, true));
}

/// Inserts `count` crawl-enabled, or disabled, ListingSources, one pending product-schema review
/// each, in `status`, created at `created(index)`, and answers the reviews in the queue's order.
async fn bulk_reviews(
    pool: &PgPool,
    count: usize,
    crawl_enabled: bool,
    status: &str,
    created: impl Fn(usize) -> OffsetDateTime,
) -> Vec<(OffsetDateTime, CrawlerReviewId)> {
    let sources: Vec<uuid::Uuid> = (0..count)
        .map(|_| *ListingSourceId::new().as_uuid())
        .collect();
    let reviews: Vec<(OffsetDateTime, CrawlerReviewId)> = (0..count)
        .map(|index| (created(index), CrawlerReviewId::new()))
        .collect();
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled) \
         SELECT id, 'Queue source', 'queue-source-' || id, $2 FROM UNNEST($1::uuid[]) AS t(id)",
    )
    .bind(&sources)
    .bind(crawl_enabled)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO crawler_reviews \
         (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, created, updated) \
         SELECT review_id, source_id, 'PRODUCT_SCHEMA', $3, 'manual_schema_required', '{}'::jsonb, \
                created, created \
         FROM UNNEST($1::uuid[], $2::uuid[], $4::timestamptz[]) AS t(review_id, source_id, created)",
    )
    .bind(
        reviews
            .iter()
            .map(|(_, review_id)| *review_id.as_uuid())
            .collect::<Vec<_>>(),
    )
    .bind(&sources)
    .bind(status)
    .bind(reviews.iter().map(|(created, _)| *created).collect::<Vec<_>>())
    .execute(pool)
    .await
    .unwrap();
    queue_order(reviews)
}

/// Records two needs-repair verdicts of the reviewer agent on each of `reviews`.
async fn two_agent_rounds(pool: &PgPool, reviews: &[(OffsetDateTime, CrawlerReviewId)]) {
    let review_ids: Vec<uuid::Uuid> = reviews.iter().map(|(_, id)| *id.as_uuid()).collect();
    let rounds: Vec<uuid::Uuid> = review_ids.iter().chain(&review_ids).copied().collect();
    sqlx::query(
        "INSERT INTO crawler_review_events \
         (event_id, review_id, actor, action, candidate_version, details) \
         SELECT event_id, review_id, 'AGENT_REVIEWER', 'REPAIR_REQUESTED', 1, '{}' \
         FROM UNNEST($1::uuid[], $2::uuid[]) AS t(event_id, review_id)",
    )
    .bind(
        rounds
            .iter()
            .map(|_| uuid::Uuid::now_v7())
            .collect::<Vec<_>>(),
    )
    .bind(&rounds)
    .execute(pool)
    .await
    .unwrap();
}

/// `reviews` in the agents' queue order: oldest first, and by review id among those created at
/// the same time.
fn queue_order(
    mut reviews: Vec<(OffsetDateTime, CrawlerReviewId)>,
) -> Vec<(OffsetDateTime, CrawlerReviewId)> {
    reviews.sort_by_key(|(created, id)| (*created, *id.as_uuid()));
    reviews
}

/// Every page of the agents' queue `human_required` selects, `page_size` reviews a page: the
/// reviews in their order and the totals each page answered.
async fn every_page(
    repository: &CrawlerReviewRepository,
    human_required: Option<bool>,
    page_size: usize,
) -> (Vec<PendingReviewSummary>, Vec<PendingReviewTotals>) {
    let page_size = PageSize::new(page_size).unwrap();
    let (mut reviews, mut totals) = (Vec::new(), Vec::new());
    let mut after = None;
    loop {
        let page = repository
            .list_pending_reviews(PendingReviewQuery {
                human_required,
                after,
                page_size,
            })
            .await
            .unwrap();
        assert!(page.reviews.len() <= page_size.get());
        reviews.extend(page.reviews);
        totals.push(page.totals);
        match page.next_after {
            Some(next) => after = Some(next),
            None => return (reviews, totals),
        }
    }
}

fn ids(reviews: &[PendingReviewSummary]) -> Vec<CrawlerReviewId> {
    reviews.iter().map(|review| review.review_id).collect()
}

/// More pending reviews of crawl-enabled ListingSources than the 200 rows of the browser console's
/// `GET /api/reviews`, the oldest of which wait for a human: the agents' queue lists every
/// workable one page by page, oldest first, and the ones that wait for a human apart, so they take
/// no workable review's place; each page answers the totals of the whole queue, counted in SQL; a
/// review that closes between two pages moves no other review across the page boundary, and one
/// that opens meanwhile joins the end; and
/// neither a pending review of a disabled ListingSource nor a closed review is in the queue.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_list_every_pending_review_page_by_page_and_keep_those_for_a_human_apart() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 2);
    let start = OffsetDateTime::now_utc() - Duration::from_secs(86_400);
    // Two reviews share each time, so the order and the page boundaries also rest on the id.
    let at = |offset: usize| start + Duration::from_secs(u64::try_from(offset / 2).unwrap());
    let waiting = bulk_reviews(&pool, 30, true, STATUS_PENDING_REVIEW, at).await;
    let workable = bulk_reviews(&pool, 230, true, STATUS_PENDING_REVIEW, |index| {
        at(30 + index)
    })
    .await;
    let disabled = bulk_reviews(&pool, 5, false, STATUS_PENDING_REVIEW, |index| {
        start + Duration::from_secs(u64::try_from(index + 1).unwrap())
    })
    .await;
    let closed = bulk_reviews(&pool, 5, true, STATUS_APPROVED, |index| {
        start + Duration::from_secs(u64::try_from(index + 1).unwrap())
    })
    .await;
    // The cap is two agent needs-repair rounds; the 30 oldest reviews reached it.
    two_agent_rounds(&pool, &waiting).await;
    let expected_totals = PendingReviewTotals {
        workable: 230,
        waiting_for_human: 30,
    };
    let in_order = |reviews: &[(OffsetDateTime, CrawlerReviewId)]| -> Vec<CrawlerReviewId> {
        reviews.iter().map(|(_, id)| *id).collect()
    };

    // Unfiltered, the 30 that wait for a human fill the head of the queue.
    let head = repository
        .list_pending_reviews(PendingReviewQuery::default())
        .await
        .unwrap();
    assert_eq!(ids(&head.reviews[..30]), in_order(&waiting));
    assert_eq!(head.totals, expected_totals);

    let (listed, totals) = every_page(&repository, Some(false), 100).await;
    assert_eq!(ids(&listed), in_order(&workable));
    assert!(listed.iter().all(|review| !review.human_required));
    assert_eq!(totals, vec![expected_totals; 3]);

    let (listed, totals) = every_page(&repository, Some(true), 100).await;
    assert_eq!(ids(&listed), in_order(&waiting));
    assert!(
        listed
            .iter()
            .all(|review| review.human_required && review.agent_rounds == 2)
    );
    assert_eq!(totals, vec![expected_totals]);

    let (listed, _) = every_page(&repository, None, 500).await;
    let mut queue = waiting.clone();
    queue.extend(workable.clone());
    assert_eq!(ids(&listed), in_order(&queue_order(queue)));
    for (_, outside) in disabled.iter().chain(&closed) {
        assert!(!ids(&listed).contains(outside), "{outside} is in the queue");
    }

    // A review of the first page closes before the second page is read, and one opens.
    let first = repository
        .list_pending_reviews(PendingReviewQuery {
            human_required: Some(false),
            after: None,
            page_size: PageSize::new(100).unwrap(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE crawler_reviews SET status = 'APPROVED' WHERE review_id = $1")
        .bind(first.reviews[50].review_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let opened = bulk_reviews(&pool, 1, true, STATUS_PENDING_REVIEW, |_| {
        OffsetDateTime::now_utc()
    })
    .await;
    let second = repository
        .list_pending_reviews(PendingReviewQuery {
            human_required: Some(false),
            after: first.next_after,
            page_size: PageSize::new(100).unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(ids(&second.reviews), in_order(&workable[100..200]));
    assert_eq!(
        second.totals,
        PendingReviewTotals {
            workable: 230,
            waiting_for_human: 30,
        }
    );
    // The review opened while the queue was read joins its end.
    let third = repository
        .list_pending_reviews(PendingReviewQuery {
            human_required: Some(false),
            after: second.next_after,
            page_size: PageSize::new(100).unwrap(),
        })
        .await
        .unwrap();
    let mut rest = in_order(&workable[200..]);
    rest.extend(in_order(&opened));
    assert_eq!(ids(&third.reviews), rest);
    assert_eq!(third.next_after, None);

    let unknown = CrawlerReviewId::new();
    let refused = repository
        .list_pending_reviews(PendingReviewQuery {
            after: Some(unknown),
            ..PendingReviewQuery::default()
        })
        .await;
    assert!(
        matches!(refused, Err(ReviewRepositoryError::NotFound(id)) if id == unknown),
        "{refused:?}"
    );
}

/// Outside `agent` mode a human decides every review, so the agents' queue counts none as waiting
/// for a human and lists every pending review as workable, also those an earlier `agent` start's
/// agents left at the cap, which under the `agent` mode policy wait for a human.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_every_pending_review_as_workable_outside_agent_mode() {
    let pool = get_postgres_client().await;
    let start = OffsetDateTime::now_utc() - Duration::from_secs(3_600);
    let reviews = bulk_reviews(&pool, 4, true, STATUS_PENDING_REVIEW, |index| {
        start + Duration::from_secs(u64::try_from(index).unwrap())
    })
    .await;
    two_agent_rounds(&pool, &reviews[..2]).await;
    let in_order: Vec<CrawlerReviewId> = reviews.iter().map(|(_, id)| *id).collect();
    let in_review_mode =
        CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(AgentDecisionPolicy::new(
            CrawlerAuthoringMode::Review,
            AgentLimits {
                max_repair_rounds: NonZeroU32::new(2).unwrap(),
                ..AgentLimits::default()
            },
        ));

    let (listed, totals) = every_page(&in_review_mode, Some(false), 100).await;
    assert_eq!(ids(&listed), in_order);
    assert_eq!(
        totals,
        vec![PendingReviewTotals {
            workable: 4,
            waiting_for_human: 0,
        }]
    );
    let (waiting, _) = every_page(&in_review_mode, Some(true), 100).await;
    assert_eq!(waiting, Vec::new());
    assert_eq!(agent_rounds(&in_review_mode, in_order[0]).await, (2, false));

    let in_agent_mode = capped(&pool, 2);
    let (_, totals) = every_page(&in_agent_mode, None, 100).await;
    assert_eq!(
        totals,
        vec![PendingReviewTotals {
            workable: 2,
            waiting_for_human: 2,
        }]
    );
    assert_eq!(agent_rounds(&in_agent_mode, in_order[0]).await, (2, true));
}

/// Records an agent event `action` on `review_id`, written `days_ago` days before now.
async fn agent_event_days_ago(
    pool: &PgPool,
    review_id: CrawlerReviewId,
    action: &str,
    days_ago: i32,
) {
    sqlx::query(
        "INSERT INTO crawler_review_events \
         (event_id, review_id, actor, action, candidate_version, details, created) \
         VALUES ($1, $2, 'AGENT_REVIEWER', $3, 1, '{}', NOW() - make_interval(days => $4))",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(review_id.as_uuid())
    .bind(action)
    .bind(days_ago)
    .execute(pool)
    .await
    .unwrap();
}

/// Needs-repair verdicts and hand-overs older than the round window no longer count: a review no
/// human answered within it returns to the agents in the detail, the list and the agents' queue
/// alike, while the rounds within it still hand it to a human.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_return_a_review_to_the_agents_once_its_rounds_leave_the_window() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    // One pending schema review per ListingSource: a second one would join the first.
    let aged = pending_review(
        &repository,
        &listing_source_on(&pool, "aged.example").await,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("chair")],
    )
    .await;
    let recent = pending_review(
        &repository,
        &listing_source_on(&pool, "recent.example").await,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("table")],
    )
    .await;
    for _ in 0..3 {
        agent_event_days_ago(&pool, aged, "REPAIR_REQUESTED", 8).await;
        agent_event_days_ago(&pool, recent, "REPAIR_REQUESTED", 1).await;
    }
    agent_event_days_ago(&pool, aged, "HANDED_TO_HUMAN", 8).await;

    assert_eq!(agent_rounds(&repository, aged).await, (0, false));
    assert_eq!(agent_rounds(&repository, recent).await, (3, true));
}

/// A ListingSource whose latest URL-pattern approval is one by `actor` made `days_ago` days before
/// now. The trail is append-only, so the approval is recorded as an event of its own with that
/// time; the live state is the `NO_PATTERN` the caller reads it as.
async fn no_pattern_approved_days_ago(
    pool: &PgPool,
    actor: ReviewActor,
    days_ago: i32,
) -> ListingSourceId {
    let listing_source_id =
        listing_source_on(pool, &format!("{}.example", uuid::Uuid::now_v7())).await;
    let review_id = CrawlerReviewRepository::new(pool.clone())
        .create_url_pattern_review(
            &listing_source_id,
            "manual_url_pattern_required",
            UrlPatternDecision::NoPattern,
            &["https://example.com/about".to_owned()],
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO crawler_review_events \
         (event_id, review_id, actor, action, candidate_version, details, created) \
         VALUES ($1, $2, $3, 'APPROVED', 1, '{}', NOW() - make_interval(days => $4))",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(review_id.as_uuid())
    .bind(actor.as_str())
    .bind(days_ago)
    .execute(pool)
    .await
    .unwrap();
    listing_source_id
}

/// An agent's `NO_PATTERN` expires after the agents' `NO_PATTERN` age; a younger one, a human's
/// and every decision outside `agent` mode hold.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_expire_only_an_agent_no_pattern_older_than_its_age() {
    let pool = get_postgres_client().await;
    let in_agent_mode = guarded(&pool, 20);
    let in_manual_mode = CrawlerReviewRepository::new(pool.clone());

    let old_agent = no_pattern_approved_days_ago(&pool, ReviewActor::AgentReviewer, 31).await;
    let young_agent = no_pattern_approved_days_ago(&pool, ReviewActor::AgentReviewer, 29).await;
    let old_human = no_pattern_approved_days_ago(&pool, ReviewActor::Human, 31).await;

    assert!(
        in_agent_mode
            .agent_no_pattern_expired(&old_agent)
            .await
            .unwrap()
    );
    assert!(
        !in_agent_mode
            .agent_no_pattern_expired(&young_agent)
            .await
            .unwrap()
    );
    assert!(
        !in_agent_mode
            .agent_no_pattern_expired(&old_human)
            .await
            .unwrap()
    );
    assert!(
        !in_manual_mode
            .agent_no_pattern_expired(&old_agent)
            .await
            .unwrap()
    );
}

/// Opens a `manual_schema_required` review of `listing_source_id` for the page `slug` and closes
/// it with a human's rejection, which rules the page no product page.
async fn rejected_no_product_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: &ListingSourceId,
    slug: &str,
) -> CrawlerReviewId {
    let review_id = pending_review(
        repository,
        listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page(slug)],
    )
    .await;
    repository
        .reject_review(review_id, ReviewActor::Human, Some("a category page"), None)
        .await
        .unwrap();
    review_id
}

/// The non-product page loop guard: once a source's latest two manual product-schema reviews
/// ruled their pages no product pages within a day, the crawler hands the next one it opens to a
/// human, which the console's overview and source page show, until a human acts on it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_hold_the_next_manual_review_for_a_human_after_two_no_product_closes_in_a_row() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source(&pool).await;
    rejected_no_product_review(&repository, &listing_source_id, "category-a").await;
    let second = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("category-b")],
    )
    .await;
    assert_eq!(agent_rounds(&repository, second).await, (0, false));
    repository
        .reject_review(second, ReviewActor::Human, Some("a category page"), None)
        .await
        .unwrap();

    let held = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("category-c")],
    )
    .await;

    assert_eq!(agent_rounds(&repository, held).await, (0, true));
    let hand_over = repository
        .get_review(held)
        .await
        .unwrap()
        .events
        .into_iter()
        .find(|event| event.action == ReviewEventAction::HandedToHuman)
        .expect("the crawler's hand-over");
    assert_eq!(hand_over.actor, ReviewActor::System);
    assert_eq!(hand_over.details["reason"], "NON_PRODUCT_PAGE_LOOP");
    let note = hand_over.notes.unwrap_or_default();
    assert!(note.contains("URL pattern"), "{note}");
    assert!(
        note.contains("https://example.com/products/category-b"),
        "{note}"
    );
    let sources = ListingSourceOverviewReader::new(pool.clone());
    let overview = ConsoleOverviewReader::new(&repository, sources.clone())
        .overview()
        .await
        .unwrap();
    assert_eq!(overview.reviews.held_for_non_product_loop, 1);
    let loop_list = ReviewQueueReader::of(&repository)
        .list_reviews(&ReviewQuery {
            waiting: Some(ReviewWaiting::NonProductLoop),
            ..ReviewQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        loop_list
            .items
            .iter()
            .map(|review| review.review_id)
            .collect::<Vec<_>>(),
        vec![held]
    );
    let hold = ListingSourceDetailReader::new(sources)
        .find_listing_source(listing_source_id)
        .await
        .unwrap()
        .and_then(|detail| detail.non_product_loop_hold)
        .expect("the source page's hold");
    assert_eq!(hold.review_id, held);

    repository
        .request_repair(
            held,
            ReviewActor::Human,
            Some("the URL pattern was narrowed; check the page again"),
        )
        .await
        .unwrap();
    assert_eq!(agent_rounds(&repository, held).await, (0, false));
}

/// A rejection a human revoked ruled its page a product page after all, so it breaks the streak.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_hold_the_next_manual_review_when_a_latest_rejection_was_revoked() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source(&pool).await;
    rejected_no_product_review(&repository, &listing_source_id, "category-a").await;
    let revoked = rejected_no_product_review(&repository, &listing_source_id, "chair").await;
    repository
        .revoke_rejection(revoked, ReviewActor::Human, Some("a product after all"))
        .await
        .unwrap();

    let next = pending_review(
        &repository,
        &listing_source_id,
        "manual_schema_required",
        &[schema("h1")],
        vec![page("category-c")],
    )
    .await;

    assert_eq!(agent_rounds(&repository, next).await, (0, false));
}

/// The review cap: in `agent` mode the manual schema review that brings a ListingSource's reviews of
/// the last 24 hours to `CRAWLER_REVIEW_AGENT_MAX_MANUAL_REVIEWS_PER_SOURCE_PER_DAY` parks the source
/// in the same transaction, as the crawler, with an expiring `AGENTS_UNRESOLVED` label that names
/// the loop. Where a human works the reviews, nothing is parked.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_park_a_source_once_its_manual_reviews_of_the_day_reach_the_cap() {
    let pool = get_postgres_client().await;
    let cap = 3;
    let agent =
        CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(agent_mode(AgentLimits {
            max_manual_reviews_per_source_per_day: NonZeroU32::new(cap).unwrap(),
            ..AgentLimits::default()
        }));
    let manual = CrawlerReviewRepository::new(pool.clone());
    let label = |listing_source_id: ListingSourceId| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>, bool, bool)>(
                "SELECT source_label, source_labelled_by, source_label_retry_at IS NOT NULL, \
                        crawl_enabled \
                 FROM listing_sources WHERE listing_source_id = $1",
            )
            .bind(listing_source_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    for (repository, host) in [
        (&agent, "capped.example.com"),
        (&manual, "manual.example.com"),
    ] {
        let listing_source_id = listing_source_on(&pool, host).await;
        for slug in 1..cap {
            let review = pending_review(
                repository,
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1")],
                vec![page(&format!("loop-{slug}"))],
            )
            .await;
            assert_eq!(
                label(listing_source_id).await.0,
                None,
                "{host} after {slug}"
            );
            repository
                .reject_review(review, ReviewActor::Human, Some("no product page"), None)
                .await
                .unwrap();
        }
        pending_review(
            repository,
            &listing_source_id,
            "manual_schema_required",
            &[schema("h1")],
            vec![page("loop-last")],
        )
        .await;

        let (label, labelled_by, expires, crawl_enabled) = label(listing_source_id).await;
        if std::ptr::eq(repository, &agent) {
            assert_eq!(label.as_deref(), Some("AGENTS_UNRESOLVED"));
            assert_eq!(labelled_by.as_deref(), Some("SYSTEM"));
            assert!(expires, "the cap's park expires like an agent's");
            assert!(!crawl_enabled);
        } else {
            assert_eq!(label, None, "no cap where a human works the reviews");
            assert!(crawl_enabled);
        }
    }
}

/// The review cap stands back for a human: a human's clear of its park starts the count afresh,
/// so the next review does not park the source again at once, and a label a human set stays
/// whatever the count (#3191 review).
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_the_review_cap_from_a_human_clear_and_keep_a_human_label() {
    let pool = get_postgres_client().await;
    let cap = 2;
    let repository =
        CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(agent_mode(AgentLimits {
            max_manual_reviews_per_source_per_day: NonZeroU32::new(cap).unwrap(),
            ..AgentLimits::default()
        }));
    let label = |listing_source_id: ListingSourceId| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "SELECT source_label, source_labelled_by FROM listing_sources \
                 WHERE listing_source_id = $1",
            )
            .bind(listing_source_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let open_and_reject = |listing_source_id: ListingSourceId, slug: &'static str| {
        let repository = repository.clone();
        async move {
            let review = pending_review(
                &repository,
                &listing_source_id,
                "manual_schema_required",
                &[schema("h1")],
                vec![page(slug)],
            )
            .await;
            repository
                .reject_review(review, ReviewActor::Human, Some("no product page"), None)
                .await
                .unwrap();
        }
    };

    let cleared = listing_source_on(&pool, "cleared.example.com").await;
    open_and_reject(cleared, "loop-1").await;
    open_and_reject(cleared, "loop-2").await;
    assert_eq!(label(cleared).await.0.as_deref(), Some("AGENTS_UNRESOLVED"));
    repository
        .clear_source_label(&cleared, ReviewActor::Human)
        .await
        .unwrap();
    open_and_reject(cleared, "loop-3").await;
    assert_eq!(label(cleared).await, (None, None), "the clear stands");
    open_and_reject(cleared, "loop-4").await;
    assert_eq!(
        label(cleared).await.0.as_deref(),
        Some("AGENTS_UNRESOLVED"),
        "a full count after the clear parks it again"
    );

    let labelled = listing_source_on(&pool, "labelled.example.com").await;
    repository
        .label_source(
            &labelled,
            ReviewActor::Human,
            &SourceLabelRequest::new(SourceLabel::NotAnEshop, None).unwrap(),
        )
        .await
        .unwrap();
    open_and_reject(labelled, "loop-1").await;
    open_and_reject(labelled, "loop-2").await;
    assert_eq!(
        label(labelled).await,
        (Some("NOT_AN_ESHOP".to_owned()), Some("HUMAN".to_owned()))
    );
}

/// The listing-row rule of the shop's category pages, which show its items as rows.
fn category_rows() -> serde_json::Value {
    json!({"row": "div.item", "key": {"type": "ATTRIBUTE", "name": "id"}})
}

/// Records, as the console's fetch before an agent approval does, that each sample URL whose
/// redirect the guard reads led to itself, and that the candidate's listing-row rule read the
/// rows `keys` name on it.
async fn record_surveyed_fetches(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    keys: &[&str],
) {
    let due = repository.redirect_probes_due(review_id).await.unwrap();
    let rule = due
        .listing_rows
        .expect("the candidate has a listing-row rule");
    for url in &due.urls {
        let rows = SurveyedRows {
            rule: rule.clone(),
            survey: RowSurvey {
                rows: keys.len(),
                keys: keys.iter().map(|key| (*key).to_owned()).collect(),
                keyed_rows: Some(keys.len()),
                nested: false,
                largest_row_text_percent: 10,
                rows_with_text: keys.len(),
            },
        };
        repository
            .record_sample_redirect(
                review_id,
                &SampleFetch {
                    url,
                    final_url: url,
                    describes_one_product: false,
                    rows: Some(&rows),
                    selector_match: None,
                },
            )
            .await
            .unwrap();
    }
    assert!(
        repository
            .redirect_probes_due(review_id)
            .await
            .unwrap()
            .urls
            .is_empty(),
        "a survey under the candidate's rule leaves no probe due"
    );
}

/// The author agent writes a listing-row rule for a shop whose items are rows of its category
/// pages, and the reviewer agent approves it on what the console read on those pages: the rule
/// goes live with the pattern. A rule that finds no items of their own on the pages is refused.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_an_agent_listing_row_rule_only_on_the_rows_the_console_read_with_it() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let (listing_source_id, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let stage = |version: i64| {
        repository.update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/item-category/[^/?#]+",
                    "listing_rows": category_rows(),
                },
                "current_pattern": null,
            }),
        )
    };
    let staged = stage(version(&repository, review_id).await).await.unwrap();
    record_surveyed_fetches(&repository, review_id, &["item-417"]).await;

    let refusal = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if matches!(failed_checks.as_slice(), [FailedApprovalCheck::ListingRowsTooFew { .. }])
        ),
        "{refusal:?}"
    );

    // A page read under another rule than the candidate's is due again: here, as if unread.
    sqlx::query("UPDATE crawler_review_urls SET listing_row_survey = NULL WHERE review_id = $1")
        .bind(review_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    record_surveyed_fetches(&repository, review_id, &["item-417", "item-52", "item-9"]).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await
        .unwrap();

    let live: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT url_pattern_listing_rows FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, Some(category_rows()));
}

/// Records, as the console's fetch before an agent approval does, that each sample URL whose
/// redirect the guard reads led to itself, and whether the candidate's product page selector
/// matched it: on the homepage when `homepage_matches`, and on the shop's item pages.
async fn record_selector_fetches(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    homepage_matches: bool,
) {
    let due = repository.redirect_probes_due(review_id).await.unwrap();
    let selector = due
        .product_page_selector
        .expect("the candidate has a product page selector");
    assert!(
        due.urls.iter().any(|url| url.as_str() == shop_url("/")),
        "the sample's homepage is probed: {:?}",
        due.urls
    );
    assert_eq!(
        due.urls.len(),
        ITEM_PATHS.len() + OTHER_PATHS.len() + 1,
        "every probe is due, none read under this selector: {:?}",
        due.urls
    );
    for url in &due.urls {
        let reading = SelectorMatch {
            selector: selector.clone(),
            elements: usize::from(if url.path() == "/" {
                homepage_matches
            } else {
                url.path().starts_with("/item/")
            }),
        };
        repository
            .record_sample_redirect(
                review_id,
                &SampleFetch {
                    url,
                    final_url: url,
                    describes_one_product: false,
                    rows: None,
                    selector_match: Some(&reading),
                },
            )
            .await
            .unwrap();
    }
}

/// The author agent stages the shop's shared URL shape with a product page selector, and the
/// reviewer agent approves it on what the console read on the probe pages and the homepage: a
/// selector that matches the homepage is refused, one that matches only the item pages goes live
/// with the pattern.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_take_an_agent_product_page_selector_only_once_it_leaves_the_homepage_out() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source_on(&pool, SHOP).await;
    let sample: Vec<String> = ITEM_PATHS
        .iter()
        .chain(&OTHER_PATHS)
        .chain(&["/"])
        .map(|path| shop_url(path))
        .collect();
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
    let staged = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/[^/?#]+(?:/[^/?#]+)*",
                    "matching": "PATH_AND_QUERY_FULL_MATCH",
                    "product_page_selector": "body.single-post",
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    record_selector_fetches(&repository, review_id, true).await;

    let refusal = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if matches!(failed_checks.as_slice(), [FailedApprovalCheck::ProductPageSelectorMatchesHomepage { .. }])
        ),
        "{refusal:?}"
    );

    // Every page read under the refused selector is due again under the repaired one.
    let repaired = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            staged,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/[^/?#]+(?:/[^/?#]+)*",
                    "matching": "PATH_AND_QUERY_FULL_MATCH",
                    "product_page_selector": "body.single-product",
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    record_selector_fetches(&repository, review_id, false).await;
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(repaired))
        .await
        .unwrap();

    let live: Option<String> = sqlx::query_scalar(
        "SELECT url_pattern_product_page_selector FROM listing_sources \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live.as_deref(), Some("body.single-product"));
}

/// The guard waits for an information page the console has yet to fetch, since it may show the
/// selector, and judges without one whose fetch failed, which the console tries again only an hour
/// later.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_wait_for_an_information_page_until_its_fetch_is_read_or_failed() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source_on(&pool, SHOP).await;
    let sample: Vec<String> = ITEM_PATHS
        .iter()
        .chain(&OTHER_PATHS)
        .chain(&["/"])
        .map(|path| shop_url(path))
        .collect();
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
    let staged = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/[^/?#]+(?:/[^/?#]+)*",
                    "matching": "PATH_AND_QUERY_FULL_MATCH",
                    "product_page_selector": "body.single-post",
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    let due = repository.redirect_probes_due(review_id).await.unwrap();
    let selector = due.product_page_selector.unwrap();
    let impressum = shop_url("/impressum");
    for url in due.urls.iter().filter(|url| url.as_str() != impressum) {
        let reading = SelectorMatch {
            selector: selector.clone(),
            elements: usize::from(url.path().starts_with("/item/")),
        };
        repository
            .record_sample_redirect(
                review_id,
                &SampleFetch {
                    url,
                    final_url: url,
                    describes_one_product: false,
                    rows: None,
                    selector_match: Some(&reading),
                },
            )
            .await
            .unwrap();
    }

    let refusal = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if matches!(failed_checks.as_slice(), [FailedApprovalCheck::ProductPageSelectorNotRead { .. }])
        ),
        "{refusal:?}"
    );

    repository
        .record_sample_probe_failure(review_id, &url::Url::parse(&impressum).unwrap())
        .await
        .unwrap();
    assert_eq!(
        repository
            .redirect_probes_due(review_id)
            .await
            .unwrap()
            .urls,
        Vec::<url::Url>::new(),
        "a failed fetch is tried again only later"
    );
    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await
        .unwrap();
}

/// A failed fetch of a probe stands for an hour, after which the console tries the URL again,
/// and a fetch that then succeeds clears it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_fetch_a_failed_probe_again_after_an_hour_and_clear_the_failure_on_success() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let listing_source_id = listing_source_on(&pool, SHOP).await;
    let sample: Vec<String> = ITEM_PATHS
        .iter()
        .chain(&OTHER_PATHS)
        .chain(&["/"])
        .map(|path| shop_url(path))
        .collect();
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
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/[^/?#]+(?:/[^/?#]+)*",
                    "matching": "PATH_AND_QUERY_FULL_MATCH",
                    "product_page_selector": "body.single-post",
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    let impressum = url::Url::parse(&shop_url("/impressum")).unwrap();
    repository
        .record_sample_probe_failure(review_id, &impressum)
        .await
        .unwrap();
    let probes = repository.redirect_probes_due(review_id).await.unwrap();
    assert!(!probes.urls.contains(&impressum), "{:?}", probes.urls);

    sqlx::query(
        "UPDATE crawler_review_urls SET redirect_probe_failed = NOW() - INTERVAL '61 minutes' \
         WHERE review_id = $1 AND redirect_probe_failed IS NOT NULL",
    )
    .bind(review_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let probes = repository.redirect_probes_due(review_id).await.unwrap();
    assert!(probes.urls.contains(&impressum), "{:?}", probes.urls);

    repository
        .record_sample_probe_failure(review_id, &impressum)
        .await
        .unwrap();
    let reading = SelectorMatch {
        selector: probes.product_page_selector.unwrap(),
        elements: 0,
    };
    repository
        .record_sample_redirect(
            review_id,
            &SampleFetch {
                url: &impressum,
                final_url: &impressum,
                describes_one_product: false,
                rows: None,
                selector_match: Some(&reading),
            },
        )
        .await
        .unwrap();
    let failed: Option<bool> = sqlx::query_scalar(
        "SELECT bool_or(redirect_probe_failed IS NOT NULL) FROM crawler_review_urls \
         WHERE review_id = $1",
    )
    .bind(review_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        failed,
        Some(false),
        "a fetch that succeeds clears the failure"
    );
}

/// The guard judges an agent's listing-row rule against the live rule the approval replaces: a
/// rule a human sets while the approval waits for the source's row is a live rule the agent's
/// approval would change, which the guard refuses.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_judge_an_agent_listing_row_rule_against_the_live_rule_it_replaces() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let (listing_source_id, review_id) = shop_url_pattern_review(&pool, &repository).await;
    let staged = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/item-category/[^/?#]+",
                    "listing_rows": category_rows(),
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    record_surveyed_fetches(&repository, review_id, &["item-417", "item-52", "item-9"]).await;
    let mut human = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE")
        .bind(listing_source_id.as_uuid())
        .execute(&mut *human)
        .await
        .unwrap();

    let approving = tokio::spawn({
        let repository = repository.clone();
        async move {
            repository
                .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_state = 'MATCHED', url_pattern = '/shop', \
         url_pattern_matching = 'PATH_AND_QUERY_FULL_MATCH', url_pattern_listing_rows = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(json!({"row": "li.lot", "key": {"type": "ATTRIBUTE", "name": "id"}}))
    .execute(&mut *human)
    .await
    .unwrap();
    human.commit().await.unwrap();

    let refusal = approving.await.unwrap();
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if failed_checks.contains(&FailedApprovalCheck::ListingRowsNeedHuman)
        ),
        "{refusal:?}"
    );
}

/// A sample that holds items of a listing page but not the page itself, as a sample drawn after
/// the scraper stored the page's items does: the console fetches the listing page for them, and
/// its fetch stands for those items, so the guard reads the rows and no probe stays due.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_read_the_fetch_of_a_listing_page_the_sample_holds_only_items_of() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let (_, review_id) = shop_url_pattern_review(&pool, &repository).await;
    sqlx::query(
        "UPDATE crawler_review_urls SET url = url || '?aura-row=item-417' \
         WHERE review_id = $1 AND url = $2",
    )
    .bind(review_id.as_uuid())
    .bind(shop_url("/item-category/chairs"))
    .execute(&pool)
    .await
    .unwrap();
    let staged = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({
                "decision": {
                    "type": "PATTERN",
                    "value": "/item-category/[^/?#]+",
                    "listing_rows": category_rows(),
                },
                "current_pattern": null,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        repository
            .redirect_probes_due(review_id)
            .await
            .unwrap()
            .urls
            .iter()
            .map(url::Url::as_str)
            .collect::<Vec<_>>(),
        [shop_url("/item-category/chairs")],
        "the console fetches the listing page the item names"
    );

    record_surveyed_fetches(&repository, review_id, &["item-417", "item-52", "item-9"]).await;

    repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await
        .unwrap();
}

/// Once the source's items were captured under a rule, an agent keeps it: a pattern without it,
/// or with another, is refused, while the review stays the agents' to work.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_leave_a_change_of_the_live_listing_row_rule_to_a_human() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let (listing_source_id, review_id) = shop_url_pattern_review(&pool, &repository).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_state = 'MATCHED', url_pattern = '/shop', \
         url_pattern_matching = 'PATH_AND_QUERY_FULL_MATCH', url_pattern_listing_rows = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(category_rows())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(agent_rounds(&repository, review_id).await, (0, false));
    let staged = decide(
        &repository,
        review_id,
        ReviewActor::AgentAuthor,
        version(&repository, review_id).await,
        "/item/.+",
    )
    .await;
    record_fetches_without_redirect(&repository, review_id).await;

    let refusal = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if failed_checks == &[FailedApprovalCheck::ListingRowsNeedHuman]
        ),
        "{refusal:?}"
    );
    // Nor does an agent's label of the source stop the crawl that captures the live rule's items.
    let label = repository
        .label_review_source(
            review_id,
            ReviewActor::AgentAuthor,
            &SourceLabelRequest::new(
                SourceLabel::UrlPatternApproachNotApplicable,
                Some(SourceLabelNote::try_from("no pattern keeps the rows".to_owned()).unwrap()),
            )
            .unwrap(),
        )
        .await;
    assert!(
        matches!(&label, Err(ReviewRepositoryError::ListingRowChangeNeedsHuman(id)) if *id == review_id),
        "{label:?}"
    );
    approve_as_human(&repository, review_id).await;
}

/// A `NO_PATTERN` candidate drops the live listing-row rule as any other candidate without it:
/// no agent approves it or labels the source on it, so the crawl that captures the rule's items
/// keeps running until a human decides.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_leave_a_no_pattern_drop_of_the_live_listing_row_rule_to_a_human() {
    let pool = get_postgres_client().await;
    let repository = capped(&pool, 3);
    let (listing_source_id, review_id) = shop_url_pattern_review(&pool, &repository).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_state = 'MATCHED', url_pattern = '/shop', \
         url_pattern_matching = 'PATH_AND_QUERY_FULL_MATCH', url_pattern_listing_rows = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(category_rows())
    .execute(&pool)
    .await
    .unwrap();
    let staged = repository
        .update_candidate_payload(
            review_id,
            ReviewActor::AgentAuthor,
            version(&repository, review_id).await,
            json!({ "decision": { "type": "NO_PATTERN" }, "current_pattern": null }),
        )
        .await
        .unwrap();

    let refusal = repository
        .approve_review(review_id, ReviewActor::AgentReviewer, approval(staged))
        .await;
    assert!(
        matches!(
            &refusal,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if failed_checks == &[FailedApprovalCheck::ListingRowsNeedHuman]
        ),
        "{refusal:?}"
    );
    let label = repository
        .label_review_source(
            review_id,
            ReviewActor::AgentAuthor,
            &SourceLabelRequest::new(
                SourceLabel::UrlPatternApproachNotApplicable,
                Some(SourceLabelNote::try_from("the shop shows no pattern".to_owned()).unwrap()),
            )
            .unwrap(),
        )
        .await;
    assert!(
        matches!(&label, Err(ReviewRepositoryError::ListingRowChangeNeedsHuman(id)) if *id == review_id),
        "{label:?}"
    );
}
