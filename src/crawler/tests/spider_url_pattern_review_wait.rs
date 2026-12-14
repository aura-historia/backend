//! A spider crawl that waits on a manual URL-pattern review while an operator decides it, with
//! the crawler's PostgreSQL repositories behind the spider service and the spider scheduler's
//! record of the wait.

use crawler::CrawlerReviewId;
use crawler::review::model::{ReviewActor, UrlPatternDecision, UrlPatternReviewCandidate};
use crawler::review::page_coverage::IncompleteCoverage;
use crawler::review::repository::{Approval, CrawlerReviewRepository};
use crawler::spider::candidate_service::{
    SPIDER_RECRAWL_INTERVAL, SpiderCandidateService, SpiderCandidateServiceImpl,
    UrlPatternReviewWaitWrite,
};
use crawler::spider::classification::product_url_pattern::UrlPatternMatching;
use crawler::spider::classification::url_metadata_repository::UrlMetadataRepositoryImpl;
use crawler::spider::classification::url_pattern_repository::ListingSourceUrlPatternRepositoryImpl;
use crawler::spider::classification::url_pattern_service::{
    MANUAL_URL_PATTERN_REASON, UrlPatternAuthoring, UrlPatternServiceImpl,
};
use crawler::spider::crawl_frontier_repository::CrawlFrontierRepositoryImpl;
use crawler::spider::crawled_root::CrawledRoot;
use crawler::spider::discovery::frontier::{CrawlDiscovery, CrawlKind};
use crawler::spider::discovery::sitemap::reader::SitemapSection;
use crawler::spider::discovery::website_spider::{
    CrawlBudgetScale, CrawlCompletion, CrawlDiagnostics, CrawlPace, CrawledPage, MockSpider,
    SpiderCrawl,
};
use crawler::spider::service::{
    REVIEW_SAMPLE_URLS, SpiderRunResult, SpiderService, SpiderServiceConfig, SpiderServiceError,
    SpiderServiceImpl,
};
use crawler::spider::utils::url::CrawledUrl;
use listing_source_core::ListingSourceId;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use test_api::*;
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");
const CRAWL_HOST: &str = "mid-crawl.example.com";
const CRAWL_ROOT_URL: &str = "https://mid-crawl.example.com/";
/// Pages crawled before the spider classifies: a review an operator decides opens on a sample
/// of the review's size.
const THRESHOLD: usize = REVIEW_SAMPLE_URLS;
/// Pages crawled after the operator decided the review.
const PAGES_AFTER_DECISION: usize = 7;

/// A crawl whose sitemaps listed `sitemap_sections` and whose pages the test delivers through the
/// returned sender; dropping it ends the crawl as completed.
fn crawl_fed_by_the_test(
    sitemap_sections: Vec<SitemapSection>,
) -> (mpsc::Sender<CrawledPage>, MockSpider) {
    let (pages_tx, pages_rx) = mpsc::channel(64);
    let (diagnostics_tx, diagnostics_rx) = oneshot::channel();
    diagnostics_tx.send(CrawlDiagnostics::default()).unwrap();
    let mut spider = MockSpider::new();
    let (discovery_tx, discovery_rx) = oneshot::channel();
    discovery_tx.send(CrawlDiscovery::default()).unwrap();
    spider.expect_crawl().return_once(move |_| {
        Box::pin(async move {
            Ok(SpiderCrawl {
                pages: pages_rx,
                diagnostics: diagnostics_rx,
                discovery: discovery_rx,
                sitemap_sections,
            })
        })
    });
    (pages_tx, spider)
}

/// The shop's page `index`: every other page is an item page.
fn shop_page(index: usize) -> CrawledPage {
    let path = if index.is_multiple_of(2) {
        format!("/item/{index}")
    } else {
        format!("/about/{index}")
    };
    CrawledPage::new(CrawledUrl::new(
        url::Url::parse(&format!("https://{CRAWL_HOST}{path}")).unwrap(),
    ))
}

/// The sections of a crawl whose sitemaps listed the shop's item pages in a product sitemap.
fn product_sitemap_sections() -> Vec<SitemapSection> {
    vec![SitemapSection {
        url: format!("https://{CRAWL_HOST}/product-sitemap.xml"),
        pages: 2,
        examples: vec![
            format!("https://{CRAWL_HOST}/item/0"),
            format!("https://{CRAWL_HOST}/item/2"),
        ],
    }]
}

/// The validation summary's record of [`product_sitemap_sections`].
fn recorded_product_sitemap_sections() -> Value {
    json!([{
        "url": format!("https://{CRAWL_HOST}/product-sitemap.xml"),
        "pages": 2,
        "examples": [format!("https://{CRAWL_HOST}/item/0"), format!("https://{CRAWL_HOST}/item/2")],
    }])
}

async fn send_pages(pages: &mpsc::Sender<CrawledPage>, indexes: std::ops::Range<usize>) {
    for index in indexes {
        pages.send(shop_page(index)).await.unwrap();
    }
}

/// Polls `probe` until it yields a value, failing the test after ten seconds.
async fn eventually<T, F, Fut>(what: &str, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(value) = probe().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// A ListingSource crawled from [`CRAWL_ROOT_URL`] whose URL pattern an operator writes (`manual`
/// authoring), with the crawler's PostgreSQL repositories behind the spider service.
struct ManualCrawlFixture {
    pool: PgPool,
    listing_source_id: ListingSourceId,
    review_repository: CrawlerReviewRepository,
}

impl ManualCrawlFixture {
    async fn new() -> Self {
        let pool = get_postgres_client().await;
        let listing_source_id = ListingSourceId::new();
        sqlx::query(
            "INSERT INTO listing_sources \
             (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, crawl_root_url, crawl_host) \
             VALUES ($1, 'Mid-crawl source', 'mid-crawl-source', TRUE, $2, $3)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(CRAWL_ROOT_URL)
        .bind(CRAWL_HOST)
        .execute(&pool)
        .await
        .unwrap();
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        Self {
            pool,
            listing_source_id,
            review_repository,
        }
    }

    /// Starts a crawl of the source whose sitemaps listed `sitemap_sections` and whose pages the
    /// test delivers through the returned sender; dropping the sender ends the crawl as completed.
    fn start_crawl(
        &self,
        sitemap_sections: Vec<SitemapSection>,
    ) -> (
        mpsc::Sender<CrawledPage>,
        JoinHandle<Result<SpiderRunResult, SpiderServiceError>>,
    ) {
        let (pages, spider) = crawl_fed_by_the_test(sitemap_sections);
        let service = SpiderServiceImpl::new(
            SpiderServiceConfig {
                db_batch_size: 5,
                ..SpiderServiceConfig::default()
            },
            Box::new(spider),
            Box::new(UrlPatternServiceImpl::new(
                Arc::new(ListingSourceUrlPatternRepositoryImpl::new(
                    self.pool.clone(),
                )),
                UrlPatternAuthoring::Manual {
                    review_repository: self.review_repository.clone(),
                },
            )),
            Arc::new(UrlMetadataRepositoryImpl::new(self.pool.clone())),
            Arc::new(CrawlFrontierRepositoryImpl::new(self.pool.clone())),
        );
        let listing_source_id = self.listing_source_id;
        let crawl = tokio::spawn(async move {
            service
                .run(
                    &listing_source_id,
                    CRAWL_ROOT_URL,
                    THRESHOLD,
                    CrawlPace::default(),
                    CrawlBudgetScale::STANDARD,
                    CrawlKind::Full,
                )
                .await
        });
        (pages, crawl)
    }

    /// Delivers the crawl's pages up to its threshold and returns the manual URL-pattern review
    /// the crawl waits on, once the crawl has stored those pages.
    async fn crawl_until_the_review_waits(
        &self,
        pages: &mpsc::Sender<CrawledPage>,
    ) -> CrawlerReviewId {
        send_pages(pages, 0..THRESHOLD).await;
        let review_id = eventually("the manual URL-pattern review", || async {
            self.review_repository
                .latest_pending_url_pattern_review_id(&self.listing_source_id)
                .await
                .unwrap()
        })
        .await;
        eventually("the URLs crawled before the decision", || async {
            (self.stored_url_classes().await.len() == THRESHOLD).then_some(())
        })
        .await;
        review_id
    }

    /// Records the crawl's wait on `review_id` as the spider scheduler does once a crawl that
    /// waited on the review ends.
    async fn record_review_wait(&self, review_id: CrawlerReviewId) -> UrlPatternReviewWaitWrite {
        SpiderCandidateServiceImpl::new(self.pool.clone())
            .mark_crawl_awaiting_url_pattern_review(
                &CrawledRoot::new(self.listing_source_id, CRAWL_ROOT_URL),
                &review_id,
                None,
                OffsetDateTime::now_utc() + SPIDER_RECRAWL_INTERVAL,
            )
            .await
            .unwrap()
    }

    /// Opens the source's manual URL-pattern review and records the wait on it of an earlier
    /// crawl that ended while the review was pending.
    async fn review_an_earlier_crawl_waits_on(&self) -> CrawlerReviewId {
        let review_id = self
            .review_repository
            .create_url_pattern_review(
                &self.listing_source_id,
                MANUAL_URL_PATTERN_REASON,
                UrlPatternDecision::Undecided,
                &[format!("https://{CRAWL_HOST}/item/0")],
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            self.record_review_wait(review_id).await,
            UrlPatternReviewWaitWrite::Recorded
        );
        review_id
    }

    /// The source's recorded crawl outcome and the time it is due again.
    async fn crawl_schedule(&self) -> (Option<String>, Option<OffsetDateTime>) {
        sqlx::query_as(
            "SELECT last_crawl_outcome, next_crawl_at FROM listing_sources WHERE listing_source_id = $1",
        )
        .bind(self.listing_source_id.as_uuid())
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The sitemap sections the review's validation summary records, null when it records none.
    async fn recorded_sitemap_sections(&self, review_id: CrawlerReviewId) -> Value {
        sqlx::query_scalar(
            "SELECT COALESCE(validation_summary -> 'sitemap_sections', 'null'::jsonb) \
             FROM crawler_reviews WHERE review_id = $1",
        )
        .bind(review_id.as_uuid())
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn stored_url_classes(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT url, url_class FROM listing_source_urls WHERE listing_source_id = $1 ORDER BY url",
        )
        .bind(self.listing_source_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

/// Writes `pattern` as the review's decision, as an operator does in the console.
async fn stage_pattern(
    repository: &CrawlerReviewRepository,
    review_id: CrawlerReviewId,
    pattern: &str,
) {
    repository
        .update_candidate_payload(
            review_id,
            ReviewActor::Human,
            repository.candidate_version(review_id).await.unwrap(),
            json!(UrlPatternReviewCandidate {
                decision: UrlPatternDecision::Pattern {
                    value: pattern.to_owned(),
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
}

/// Approves the review's current candidate, as an operator does in the console.
async fn approve_candidate(repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) {
    repository
        .approve_review(
            review_id,
            ReviewActor::Human,
            Approval {
                expected_candidate_version: repository.candidate_version(review_id).await.unwrap(),
                notes: None,
                incomplete_coverage: IncompleteCoverage::Refuse,
            },
        )
        .await
        .unwrap();
}

/// The crawl opens a manual URL-pattern review at its threshold and stores its URLs without a
/// pattern; the operator approves a pattern while it still crawls. Every URL of the crawl, those
/// it stores after the approval among them, ends up classified with the approved pattern, and
/// the crawl completes instead of waiting on the review.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_classify_urls_and_complete_when_url_pattern_review_is_approved_during_the_crawl() {
    let fixture = ManualCrawlFixture::new().await;
    let (pages, crawl) = fixture.start_crawl(Vec::new());

    let review_id = fixture.crawl_until_the_review_waits(&pages).await;
    stage_pattern(&fixture.review_repository, review_id, "/item/").await;
    approve_candidate(&fixture.review_repository, review_id).await;
    send_pages(&pages, THRESHOLD..THRESHOLD + PAGES_AFTER_DECISION).await;
    drop(pages);
    let run = crawl
        .await
        .unwrap()
        .unwrap_or_else(|error| panic!("crawl: {error}"));

    let crawled = THRESHOLD + PAGES_AFTER_DECISION;
    let item_pages = crawled.div_ceil(2);
    assert_eq!(
        run.pending_url_pattern_review, None,
        "the crawl no longer waits on the approved review"
    );
    assert_eq!(run.completion, CrawlCompletion::Completed);
    assert_eq!(run.product_pattern.as_deref(), Some("/item/"));
    assert_eq!(run.product_urls_count, item_pages);
    let stored = fixture.stored_url_classes().await;
    assert_eq!(stored.len(), crawled);
    let misclassified: Vec<_> = stored
        .iter()
        .filter(|(url, class)| (class == "product") != url.contains("/item/"))
        .collect();
    assert!(
        misclassified.is_empty(),
        "every crawled URL is classified with the approved pattern: {misclassified:?}"
    );
}

/// The crawl opens a manual URL-pattern review at its threshold and stores its URLs without a
/// pattern; the operator rejects the review while it still crawls. A rejection stores no
/// decision, so the crawl ends still waiting on the review with its URLs unclassified, but its
/// wait is not recorded: the source keeps the crawl state the rejection left, without the
/// review-wait outcome and the timer that would hold it back.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_record_no_review_wait_when_url_pattern_review_is_rejected_during_the_crawl() {
    let fixture = ManualCrawlFixture::new().await;
    let (pages, crawl) = fixture.start_crawl(product_sitemap_sections());

    let review_id = fixture.crawl_until_the_review_waits(&pages).await;
    fixture
        .review_repository
        .reject_review(
            review_id,
            ReviewActor::Human,
            Some("not the shop's catalogue"),
            None,
        )
        .await
        .unwrap();
    let schedule_after_rejection = fixture.crawl_schedule().await;
    send_pages(&pages, THRESHOLD..THRESHOLD + PAGES_AFTER_DECISION).await;
    drop(pages);
    let run = crawl
        .await
        .unwrap()
        .unwrap_or_else(|error| panic!("crawl: {error}"));
    let wait_write = fixture.record_review_wait(review_id).await;

    assert_eq!(run.pending_url_pattern_review, Some(review_id));
    let stored = fixture.stored_url_classes().await;
    assert_eq!(stored.len(), THRESHOLD + PAGES_AFTER_DECISION);
    assert!(
        stored.iter().all(|(_, class)| class != "product"),
        "a rejection classifies no URL: {stored:?}"
    );
    assert_eq!(wait_write, UrlPatternReviewWaitWrite::ReviewNotPending);
    assert_eq!(
        fixture.recorded_sitemap_sections(review_id).await,
        recorded_product_sitemap_sections(),
        "the rejected review keeps the sections recorded when the crawl began to wait"
    );
    let schedule = fixture.crawl_schedule().await;
    assert_eq!(
        schedule, schedule_after_rejection,
        "the source keeps the crawl state the rejection left"
    );
    assert_eq!(
        schedule,
        (None, None),
        "no review-wait outcome or timer holds the source back"
    );
}

/// An earlier crawl left the source waiting on its manual URL-pattern review, and the source is
/// crawled again while the review is still pending, as it is once that wait has run out. The
/// crawl waits on the same review, and the operator rejects it while the crawl still runs. The
/// rejection releases the source and clears the earlier crawl's review-wait outcome, and the
/// crawl's own wait is not recorded, so the source reports no wait on a review it no longer has.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_clear_an_earlier_review_wait_when_its_review_is_rejected_during_a_later_crawl() {
    let fixture = ManualCrawlFixture::new().await;
    let review_id = fixture.review_an_earlier_crawl_waits_on().await;
    let (pages, crawl) = fixture.start_crawl(Vec::new());

    assert_eq!(
        fixture.crawl_until_the_review_waits(&pages).await,
        review_id
    );
    fixture
        .review_repository
        .reject_review(
            review_id,
            ReviewActor::Human,
            Some("not the shop's catalogue"),
            None,
        )
        .await
        .unwrap();
    let schedule_after_rejection = fixture.crawl_schedule().await;
    drop(pages);
    let run = crawl
        .await
        .unwrap()
        .unwrap_or_else(|error| panic!("crawl: {error}"));
    let wait_write = fixture.record_review_wait(review_id).await;

    assert_eq!(run.pending_url_pattern_review, Some(review_id));
    assert_eq!(wait_write, UrlPatternReviewWaitWrite::ReviewNotPending);
    assert_eq!(
        schedule_after_rejection,
        (None, None),
        "the rejection released the source and cleared the earlier crawl's review wait"
    );
    assert_eq!(
        fixture.crawl_schedule().await,
        (None, None),
        "the crawl that waited on the rejected review records no wait"
    );
}

/// A verdict that closes the URL-pattern review a crawl waits on.
#[derive(Clone, Copy, Debug)]
enum ClosingVerdict {
    Approve,
    Reject,
}

impl ClosingVerdict {
    async fn close(self, repository: &CrawlerReviewRepository, review_id: CrawlerReviewId) {
        match self {
            Self::Approve => approve_candidate(repository, review_id).await,
            Self::Reject => repository
                .reject_review(review_id, ReviewActor::Human, None, None)
                .await
                .unwrap(),
        }
    }
}

/// A crawl that records its wait on a URL-pattern review while a verdict on the review commits,
/// such as an approval just after the crawl's last re-read of the source's pattern, must not
/// hold back the source the verdict releases: the verdict releases the source in the transaction
/// that closes the review, so the wait write waits for it and then finds the review closed.
async fn assert_wait_written_while_the_verdict_commits_keeps_the_release(verdict: ClosingVerdict) {
    let fixture = Arc::new(ManualCrawlFixture::new().await);
    // An earlier crawl waits on the review, so the verdict has a source to release.
    let review_id = fixture.review_an_earlier_crawl_waits_on().await;
    if let ClosingVerdict::Approve = verdict {
        stage_pattern(&fixture.review_repository, review_id, "/item/").await;
    }
    // Holding the source's row stops the verdict at the source, after it has locked the review
    // but before it commits.
    let mut source_lock = fixture.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE")
        .bind(fixture.listing_source_id.as_uuid())
        .execute(&mut *source_lock)
        .await
        .unwrap();
    let closing = tokio::spawn({
        let fixture = Arc::clone(&fixture);
        async move { verdict.close(&fixture.review_repository, review_id).await }
    });
    wait_for_source_lock_waiters(&fixture.pool, 1).await;
    assert_eq!(
        fixture
            .review_repository
            .latest_pending_url_pattern_review_id(&fixture.listing_source_id)
            .await
            .unwrap(),
        Some(review_id),
        "{verdict:?} must reach the source before it commits the closed review"
    );
    // The crawl's last re-read found the review pending, and it records its wait now.
    let wait_write = tokio::spawn({
        let fixture = Arc::clone(&fixture);
        async move { fixture.record_review_wait(review_id).await }
    });
    wait_for_source_lock_waiters(&fixture.pool, 2).await;

    source_lock.commit().await.unwrap();

    closing.await.unwrap();
    assert_eq!(
        wait_write.await.unwrap(),
        UrlPatternReviewWaitWrite::ReviewNotPending
    );
    assert_eq!(
        fixture.crawl_schedule().await,
        (None, None),
        "{verdict:?} released the source and cleared its review wait, and the crawl's wait must \
         not hold it back or report it again"
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_release_when_the_review_wait_is_written_while_the_approval_commits() {
    assert_wait_written_while_the_verdict_commits_keeps_the_release(ClosingVerdict::Approve).await;
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_release_when_the_review_wait_is_written_while_the_rejection_commits() {
    assert_wait_written_while_the_verdict_commits_keeps_the_release(ClosingVerdict::Reject).await;
}

/// Waits until `count` statements on a ListingSource row are blocked on a lock.
async fn wait_for_source_lock_waiters(pool: &PgPool, count: i64) {
    eventually(
        &format!("{count} ListingSource statements waiting on a lock"),
        || async {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND wait_event_type = 'Lock' \
                   AND query LIKE '%listing_sources%'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            (waiting >= count).then_some(())
        },
    )
    .await;
}

/// A crawl records what its sitemaps listed, file by file, on the URL-pattern review it opens at
/// its threshold as it starts to wait, while it still crawls: the review's agents work it at once.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_record_the_sitemap_sections_on_the_url_pattern_review_the_crawl_waits_on() {
    let fixture = ManualCrawlFixture::new().await;
    let (pages, crawl) = fixture.start_crawl(product_sitemap_sections());

    let review_id = fixture.crawl_until_the_review_waits(&pages).await;
    assert_eq!(
        fixture.recorded_sitemap_sections(review_id).await,
        recorded_product_sitemap_sections(),
        "recorded before the crawl ends"
    );
    drop(pages);
    let run = crawl
        .await
        .unwrap()
        .unwrap_or_else(|error| panic!("crawl: {error}"));

    assert_eq!(run.pending_url_pattern_review, Some(review_id));
    assert_eq!(
        fixture.recorded_sitemap_sections(review_id).await,
        recorded_product_sitemap_sections()
    );
}
