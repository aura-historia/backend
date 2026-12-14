//! Narrowing an over-broad URL pattern from a product-schema review: the author proposes an
//! exclusion for the URL shape of the review's non-product pages, the crawler opens a URL-pattern
//! review of the live pattern with it, and the reviewer agent's approval classifies the excluded
//! URLs as no product URLs, never a product whose listing was captured.

use crawler::CrawlerReviewId;
use crawler::authoring::CrawlerAuthoringMode;
use crawler::review::agent_decisions::{AgentDecisionPolicy, AgentLimits};
use crawler::review::approval_guard::FailedApprovalCheck;
use crawler::review::model::{
    ARTIFACT_URL_PATTERN, PAGE_ROLE_TRIGGERING_GENERATION_PAGE, ReviewActor, SchemaReviewPageInput,
    UrlPatternDecision, UrlPatternReviewCandidate,
};
use crawler::review::page_coverage::IncompleteCoverage;
use crawler::review::repository::{
    Approval, CrawlerReviewRepository, ReviewRepositoryError, SampleFetch,
    URL_PATTERN_NARROWING_REASON, UrlPatternExclusionProposal,
};
use crawler::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crawler::scraper::css_selector::rule::{ExtractionCardinality, ExtractionKind, ExtractionRule};
use crawler::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use crawler::spider::classification::url_classifier::UrlClassifier;
use crawler::spider::classification::url_metadata::UrlClass;
use crawler::spider::classification::url_metadata_repository::{
    DiscoveredUrl, UrlMetadataRepository, UrlMetadataRepositoryError, UrlMetadataRepositoryImpl,
};
use listing_source_core::ListingSourceId;
use sqlx::PgPool;
use test_api::*;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

/// The crawl host of a Wix shop whose pattern takes its gallery pages next to its product pages.
const SHOP: &str = "antique-shop.example";
const LIVE_PATTERN: &str = r"^(?:/[a-z]{2})?/(?:product-page|products)/[^/?#]+$";
const CAPTURED: [&str; 2] = ["/en/product-page/oak-chair", "/en/product-page/brass-lamp"];
const GALLERY: [&str; 2] = ["/en/products/gallery-chairs", "/en/products/gallery-lamps"];

fn shop_url(path: &str) -> String {
    format!("https://{SHOP}{path}")
}

fn repository(pool: &PgPool) -> CrawlerReviewRepository {
    CrawlerReviewRepository::new(pool.clone())
        .with_agent_decisions(AgentDecisionPolicy::new(
            CrawlerAuthoringMode::Agent,
            AgentLimits::default(),
        ))
        .with_url_classifier(UrlClassifier::for_authoring(CrawlerAuthoringMode::Agent))
}

fn schema() -> ProductCssSelectorSchema {
    ProductCssSelectorSchema {
        source_listing_id: None,
        title: Some(ExtractionRule {
            selector: "h1".into(),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        }),
        description: None,
        price: None,
        price_estimate_min: None,
        price_estimate_max: None,
        state: None,
        images: None,
        raw_attributes: Default::default(),
        sanitize: Default::default(),
    }
}

/// The shop with its live pattern and stored URLs: two products whose listings were captured,
/// two gallery pages the pattern takes, and an imprint it does not.
async fn shop(pool: &PgPool) -> ListingSourceId {
    let listing_source_id = ListingSourceId::new();
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
          crawl_root_url, crawl_host, url_pattern_state, url_pattern, url_pattern_matching, \
          created, updated) \
         VALUES ($1, 'Wix shop', $2, TRUE, 'https://' || $3 || '/', $3, 'MATCHED', $4, \
                 'PATH_AND_QUERY_FULL_MATCH', NOW(), NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(format!("wix-shop-{}", listing_source_id.as_uuid()))
    .bind(SHOP)
    .bind(LIVE_PATTERN)
    .execute(pool)
    .await
    .unwrap();
    let urls = CAPTURED
        .iter()
        .map(|path| (*path, "product", true))
        .chain(GALLERY.iter().map(|path| (*path, "product", false)))
        .chain([("/impressum", "other", false)]);
    for (path, class, captured) in urls {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, url_class, raw_source_record_key, \
              last_captured_raw_input_sha256, last_source_listing_id) \
             VALUES ($1, $2, $3, $2, \
                     CASE WHEN $4 THEN decode(repeat('04', 32), 'hex') END, \
                     CASE WHEN $4 THEN $2 END)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(shop_url(path))
        .bind(class)
        .bind(captured)
        .execute(pool)
        .await
        .unwrap();
    }
    listing_source_id
}

/// A pending manual schema review of the shop opened by the first gallery page, with a product
/// page added, and the gallery page marked as no product page by the author agent.
async fn schema_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: &ListingSourceId,
) -> CrawlerReviewId {
    let review_id =
        manual_schema_review(repository, listing_source_id, &[GALLERY[0], CAPTURED[0]]).await;
    mark_gallery_page(repository, review_id).await;
    review_id
}

/// A pending manual schema review of the shop opened by its pages at `paths`.
async fn manual_schema_review(
    repository: &CrawlerReviewRepository,
    listing_source_id: &ListingSourceId,
    paths: &[&str],
) -> CrawlerReviewId {
    let page = |path: &&str| SchemaReviewPageInput {
        url: shop_url(path),
        role: PAGE_ROLE_TRIGGERING_GENERATION_PAGE.to_owned(),
        raw_html: "<html><body><h1>Gallery</h1></body></html>".to_owned(),
    };
    repository
        .create_schema_review(
            listing_source_id,
            "manual_schema_required",
            &[schema()],
            paths.iter().map(page).collect(),
            serde_json::json!({}),
        )
        .await
        .unwrap()
}

/// Marks the review's first gallery page as no product page, as the author agent does.
async fn mark_gallery_page(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) {
    let gallery = repository
        .get_review(review_id)
        .await
        .unwrap()
        .pages
        .into_iter()
        .find(|page| page.url == shop_url(GALLERY[0]))
        .unwrap();
    repository
        .mark_page_not_product(
            review_id,
            gallery.review_page_id,
            ReviewActor::AgentAuthor,
            "a gallery page with a heading and one image, no price",
        )
        .await
        .unwrap();
}

fn proposal(exclude: &str) -> UrlPatternExclusionProposal {
    UrlPatternExclusionProposal {
        exclude: exclude.to_owned(),
        note: "Wix gallery pages under /products/ show no item of their own".to_owned(),
    }
}

/// Records, as the console's fetch before an agent approval does, that each sample URL whose
/// redirect the guard reads led to itself.
async fn record_fetches_without_redirect(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) {
    for url in repository
        .redirect_probes_due(review_id)
        .await
        .unwrap()
        .urls
    {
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
            .unwrap();
    }
}

async fn reviewer_approves(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
) -> Result<(), ReviewRepositoryError> {
    record_fetches_without_redirect(repository, review_id).await;
    let expected_candidate_version = repository.candidate_version(review_id).await.unwrap();
    repository
        .approve_review(
            review_id,
            ReviewActor::AgentReviewer,
            Approval {
                expected_candidate_version,
                notes: Some("the excluded URLs are gallery pages"),
                incomplete_coverage: IncompleteCoverage::Refuse,
            },
        )
        .await
}

async fn url_classes(pool: &PgPool, listing_source_id: &ListingSourceId) -> Vec<(String, String)> {
    let mut classes: Vec<(String, String)> = sqlx::query_as(
        "SELECT url, url_class FROM listing_source_urls WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap();
    classes.sort();
    classes
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_classify_the_excluded_urls_as_other_once_the_reviewer_approves_the_narrowing() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    let schema_review_id = schema_review(&repository, &listing_source_id).await;

    let proposed = repository
        .propose_url_pattern_exclusion(
            schema_review_id,
            ReviewActor::AgentAuthor,
            &proposal("/products/"),
        )
        .await
        .unwrap();
    let narrowing = repository
        .get_review(proposed.url_pattern_review_id)
        .await
        .unwrap()
        .review;
    let candidate: UrlPatternReviewCandidate =
        serde_json::from_value(narrowing.candidate_payload.clone()).unwrap();
    reviewer_approves(&repository, proposed.url_pattern_review_id)
        .await
        .unwrap();

    assert_eq!(proposed.exclude, "/products/");
    assert_eq!(proposed.excluded_review_pages, vec![shop_url(GALLERY[0])]);
    assert_eq!(narrowing.artifact_type, ARTIFACT_URL_PATTERN);
    assert_eq!(narrowing.reason, URL_PATTERN_NARROWING_REASON);
    assert!(
        matches!(
            &candidate.decision,
            UrlPatternDecision::Pattern { value, exclude: Some(exclude), .. }
                if value == LIVE_PATTERN && exclude == "/products/"
        ),
        "{candidate:?}"
    );
    assert_eq!(candidate.current_pattern.as_deref(), Some(LIVE_PATTERN));
    let mut expected: Vec<(String, String)> = CAPTURED
        .iter()
        .map(|path| (shop_url(path), "product".to_owned()))
        .chain(
            GALLERY
                .iter()
                .map(|path| (shop_url(path), "other".to_owned())),
        )
        .chain([(shop_url("/impressum"), "other".to_owned())])
        .collect();
    expected.sort();
    assert_eq!(url_classes(&pool, &listing_source_id).await, expected);
}

/// An exclusion is bound to the review's evidence: it must take a page of the review, only pages
/// marked as no product page, and no product whose listing was captured; and the reviewer agent
/// proposes none.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_an_exclusion_the_review_does_not_show_to_take_only_non_product_pages() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    let review_id = schema_review(&repository, &listing_source_id).await;
    let propose = |actor: ReviewActor, exclude: &'static str| {
        let repository = repository.clone();
        async move {
            repository
                .propose_url_pattern_exclusion(review_id, actor, &proposal(exclude))
                .await
        }
    };

    let unmarked = propose(ReviewActor::AgentAuthor, "/en/").await;
    let captured = propose(ReviewActor::AgentAuthor, "gallery-chairs|brass").await;
    let no_page = propose(ReviewActor::AgentAuthor, "/no-such-shape/").await;
    let invalid = propose(ReviewActor::AgentAuthor, "(unclosed").await;
    let reviewer = propose(ReviewActor::AgentReviewer, "/products/").await;

    assert!(
        matches!(&unmarked, Err(ReviewRepositoryError::ExclusionTakesUnmarkedPages(pages))
            if *pages == vec![shop_url(CAPTURED[0])]),
        "{unmarked:?}"
    );
    assert!(
        matches!(
            &captured,
            Err(ReviewRepositoryError::ExclusionDropsCapturedProducts(
                FailedApprovalCheck::CapturedProductUrlsDropped { dropped_total: 1, urls }
            )) if *urls == vec![shop_url(CAPTURED[1])]
        ),
        "{captured:?}"
    );
    assert!(
        matches!(
            no_page,
            Err(ReviewRepositoryError::ExclusionTakesNoReviewPage)
        ),
        "{no_page:?}"
    );
    assert!(
        matches!(
            invalid,
            Err(ReviewRepositoryError::InvalidUrlPatternExclusion(_))
        ),
        "{invalid:?}"
    );
    assert!(
        matches!(
            reviewer,
            Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates)
        ),
        "{reviewer:?}"
    );
    assert_eq!(
        repository
            .latest_pending_review_id(&listing_source_id, ARTIFACT_URL_PATTERN)
            .await
            .unwrap(),
        None,
        "no refused proposal opens a review"
    );
}

/// One URL-pattern review decides the pattern at a time, and the reviewer agent never approves a
/// narrowing that an edit since made drop a captured product.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_second_proposal_and_an_approval_that_drops_a_captured_product() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    let review_id = schema_review(&repository, &listing_source_id).await;
    let proposed = repository
        .propose_url_pattern_exclusion(review_id, ReviewActor::AgentAuthor, &proposal("/products/"))
        .await
        .unwrap();

    let second = repository
        .propose_url_pattern_exclusion(review_id, ReviewActor::AgentAuthor, &proposal("/products/"))
        .await;
    let narrowing_id = proposed.url_pattern_review_id;
    let mut payload = repository
        .get_review(narrowing_id)
        .await
        .unwrap()
        .review
        .candidate_payload;
    payload["decision"]["exclude"] = serde_json::json!("/products/|brass");
    let version = repository.candidate_version(narrowing_id).await.unwrap();
    repository
        .update_candidate_payload(narrowing_id, ReviewActor::AgentAuthor, version, payload)
        .await
        .unwrap();
    let approval = reviewer_approves(&repository, narrowing_id).await;

    assert!(
        matches!(second, Err(ReviewRepositoryError::UrlPatternReviewPending(pending)) if pending == narrowing_id),
        "{second:?}"
    );
    assert!(
        matches!(
            &approval,
            Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. })
                if failed_checks.contains(&FailedApprovalCheck::CapturedProductUrlsDropped {
                    dropped_total: 1,
                    urls: vec![shop_url(CAPTURED[1])],
                })
        ),
        "{approval:?}"
    );
    assert_eq!(
        url_classes(&pool, &listing_source_id)
            .await
            .iter()
            .filter(|(_, class)| class == "product")
            .count(),
        4,
        "a refused approval reclassifies nothing"
    );
}

/// A crawl that began before the narrowing was approved classified the gallery pages it reaches
/// afterwards under the earlier pattern: storing them is refused with the live pattern, so they
/// stay `other`, and the crawl stores them again under it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_crawl_batch_classified_under_the_pattern_the_narrowing_replaced() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let urls = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = shop(&pool).await;
    let crawl_pattern =
        ProductUrlPattern::parse_matching(LIVE_PATTERN, UrlPatternMatching::PathAndQueryFullMatch)
            .unwrap();
    let review_id = schema_review(&repository, &listing_source_id).await;
    let proposed = repository
        .propose_url_pattern_exclusion(review_id, ReviewActor::AgentAuthor, &proposal("/products/"))
        .await
        .unwrap();
    reviewer_approves(&repository, proposed.url_pattern_review_id)
        .await
        .unwrap();
    let crawled = |class: UrlClass| {
        GALLERY
            .iter()
            .map(|path| DiscoveredUrl {
                url: url::Url::parse(&shop_url(path)).unwrap(),
                url_class: class,
                canonical: None,
            })
            .collect::<Vec<_>>()
    };

    let stale = urls
        .upsert_links_batch(
            &listing_source_id,
            &crawled(UrlClass::ProductListing),
            Some(&crawl_pattern),
        )
        .await;
    let gallery_after_refusal = url_classes(&pool, &listing_source_id).await;
    let UrlMetadataRepositoryError::PatternChangedDuringCrawl { live: Some(live) } =
        stale.unwrap_err()
    else {
        panic!("expected the live pattern");
    };
    urls.upsert_links_batch(&listing_source_id, &crawled(UrlClass::Other), Some(&live))
        .await
        .unwrap();

    assert_eq!(live.exclude_source(), Some("/products/"));
    for classes in [
        gallery_after_refusal,
        url_classes(&pool, &listing_source_id).await,
    ] {
        for path in GALLERY {
            assert!(
                classes.contains(&(shop_url(path), "other".to_owned())),
                "{path}: {classes:?}"
            );
        }
    }
}

/// On a shop with more stored URLs than a sample holds, the narrowing review's sample still holds
/// the URLs the exclusion drops, so the reviewer judges them.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_sample_the_urls_the_exclusion_drops_on_a_large_shop() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    sqlx::query(
        "INSERT INTO listing_source_urls (listing_source_id, url, url_class, raw_source_record_key) \
         SELECT $1, 'https://' || $2 || '/en/info/page-' || n, 'other', \
                'https://' || $2 || '/en/info/page-' || n \
         FROM generate_series(1, 5000) AS n",
    )
    .bind(listing_source_id.as_uuid())
    .bind(SHOP)
    .execute(&pool)
    .await
    .unwrap();
    let review_id = schema_review(&repository, &listing_source_id).await;

    let proposed = repository
        .propose_url_pattern_exclusion(review_id, ReviewActor::AgentAuthor, &proposal("/products/"))
        .await
        .unwrap();

    let sample: Vec<String> = repository
        .get_review(proposed.url_pattern_review_id)
        .await
        .unwrap()
        .urls
        .into_iter()
        .map(|url| url.url)
        .collect();
    assert_eq!(sample.len(), 1_000);
    for path in GALLERY {
        assert!(sample.contains(&shop_url(path)), "{path} is not sampled");
    }
}

/// The proposed exclusion compiles and is checked on its own before it joins the live one, so an
/// unbalanced group cannot rewrite the live exclusion's alternation.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_an_exclusion_that_compiles_only_inside_the_live_one() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_exclude = 'gift-card' WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let review_id = schema_review(&repository, &listing_source_id).await;

    let unbalanced = repository
        .propose_url_pattern_exclusion(
            review_id,
            ReviewActor::AgentAuthor,
            &proposal("/products/)|(?:.*"),
        )
        .await;

    assert!(
        matches!(
            unbalanced,
            Err(ReviewRepositoryError::InvalidUrlPatternExclusion(_))
        ),
        "{unbalanced:?}"
    );
}

/// A review the crawler holds for the non-product page loop gets one final round, which cannot
/// close it by ruling its pages no product pages once more: the console refuses the agents'
/// rejection and an approval with every opening page marked until a narrowing of the URL pattern
/// is under way, and admits them once the author proposed one.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_closing_a_loop_review_on_its_pages_until_a_narrowing_is_under_way() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    for path in ["/en/products/gallery-vases", "/en/products/gallery-clocks"] {
        let closed = manual_schema_review(&repository, &listing_source_id, &[path]).await;
        repository
            .reject_review(closed, ReviewActor::Human, Some("a gallery page"), None)
            .await
            .unwrap();
    }
    let held = manual_schema_review(&repository, &listing_source_id, &[GALLERY[0]]).await;
    repository
        .start_final_round(held, ReviewActor::AgentAuthor)
        .await
        .expect("the loop hold is due for its final round");
    mark_gallery_page(&repository, held).await;
    let reject = || {
        repository.reject_review(
            held,
            ReviewActor::AgentReviewer,
            Some("the gallery page is no product page"),
            None,
        )
    };

    assert!(matches!(
        reject().await,
        Err(ReviewRepositoryError::NonProductLoopUnresolved(review_id)) if review_id == held
    ));
    assert!(
        repository
            .approval_failures(held)
            .await
            .unwrap()
            .contains(&FailedApprovalCheck::NonProductLoopUnresolved)
    );
    match reviewer_approves(&repository, held).await {
        Err(ReviewRepositoryError::AgentApprovalRefused { failed_checks, .. }) => assert!(
            failed_checks.contains(&FailedApprovalCheck::NonProductLoopUnresolved),
            "{failed_checks:?}"
        ),
        other => panic!("the approval is refused, got {other:?}"),
    }

    repository
        .propose_url_pattern_exclusion(held, ReviewActor::AgentAuthor, &proposal("/products/"))
        .await
        .unwrap();

    assert!(
        !repository
            .approval_failures(held)
            .await
            .unwrap()
            .contains(&FailedApprovalCheck::NonProductLoopUnresolved)
    );
    reject().await.expect("a narrowing is under way");
}

/// When the loop's pages share the URL shape of the shop's products, no exclusion fits: the author
/// records why, and the console then admits the verdict that rules the pages no product pages. The
/// record is refused on a review the loop does not hold.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_admit_closing_a_loop_review_once_the_author_records_why_no_exclusion_fits() {
    let pool = get_postgres_client().await;
    let repository = repository(&pool);
    let listing_source_id = shop(&pool).await;
    let not_held = manual_schema_review(&repository, &listing_source_id, &[GALLERY[1]]).await;
    let note = "placeholder pages share /en/product-page/<slug> with the real products";
    assert!(matches!(
        repository
            .record_no_url_pattern_exclusion(not_held, ReviewActor::AgentAuthor, note)
            .await,
        Err(ReviewRepositoryError::NotHeldForNonProductLoop(review_id)) if review_id == not_held
    ));
    repository
        .reject_review(not_held, ReviewActor::Human, Some("a gallery page"), None)
        .await
        .unwrap();
    let second = manual_schema_review(
        &repository,
        &listing_source_id,
        &["/en/products/gallery-clocks"],
    )
    .await;
    repository
        .reject_review(second, ReviewActor::Human, Some("a gallery page"), None)
        .await
        .unwrap();
    let held = manual_schema_review(&repository, &listing_source_id, &[GALLERY[0]]).await;
    repository
        .start_final_round(held, ReviewActor::AgentAuthor)
        .await
        .expect("the loop hold is due for its final round");
    mark_gallery_page(&repository, held).await;
    let reject = || {
        repository.reject_review(
            held,
            ReviewActor::AgentReviewer,
            Some("the page is no product page"),
            None,
        )
    };
    assert!(matches!(
        reject().await,
        Err(ReviewRepositoryError::NonProductLoopUnresolved(_))
    ));

    repository
        .record_no_url_pattern_exclusion(held, ReviewActor::AgentAuthor, note)
        .await
        .unwrap();

    assert!(
        !repository
            .approval_failures(held)
            .await
            .unwrap()
            .contains(&FailedApprovalCheck::NonProductLoopUnresolved)
    );
    reject()
        .await
        .expect("the author recorded why no exclusion fits");
    let recorded = repository
        .get_review(held)
        .await
        .unwrap()
        .events
        .into_iter()
        .find(|event| event.action.as_str() == "NO_URL_PATTERN_EXCLUSION_RECORDED")
        .expect("the record in the trail");
    assert_eq!(recorded.notes.as_deref(), Some(note));
}
