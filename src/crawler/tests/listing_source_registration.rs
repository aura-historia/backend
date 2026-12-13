//! The scope sync against PostgreSQL: the crawl root each ListingSource's presentation URL
//! derives, its moves, and the one-snapshot-at-a-time transaction
//! (`docs/crawler/README.md#listingsource-scope`).

use async_trait::async_trait;
use crawler::CrawlRoot;
use crawler::domain_move::DetectedDomainMove;
use crawler::domain_move::repository::{record_candidate, record_evidence};
use crawler::review::model::{ReviewActor, SourceLabel, SourceLabelRequest};
use crawler::review::repository::CrawlerReviewRepository;
use crawler::service::crawl_scope::{CrawlScope, PostgresCrawlScope};
use crawler::service::listing_source_registration::{
    ListingSourceRegistrationRepository, ListingSourceRegistrationRepositoryImpl,
    ListingSourceRegistrationService, ListingSourceRegistrationSource, ListingSourceSyncError,
    QualificationGate, RegisteredListingSource, ScopedListingSource,
};
use crawler::spider::candidate_service::{SpiderCandidateService, SpiderCandidateServiceImpl};
use crawler::spider::classification::product_url_pattern::ProductUrlPattern;
use crawler::spider::crawl_frontier_repository::{
    CrawlFrontierRepository, CrawlFrontierRepositoryImpl,
};
use crawler::spider::crawled_root::CrawledRoot;
use crawler::spider::discovery::frontier::CrawlKind;
use crawler::spider::discovery::url_shape::ShapeYield;
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
use sqlx::PgPool;
use std::collections::HashSet;
use test_api::*;
use url::Url;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

type ListingSourceRow = (
    uuid::Uuid,
    String,
    String,
    bool,
    time::OffsetDateTime,
    time::OffsetDateTime,
);

/// A stored URL: its URL, record key, captured identity, URL failure kind and whether it is due
/// without a retry delay.
type StoredUrlRow = (String, String, Option<String>, Option<String>, bool);

/// A source's crawl root, URL pattern and crawl state, as the snapshot leaves them.
type CrawlStateRow = (
    uuid::Uuid,
    Option<String>,
    Option<String>,
    String,
    Option<time::OffsetDateTime>,
    i32,
    Option<String>,
    Option<time::OffsetDateTime>,
);

fn crawl_root(presentation_url: &str) -> CrawlRoot {
    CrawlRoot::from_presentation_url(presentation_url)
        .unwrap_or_else(|error| panic!("{presentation_url} is a crawl root: {error}"))
}

fn scoped(
    listing_source_id: ListingSourceId,
    crawl_enabled: bool,
    presentation_url: Option<&str>,
) -> ScopedListingSource {
    ScopedListingSource {
        listing_source_id,
        listing_source_name: ListingSourceName::try_from("Test source").unwrap(),
        listing_source_slug: ListingSourceSlugId::raw("test-source").unwrap(),
        crawl_enabled,
        crawl_root: presentation_url.map(crawl_root),
    }
}

fn registered(
    listing_source_id: ListingSourceId,
    presentation_url: Option<&str>,
) -> RegisteredListingSource {
    RegisteredListingSource {
        listing_source_id,
        listing_source_name: ListingSourceName::try_from("Test source").unwrap(),
        listing_source_slug: ListingSourceSlugId::raw("test-source").unwrap(),
        crawl_enabled: true,
        presentation_url: presentation_url.map(str::to_owned),
    }
}

/// The admin API scope a sync reads, as fixed records.
struct FixedScope(Vec<RegisteredListingSource>);

#[async_trait]
impl ListingSourceRegistrationSource for FixedScope {
    async fn fetch_registered_listing_sources(
        &self,
    ) -> Result<Vec<RegisteredListingSource>, ListingSourceSyncError> {
        Ok(self.0.clone())
    }
}

/// The move of a source crawled on `old-home.example` whose pages redirect to `new-home.example`.
fn moved_to_new_home() -> DetectedDomainMove {
    DetectedDomainMove::of_redirect(
        "old-home.example",
        &Url::parse("https://www.new-home.example/item?id=1").unwrap(),
    )
    .unwrap()
}

/// Syncs `scope` under the qualification gate, as `agent` mode runs.
async fn sync_gated(pool: &PgPool, scope: Vec<RegisteredListingSource>) {
    ListingSourceRegistrationService::new(
        Box::new(FixedScope(scope)),
        Box::new(ListingSourceRegistrationRepositoryImpl::new(
            pool.clone(),
            QualificationGate::Required,
        )),
    )
    .sync()
    .await
    .unwrap_or_else(|error| panic!("sync the scope: {error}"));
}

async fn sync(pool: &PgPool, scope: Vec<RegisteredListingSource>) {
    ListingSourceRegistrationService::new(
        Box::new(FixedScope(scope)),
        Box::new(ListingSourceRegistrationRepositoryImpl::new(
            pool.clone(),
            QualificationGate::Off,
        )),
    )
    .sync()
    .await
    .unwrap_or_else(|error| panic!("sync the scope: {error}"));
}

/// The roots the spider would crawl now, by ListingSource.
async fn due_crawl_roots(pool: &PgPool) -> Vec<(ListingSourceId, String)> {
    let mut roots: Vec<_> = SpiderCandidateServiceImpl::new(pool.clone())
        .get_candidates(100, &[])
        .await
        .unwrap()
        .into_iter()
        .map(|candidate| {
            (
                candidate.listing_source_id,
                candidate.crawl_root.url().to_string(),
            )
        })
        .collect();
    roots.sort();
    roots
}

async fn crawl_state(pool: &PgPool, listing_source_id: ListingSourceId) -> CrawlStateRow {
    sqlx::query_as(
        "SELECT listing_source_id, crawl_root_url, url_pattern, url_pattern_state, last_crawled, \
                crawl_failure_count, last_crawl_error_kind, next_crawl_at \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Gives the source a URL pattern, a stored URL and crawl state as a crawl of `root` leaves them,
/// and a frontier of `root`.
async fn crawl_once(pool: &PgPool, listing_source_id: ListingSourceId, root: &str) {
    sqlx::query(
        "UPDATE listing_sources \
         SET url_pattern = '/item/', url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH', \
             last_crawled = NOW() - INTERVAL '1 day', crawl_failure_count = 2, \
             last_crawl_error_kind = 'HTTP_500', next_crawl_at = NOW() + INTERVAL '1 hour', \
             last_crawl_outcome = 'FAILED', last_crawl_run_at = NOW() - INTERVAL '1 hour' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class) \
         VALUES ($1, $2, $2, 'product')",
    )
    .bind(listing_source_id.as_uuid())
    .bind(format!("{root}item/1"))
    .execute(pool)
    .await
    .unwrap();
    let frontier = [Url::parse(&format!("{root}category/2")).unwrap()];
    let repository = CrawlFrontierRepositoryImpl::new(pool.clone());
    repository
        .replace_frontier(&CrawledRoot::new(listing_source_id, root), &frontier)
        .await
        .unwrap();
    let trap = ShapeYield {
        pages: 60,
        productive_pages: 0,
    };
    repository
        .record_shape_yields(
            &CrawledRoot::new(listing_source_id, root),
            &trap_pattern(),
            &[("/map/{x}/{n}/{x}/".to_owned(), trap)]
                .into_iter()
                .collect(),
        )
        .await
        .unwrap();
}

/// The product pattern the trap's shape yield is judged under.
fn trap_pattern() -> ProductUrlPattern {
    ProductUrlPattern::parse(r"/product/").unwrap()
}

async fn stored_urls(pool: &PgPool, listing_source_id: ListingSourceId) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM listing_source_urls WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A crawler database bootstrapped against the admin API crawls every enabled source whose
/// presentation URL names a host of its own, from that URL, without an operator registering
/// anything; a source on a host another source presents, or on no domain host, is not crawled.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_crawl_each_source_of_a_fresh_scope_from_its_own_presentation_url() {
    let pool = get_postgres_client().await;
    let shop = ListingSourceId::new();
    let shop_with_path = ListingSourceId::new();
    let marketplace_seller_a = ListingSourceId::new();
    let marketplace_seller_b = ListingSourceId::new();
    let ip_host = ListingSourceId::new();
    let no_url = ListingSourceId::new();

    sync(
        &pool,
        vec![
            registered(shop, Some("http://www.shop-a.example")),
            registered(
                shop_with_path,
                Some("https://shop-b.example/en/antiques/?ref=api"),
            ),
            registered(
                marketplace_seller_a,
                Some("https://www.marketplace.example/seller/a"),
            ),
            registered(
                marketplace_seller_b,
                Some("https://marketplace.example/seller/b"),
            ),
            registered(ip_host, Some("https://203.0.113.7/")),
            registered(no_url, None),
        ],
    )
    .await;

    let mut expected = vec![
        (shop, "https://www.shop-a.example/".to_owned()),
        (
            shop_with_path,
            "https://shop-b.example/en/antiques/".to_owned(),
        ),
    ];
    expected.sort();
    assert_eq!(due_crawl_roots(&pool).await, expected);
    for skipped in [marketplace_seller_a, marketplace_seller_b, ip_host, no_url] {
        let (_, root, ..) = crawl_state(&pool, skipped).await;
        assert_eq!(root, None, "a skipped source has no crawl root");
    }
}

/// A changed presentation URL moves the source's crawl root on the next refresh: its crawl state
/// and frontier are reset, while its URLs, URL pattern and scrape state stay.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_the_crawl_root_and_reset_crawl_state_when_the_presentation_url_changes() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    let old_root = "https://shop.example/";
    sync(&pool, vec![registered(listing_source_id, Some(old_root))]).await;
    crawl_once(&pool, listing_source_id, old_root).await;
    let before_unchanged_refresh = crawl_state(&pool, listing_source_id).await;

    sync(&pool, vec![registered(listing_source_id, Some(old_root))]).await;
    assert_eq!(
        crawl_state(&pool, listing_source_id).await,
        before_unchanged_refresh,
        "a refresh with the same URL keeps the crawl state"
    );

    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.shop.example/en/"),
        )],
    )
    .await;

    assert_eq!(
        crawl_state(&pool, listing_source_id).await,
        (
            *listing_source_id.as_uuid(),
            Some("https://www.shop.example/en/".to_owned()),
            Some("/item/".to_owned()),
            "MATCHED".to_owned(),
            None,
            0,
            None,
            None,
        )
    );
    assert!(
        CrawlFrontierRepositoryImpl::new(pool.clone())
            .load_frontier(&listing_source_id)
            .await
            .unwrap()
            .is_empty(),
        "the old root's frontier is dropped"
    );
    assert!(
        CrawlFrontierRepositoryImpl::new(pool.clone())
            .load_shape_yields(&listing_source_id, &trap_pattern())
            .await
            .unwrap()
            .is_empty(),
        "what the old root's URL shapes led to is dropped"
    );
    assert_eq!(stored_urls(&pool, listing_source_id).await, 1);
    let candidates = SpiderCandidateServiceImpl::new(pool.clone())
        .get_candidates(10, &[])
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(
        (candidates[0].crawl_root.url().as_str(), candidates[0].kind),
        ("https://www.shop.example/en/", CrawlKind::Full),
        "the next spider cycle crawls the new root in full"
    );
}

/// A shop whose pages redirect to another domain is moved by the refresh that reads the
/// presentation URL an operator pointed at that domain: its crawl root moves, and its stored URLs on
/// the former host are carried over to the same pages on the new host with their captured
/// identity and without their page hash, while a page the spider already stored on the new host keeps its row and the former
/// one stays. Its qualification stands, its paused scraping resumes and a URL pattern naming the
/// former host names the new one.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_carry_a_moved_shops_urls_over_when_an_operator_points_it_at_the_new_host() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.old-home.example/"),
        )],
    )
    .await;
    sqlx::query(
        "UPDATE listing_sources \
         SET qualification = 'QUALIFIED', qualification_note = 'a shop', qualified_at = NOW(), \
             qualified_by = 'HUMAN', \
             url_pattern = '^https://www\\.old\\-home\\.example/item\\?id=', \
             url_pattern_state = 'MATCHED', url_pattern_matching = 'FULL_URL_SEARCH', \
             scrape_failure_streak = 1, last_scrape_error_kind = 'REDIRECT_OFF_HOST_BURST', \
             next_scrape_at = NOW() + INTERVAL '6 hours', scrape_failing_since = NOW() \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    for (url, identity) in [
        ("https://www.old-home.example/item?id=1", Some("1")),
        ("https://old-home.example/item?id=2", None),
        ("https://www.old-home.example/item?id=3", Some("3")),
        ("https://www.new-home.example/item?id=3", None),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
                 (listing_source_id, url, raw_source_record_key, url_class, \
                  last_source_listing_id, last_captured_title, last_error_kind, next_retry_at, \
                  last_scraped_hash) \
             VALUES ($1, $2, $2, 'product', $3, 'Item ' || $3, 'HttpError', \
                     NOW() + INTERVAL '1 day', 'page-hash')",
        )
        .bind(listing_source_id.as_uuid())
        .bind(url)
        .bind(identity)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert!(
        record_candidate(&pool, &listing_source_id, &moved_to_new_home())
            .await
            .unwrap()
    );

    sync_gated(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.new-home.example/"),
        )],
    )
    .await;

    let (_, root, pattern, ..) = crawl_state(&pool, listing_source_id).await;
    assert_eq!(root.as_deref(), Some("https://www.new-home.example/"));
    assert_eq!(
        pattern.as_deref(),
        Some(r"^https://www\.new\-home\.example/item\?id=")
    );
    let urls: Vec<StoredUrlRow> = sqlx::query_as(
        "SELECT url, raw_source_record_key, last_source_listing_id, last_error_kind, \
                next_retry_at IS NULL AND last_scraped_hash IS NULL \
         FROM listing_source_urls WHERE listing_source_id = $1 ORDER BY url",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    let carried = |id: u8, identity: Option<&str>, record_key: &str| {
        (
            format!("https://www.new-home.example/item?id={id}"),
            record_key.to_owned(),
            identity.map(str::to_owned),
            None,
            true,
        )
    };
    assert_eq!(
        urls,
        vec![
            carried(1, Some("1"), "https://www.old-home.example/item?id=1"),
            carried(2, None, "https://old-home.example/item?id=2"),
            (
                "https://www.new-home.example/item?id=3".to_owned(),
                "https://www.new-home.example/item?id=3".to_owned(),
                None,
                Some("HttpError".to_owned()),
                false,
            ),
            (
                "https://www.old-home.example/item?id=3".to_owned(),
                "https://www.old-home.example/item?id=3".to_owned(),
                Some("3".to_owned()),
                Some("HttpError".to_owned()),
                false,
            ),
        ]
    );
    let (qualification, enabled, circuit, state): (Option<String>, bool, Option<String>, String) =
        sqlx::query_as(
            "SELECT s.qualification, s.crawl_enabled, s.last_scrape_error_kind, m.state \
             FROM listing_sources s JOIN listing_source_domain_moves m USING (listing_source_id) \
             WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        (qualification.as_deref(), enabled, circuit, state.as_str()),
        (Some("QUALIFIED"), true, None, "APPLIED")
    );
}

/// A domain move carries the URLs onto the spelling of the root the operator gave, here the bare
/// host, and carries the source's review pages over too, so a page a review rejected stays
/// rejected on the new host.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_carry_urls_and_review_pages_and_samples_onto_the_spelling_of_the_new_root() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.old-home.example/"),
        )],
    )
    .await;
    sqlx::query(
        "UPDATE listing_sources \
         SET qualification = 'QUALIFIED', qualification_note = 'a shop', qualified_at = NOW(), \
             qualified_by = 'HUMAN' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, last_source_listing_id) \
         VALUES ($1, 'https://www.old-home.example/item?id=1', 'record-1', 'product', '1')",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let review_id = *ListingSourceId::new().as_uuid();
    sqlx::query(
        "INSERT INTO crawler_reviews \
             (review_id, listing_source_id, artifact_type, status, reason, candidate_payload) \
         VALUES ($1, $2, 'URL_PATTERN', 'APPROVED', 'manual_url_pattern_required', '{}'::jsonb)",
    )
    .bind(review_id)
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO crawler_review_pages \
             (review_page_id, review_id, url, role, html_hash, not_product_reason) \
         VALUES ($1, $2, 'https://www.old-home.example/list', 'PRIMARY', 'h', 'a list page')",
    )
    .bind(*ListingSourceId::new().as_uuid())
    .bind(review_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO crawler_review_urls \
             (review_url_id, review_id, url, redirect_target, redirect_checked) \
         VALUES ($1, $2, 'https://www.old-home.example/item?id=1', \
                 'https://new-home.example/item?id=1', NOW())",
    )
    .bind(*ListingSourceId::new().as_uuid())
    .bind(review_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        record_candidate(&pool, &listing_source_id, &moved_to_new_home())
            .await
            .unwrap()
    );

    sync_gated(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://new-home.example/"),
        )],
    )
    .await;

    let (url, record_key): (String, String) = sqlx::query_as(
        "SELECT url, raw_source_record_key FROM listing_source_urls WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (url.as_str(), record_key.as_str()),
        ("https://new-home.example/item?id=1", "record-1")
    );
    let review_page: String =
        sqlx::query_scalar("SELECT url FROM crawler_review_pages WHERE review_id = $1")
            .bind(review_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(review_page, "https://new-home.example/list");
    let review_sample: (String, Option<String>) =
        sqlx::query_as("SELECT url, redirect_target FROM crawler_review_urls WHERE review_id = $1")
            .bind(review_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        review_sample,
        ("https://new-home.example/item?id=1".to_owned(), None),
        "a carried sample forgets the redirect recorded for its former URL"
    );
}

/// A pending URL pattern review is carried over with its source: its proposed and live patterns
/// and its labelled sample URLs name the new host. A review whose proposed pattern names the former
/// host in a spelling the move cannot rewrite is superseded instead.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_carry_a_pending_url_pattern_review_over_or_supersede_it_when_unmovable() {
    let pool = get_postgres_client().await;
    let movable = ListingSourceId::new();
    let unmovable = ListingSourceId::new();
    sync(
        &pool,
        vec![
            registered(movable, Some("https://old-home.example/")),
            registered(unmovable, Some("https://other-old.example/")),
        ],
    )
    .await;
    let pending_review = |listing_source_id: ListingSourceId, payload: serde_json::Value| {
        let pool = pool.clone();
        async move {
            let review_id = *ListingSourceId::new().as_uuid();
            sqlx::query(
                "INSERT INTO crawler_reviews \
                     (review_id, listing_source_id, artifact_type, status, reason, \
                      candidate_payload) \
                 VALUES ($1, $2, 'URL_PATTERN', 'PENDING_REVIEW', 'manual_url_pattern_required', \
                         $3)",
            )
            .bind(review_id)
            .bind(listing_source_id.as_uuid())
            .bind(payload)
            .execute(&pool)
            .await
            .unwrap();
            review_id
        }
    };
    let movable_review = pending_review(
        movable,
        serde_json::json!({
            "decision": {"type": "PATTERN", "value": r"old-home\.example/item/"},
            "current_pattern": null,
            "sample_labels": {
                "labelled_at": "2026-12-01T00:00:00Z",
                "labels": [{
                    "url": "https://old-home.example/item/1",
                    "label": "PRODUCT",
                    "reason": "an item",
                }],
            },
        }),
    )
    .await;
    let unmovable_review = pending_review(
        unmovable,
        serde_json::json!({
            "decision": {"type": "PATTERN", "value": r"other-old[.]example/item/"},
            "current_pattern": null,
        }),
    )
    .await;
    let version = |review_id: uuid::Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT candidate_version FROM crawler_reviews WHERE review_id = $1",
            )
            .bind(review_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let movable_version = version(movable_review).await;
    assert!(
        record_candidate(&pool, &movable, &moved_to_new_home())
            .await
            .unwrap()
    );
    let other_move = DetectedDomainMove::of_redirect(
        "other-old.example",
        &Url::parse("https://new-other.example/item/1").unwrap(),
    )
    .unwrap();
    assert!(
        record_candidate(&pool, &unmovable, &other_move)
            .await
            .unwrap()
    );

    sync(
        &pool,
        vec![
            registered(movable, Some("https://new-home.example/")),
            registered(unmovable, Some("https://new-other.example/")),
        ],
    )
    .await;

    let review = |review_id: uuid::Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, serde_json::Value)>(
                "SELECT status, candidate_payload FROM crawler_reviews WHERE review_id = $1",
            )
            .bind(review_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let (status, payload) = review(movable_review).await;
    assert_eq!(status, "PENDING_REVIEW");
    assert_eq!(payload["decision"]["value"], r"new\-home\.example/item/");
    assert_eq!(
        payload["sample_labels"]["labels"][0]["url"],
        "https://new-home.example/item/1"
    );
    assert!(
        version(movable_review).await > movable_version,
        "an edit based on the former candidate is refused as stale"
    );
    let move_states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM listing_source_domain_moves WHERE listing_source_id = ANY($1) \
         ORDER BY listing_source_id = $2",
    )
    .bind(vec![*movable.as_uuid(), *unmovable.as_uuid()])
    .bind(movable.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(move_states, ["APPLIED", "APPLIED"]);
    assert_eq!(review(unmovable_review).await.0, "SUPERSEDED");
}

/// A move still suspected from fewer redirecting pages than a candidate needs is not applied, even
/// when an operator points the presentation URL at its host: it is an ordinary root move, whose
/// URLs move one by one by their redirects.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_carry_nothing_over_for_a_move_only_suspected() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.old-home.example/"),
        )],
    )
    .await;
    sqlx::query(
        "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, last_source_listing_id) \
         VALUES ($1, 'https://www.old-home.example/item?id=1', 'record-1', 'product', '1')",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !record_evidence(
            &pool,
            &listing_source_id,
            &moved_to_new_home(),
            &Url::parse("https://www.old-home.example/item?id=1").unwrap(),
        )
        .await
        .unwrap()
    );

    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.new-home.example/"),
        )],
    )
    .await;

    let (url, state): (String, String) = sqlx::query_as(
        "SELECT u.url, m.state \
         FROM listing_source_urls u \
         JOIN listing_source_domain_moves m USING (listing_source_id) \
         WHERE u.listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (url.as_str(), state.as_str()),
        ("https://www.old-home.example/item?id=1", "SUSPECTED")
    );
}

/// A crawl root an operator moves to another host than the one the detected move leads to is an
/// ordinary root move: nothing is carried over, the qualification is cleared and the candidate
/// stays for the host the pages redirect to.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_carry_nothing_over_to_a_host_no_detected_move_leads_to() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.old-home.example/"),
        )],
    )
    .await;
    sqlx::query(
        "UPDATE listing_sources \
         SET qualification = 'QUALIFIED', qualification_note = 'a shop', qualified_at = NOW(), \
             qualified_by = 'HUMAN' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, last_source_listing_id) \
         VALUES ($1, 'https://www.old-home.example/item?id=1', 'record-1', 'product', '1')",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        record_candidate(&pool, &listing_source_id, &moved_to_new_home())
            .await
            .unwrap()
    );

    sync_gated(
        &pool,
        vec![registered(
            listing_source_id,
            Some("https://www.other-shop.example/"),
        )],
    )
    .await;

    let (url, qualification, state): (String, Option<String>, String) = sqlx::query_as(
        "SELECT u.url, s.qualification, m.state \
         FROM listing_source_urls u \
         JOIN listing_sources s USING (listing_source_id) \
         JOIN listing_source_domain_moves m USING (listing_source_id) \
         WHERE u.listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (url.as_str(), qualification, state.as_str()),
        ("https://www.old-home.example/item?id=1", None, "CANDIDATE")
    );
}

/// A source that leaves the scope keeps its crawl root, crawl state and URLs with crawling
/// disabled, and comes back with them when the scope holds it again with the same URL.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_history_of_a_source_that_leaves_and_returns_to_the_scope() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    let root = "https://shop.example/";
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;
    crawl_once(&pool, listing_source_id, root).await;
    sqlx::query(
        "UPDATE listing_source_urls SET last_scraped_hash = 'page', \
             last_scraped_schema_fingerprint = 'schema', last_captured_raw_input_sha256 = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(vec![9_u8; 32])
    .execute(&pool)
    .await
    .unwrap();
    let crawled = crawl_state(&pool, listing_source_id).await;

    sync(&pool, vec![]).await;

    let enabled: bool = sqlx::query_scalar(
        "SELECT crawl_enabled FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!enabled);
    assert_eq!(crawl_state(&pool, listing_source_id).await, crawled);
    assert_eq!(stored_urls(&pool, listing_source_id).await, 1);
    assert!(due_crawl_roots(&pool).await.is_empty());

    assert_eq!(
        page_fences(&pool, listing_source_id).await,
        (true, true, true)
    );

    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;
    assert_eq!(crawl_state(&pool, listing_source_id).await, crawled);
    // Its pages are observed afresh, since what it captured while leaving may have been refused;
    // a removal it captured last is sent again.
    assert_eq!(
        page_fences(&pool, listing_source_id).await,
        (false, false, false)
    );

    // A refresh that keeps the source in scope keeps what its pages last captured.
    sqlx::query(
        "UPDATE listing_source_urls SET last_scraped_hash = 'page', \
             last_scraped_schema_fingerprint = 'schema', last_captured_raw_input_sha256 = $2 \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(vec![9_u8; 32])
    .execute(&pool)
    .await
    .unwrap();
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;
    assert_eq!(
        page_fences(&pool, listing_source_id).await,
        (true, true, true)
    );
}

/// A page whose last capture was its listing is scraped and sent again when its source returns to
/// the scope, and keeps that capture, which copy pages and reclassification rely on.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_captured_listing_of_a_page_whose_source_returns_to_the_scope() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    let root = "https://shop.example/";
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;
    crawl_once(&pool, listing_source_id, root).await;
    sqlx::query(
        "UPDATE listing_source_urls SET last_scraped_hash = 'page', \
             last_scraped_schema_fingerprint = 'schema', last_captured_raw_input_sha256 = $2, \
             last_captured_title = 'Vase' \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(vec![9_u8; 32])
    .execute(&pool)
    .await
    .unwrap();

    sync(&pool, vec![]).await;
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;

    assert_eq!(
        page_fences(&pool, listing_source_id).await,
        (false, false, true)
    );
}

/// Whether the source's page carries its last scrape hash, schema fingerprint and capture hash.
async fn page_fences(pool: &PgPool, listing_source_id: ListingSourceId) -> (bool, bool, bool) {
    sqlx::query_as(
        "SELECT last_scraped_hash IS NOT NULL, last_scraped_schema_fingerprint IS NOT NULL, \
                last_captured_raw_input_sha256 IS NOT NULL \
         FROM listing_source_urls WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A source a human labelled stays disabled while the scope keeps admitting it and keeps its crawl
/// root and URLs; once the label is cleared, the next sync enables it again with a new failure
/// streak.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_a_labelled_source_disabled_until_its_label_is_cleared() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    let root = "https://gallery.example/";
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;
    crawl_once(&pool, listing_source_id, root).await;
    let reviews = CrawlerReviewRepository::new(pool.clone());
    let not_an_eshop = SourceLabelRequest::new(SourceLabel::NotAnEshop, None).unwrap();

    reviews
        .label_source(&listing_source_id, ReviewActor::Human, &not_an_eshop)
        .await
        .unwrap();
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;

    assert!(!crawl_enabled(&pool, listing_source_id).await);
    assert_eq!(
        crawl_state(&pool, listing_source_id).await.1.as_deref(),
        Some(root)
    );
    assert_eq!(stored_urls(&pool, listing_source_id).await, 1);

    reviews
        .clear_source_label(&listing_source_id, ReviewActor::Human)
        .await
        .unwrap();
    assert!(
        !crawl_enabled(&pool, listing_source_id).await,
        "clearing leaves enabling to the scope"
    );
    sync(&pool, vec![registered(listing_source_id, Some(root))]).await;

    assert!(crawl_enabled(&pool, listing_source_id).await);
    let cleared = crawl_state(&pool, listing_source_id).await;
    assert_eq!((cleared.5, cleared.6, cleared.7), (0, None, None));
}

async fn crawl_enabled(pool: &PgPool, listing_source_id: ListingSourceId) -> bool {
    sqlx::query_scalar("SELECT crawl_enabled FROM listing_sources WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One snapshot that swaps two crawl hosts between sources, or hands a disabled source's host to
/// another source, applies without tripping the one-host-per-enabled-source index.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_apply_a_snapshot_that_swaps_crawl_hosts_between_sources() {
    let pool = get_postgres_client().await;
    let repository =
        ListingSourceRegistrationRepositoryImpl::new(pool.clone(), QualificationGate::Off);
    let first = ListingSourceId::new();
    let second = ListingSourceId::new();
    let leaving = ListingSourceId::new();
    repository
        .apply_snapshot(&[
            scoped(first, true, Some("https://a.example/")),
            scoped(second, true, Some("https://b.example/")),
            scoped(leaving, true, Some("https://c.example/")),
        ])
        .await
        .unwrap();

    let swapped = repository
        .apply_snapshot(&[
            scoped(first, true, Some("https://b.example/")),
            scoped(second, true, Some("https://c.example/")),
        ])
        .await
        .unwrap();

    assert_eq!((swapped.disabled, swapped.moved_crawl_roots), (1, 2));
    let mut expected = vec![
        (first, "https://b.example/".to_owned()),
        (second, "https://c.example/".to_owned()),
    ];
    expected.sort();
    assert_eq!(due_crawl_roots(&pool).await, expected);
}

/// The schema keeps two crawl-enabled sources off one crawl host, whatever writes them.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_second_crawl_enabled_source_on_one_crawl_host() {
    let pool = get_postgres_client().await;
    let repository =
        ListingSourceRegistrationRepositoryImpl::new(pool.clone(), QualificationGate::Off);

    let refused = repository
        .apply_snapshot(&[
            scoped(ListingSourceId::new(), true, Some("https://shop.example/")),
            scoped(
                ListingSourceId::new(),
                true,
                Some("https://www.shop.example/"),
            ),
        ])
        .await;

    assert!(refused.is_err());
    let sources: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM listing_sources")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sources, 0, "the refused snapshot commits nothing");
}

/// A stored crawl root that is not the one its URL derives is invalid crawler state: candidate
/// selection fails closed instead of crawling it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_fail_closed_on_a_persisted_crawl_root_its_url_does_not_derive() {
    let pool = get_postgres_client().await;
    sqlx::query(
        "INSERT INTO listing_sources \
             (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
              crawl_root_url, crawl_host) \
         VALUES ($1, 'Corrupt', 'corrupt', TRUE, 'https://shop.example/', 'other.example')",
    )
    .bind(*ListingSourceId::new().as_uuid())
    .execute(&pool)
    .await
    .unwrap();

    let candidates = SpiderCandidateServiceImpl::new(pool.clone())
        .get_candidates(10, &[])
        .await;

    assert!(matches!(candidates, Err(sqlx::Error::Decode(_))));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_default_ad_hoc_listing_sources_to_crawl_disabled() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_name, listing_source_slug) \
         VALUES ($1, 'Ad hoc', 'ad-hoc')",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let enabled: bool = sqlx::query_scalar(
        "SELECT crawl_enabled FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!enabled);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_roll_back_snapshot_when_final_disable_update_fails_and_retry_after_trigger_removal()
{
    let pool = get_postgres_client().await;
    let repository =
        ListingSourceRegistrationRepositoryImpl::new(pool.clone(), QualificationGate::Off);
    let kept = ListingSourceId::new();
    let removed = ListingSourceId::new();
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
          crawl_root_url, crawl_host, url_pattern, url_pattern_state, url_pattern_matching, \
          last_crawled, \
          crawl_failure_count, last_crawl_error_kind, next_crawl_at, created, updated) \
         VALUES \
         ($1, 'Old kept source', 'old-kept-source', TRUE, \
          'https://kept.example.com/', 'kept.example.com', '/products/', 'MATCHED', 'FULL_URL_SEARCH', \
          NOW() - INTERVAL '1 day', 3, 'HTTP_500', NOW() + INTERVAL '1 hour', NOW(), NOW()), \
         ($2, 'Removed source', 'removed-source', TRUE, \
          'https://removed.example.com/', 'removed.example.com', '/stock/', 'MATCHED', 'FULL_URL_SEARCH', \
          NOW() - INTERVAL '2 days', 4, 'TIMEOUT', NOW() + INTERVAL '2 hours', NOW(), NOW())",
    )
    .bind(kept.as_uuid())
    .bind(removed.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let source_rows = || async {
        sqlx::query_as::<_, ListingSourceRow>(
            "SELECT listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, \
                    created, updated \
             FROM listing_sources ORDER BY listing_source_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let crawl_states = || async {
        let mut states = vec![
            crawl_state(&pool, kept).await,
            crawl_state(&pool, removed).await,
        ];
        states.sort();
        states
    };
    let source_rows_before = source_rows().await;
    let crawl_states_before = crawl_states().await;
    let snapshot = [scoped(kept, true, Some("https://kept.example.com/"))];

    sqlx::query(
        "CREATE FUNCTION fail_listing_source_snapshot_disable() RETURNS trigger \
         LANGUAGE plpgsql AS $$ \
         BEGIN \
             RAISE EXCEPTION 'injected listing source disable failure'; \
         END; \
         $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_listing_source_snapshot_disable \
         BEFORE UPDATE OF crawl_enabled ON listing_sources \
         FOR EACH ROW \
         WHEN (OLD.crawl_enabled IS TRUE AND NEW.crawl_enabled IS FALSE) \
         EXECUTE FUNCTION fail_listing_source_snapshot_disable()",
    )
    .execute(&pool)
    .await
    .unwrap();

    let failed_snapshot = repository.apply_snapshot(&snapshot).await;

    sqlx::query("DROP TRIGGER fail_listing_source_snapshot_disable ON listing_sources")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION fail_listing_source_snapshot_disable()")
        .execute(&pool)
        .await
        .unwrap();

    assert!(failed_snapshot.is_err());
    assert_eq!(source_rows().await, source_rows_before);
    assert_eq!(crawl_states().await, crawl_states_before);

    let retry = repository.apply_snapshot(&snapshot).await;
    assert!(matches!(retry, Ok(result) if result.disabled == 1 && result.moved_crawl_roots == 0));
    let enabled: Vec<(uuid::Uuid, String, bool)> = sqlx::query_as(
        "SELECT listing_source_id, listing_source_name, crawl_enabled \
         FROM listing_sources ORDER BY listing_source_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(enabled.contains(&(*kept.as_uuid(), "Test source".to_owned(), true)));
    assert!(enabled.contains(&(*removed.as_uuid(), "Removed source".to_owned(), false)));
    assert_eq!(
        crawl_states().await,
        crawl_states_before,
        "neither the kept nor the disabled source's crawl state changes"
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_admit_to_the_raw_capture_scope_exactly_the_sources_the_latest_refresh_admits() {
    let pool = get_postgres_client().await;
    let (kept, withdrawn, unknown) = (
        ListingSourceId::new(),
        ListingSourceId::new(),
        ListingSourceId::new(),
    );
    let scope = PostgresCrawlScope::new(pool.clone());
    // Under the gate neither source is qualified, so neither is crawled yet; a qualification
    // pause is not a scope change, and pages already scraped still count.
    sync_gated(
        &pool,
        vec![
            registered(kept, Some("https://kept-shop.example/")),
            registered(withdrawn, Some("https://withdrawn-shop.example/")),
        ],
    )
    .await;

    let admitted = scope
        .in_scope(&[kept, withdrawn, unknown])
        .await
        .unwrap_or_else(|error| panic!("read the scope: {error}"));
    assert_eq!(HashSet::from([kept, withdrawn]), admitted);

    // The next refresh no longer reports the withdrawn source.
    sync_gated(
        &pool,
        vec![registered(kept, Some("https://kept-shop.example/"))],
    )
    .await;

    let admitted = scope
        .in_scope(&[kept, withdrawn, unknown])
        .await
        .unwrap_or_else(|error| panic!("read the scope: {error}"));
    assert_eq!(HashSet::from([kept]), admitted);
}
