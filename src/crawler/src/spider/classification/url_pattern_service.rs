use crate::CrawlerReviewId;
use listing_source_core::ListingSourceId;
use std::sync::Arc;

use crate::review::page_coverage::IncompleteCoverage;
use crate::review::repository::{Approval, CrawlerReviewRepository, ReviewRepositoryError};
#[cfg(test)]
use crate::spider::classification::product_url_pattern::UrlPatternMatching;
use crate::spider::classification::product_url_pattern::{
    ProductUrlPattern, ProductUrlPatternError,
};
use crate::spider::classification::url_classification_service::{
    UrlClassificationError, UrlClassificationService,
};
use crate::spider::classification::url_pattern_repository::{
    ListingSourceUrlPatternRepository, UrlPatternState,
};
use crate::spider::crawled_root::{CrawlOutcomeWrite, CrawledRoot, FullCrawlCoverage};

use crate::review::model::{
    ReviewActor, SitemapSection as ReviewSitemapSection, UrlPatternDecision,
};
use crate::spider::discovery::sitemap::reader::SitemapSection;
use thiserror::Error;
use tracing::debug;

/// Review reason for a URL pattern an operator has to write because LLM calls are disabled.
pub const MANUAL_URL_PATTERN_REASON: &str = "manual_url_pattern_required";

#[derive(Debug, Error)]
pub enum UrlPatternServiceError {
    #[error(transparent)]
    Repository(#[from] sqlx::Error),

    #[error(transparent)]
    Pattern(#[from] ProductUrlPatternError),

    #[error(transparent)]
    Classification(#[from] UrlClassificationError),

    #[error(transparent)]
    Review(#[from] ReviewRepositoryError),

    #[error(
        "URL pattern generation is blocked pending review '{review_id}' for ListingSource '{listing_source_id}'"
    )]
    PendingReview {
        listing_source_id: ListingSourceId,
        review_id: CrawlerReviewId,
    },
}

/// A ListingSource's completed URL classification: its product URL pattern, or a decided `NO_PATTERN`.
#[derive(Debug, Clone)]
pub enum DecidedUrlPattern {
    Pattern(ProductUrlPattern),
    NoPattern,
}

#[async_trait::async_trait]
#[mockall::automock]
pub trait UrlPatternService: Send + Sync {
    /// Loads the persisted pattern for `listing_source_id` from the repository.
    ///
    /// Returns `None` when no pattern has been stored yet or when the stored
    /// value is `NULL` in the database.
    async fn load_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<ProductUrlPattern>, UrlPatternServiceError>;

    async fn store_pattern(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: &ProductUrlPattern,
    ) -> Result<(), UrlPatternServiceError>;

    /// Whether classification asks the LLM to infer the pattern from the crawled URLs, which
    /// needs a sample of a minimum size. Otherwise it opens a review an operator or agent writes
    /// the pattern for, which any sample can open.
    fn infers_pattern(&self) -> bool;

    /// Clears a completed classification so a later crawl may infer again.
    async fn reset_pattern_classification(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), UrlPatternServiceError>;

    /// Re-reads the ListingSource's pattern state for a crawl that classifies with `crawl_pattern`: the
    /// decision stored while the crawl ran, such as the approval of a URL-pattern review it waits
    /// on, which is `NO_PATTERN` or a stored pattern other than `crawl_pattern`. `None` while the
    /// source is undecided or still holds `crawl_pattern`.
    async fn decision_stored_during_crawl(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_pattern: Option<&ProductUrlPattern>,
    ) -> Result<Option<DecidedUrlPattern>, UrlPatternServiceError>;

    /// Asks the inference client to classify a product URL pattern from `urls`, persists the
    /// result when one is found, and returns it.
    ///
    /// This is the fallback used when no stored pattern exists or when
    /// the stored pattern must be refreshed after a failed crawl. `crawl_pattern` is the pattern
    /// the crawl classifies with; a decision stored while the crawl ran
    /// ([`Self::decision_stored_during_crawl`]) is returned as-is, without inference or review.
    async fn classify_and_save(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_root_url: &str,
        crawl_pattern: Option<&ProductUrlPattern>,
        urls: &[String],
    ) -> Result<Option<ProductUrlPattern>, UrlPatternServiceError>;

    /// Records a full crawl of `root` now, while its ListingSource still has that crawl root,
    /// and, when `coverage` is complete, a complete crawl.
    async fn mark_as_crawled(
        &self,
        root: &CrawledRoot,
        coverage: FullCrawlCoverage,
    ) -> Result<CrawlOutcomeWrite, UrlPatternServiceError>;

    /// Records what the crawl's sitemaps listed, file by file, on the URL-pattern review
    /// `review_id` the crawl waits on, as evidence for the pattern's authors, while the review is
    /// pending (`docs/crawler/extraction-and-review.md#url-pattern-sample-evidence`). Without a review
    /// rail there is no review to record on.
    async fn record_sitemap_sections(
        &self,
        review_id: CrawlerReviewId,
        sections: &[SitemapSection],
    ) -> Result<(), UrlPatternServiceError>;
}

/// Where a ListingSource's product URL pattern comes from.
pub enum UrlPatternAuthoring {
    /// The LLM infers the pattern. With a review repository, the inferred pattern is recorded as
    /// a review and waits for approval, or, with `apply_directly`, is approved at once. A pending
    /// review for the source blocks inference either way.
    Inferred {
        classification_service: Box<dyn UrlClassificationService>,
        review_repository: Option<CrawlerReviewRepository>,
        apply_directly: bool,
    },
    /// An operator writes the pattern: classification opens an undecided review and makes no
    /// LLM call.
    Manual {
        review_repository: CrawlerReviewRepository,
    },
}

impl UrlPatternAuthoring {
    fn review_repository(&self) -> Option<&CrawlerReviewRepository> {
        match self {
            Self::Inferred {
                review_repository, ..
            } => review_repository.as_ref(),
            Self::Manual { review_repository } => Some(review_repository),
        }
    }
}

pub struct UrlPatternServiceImpl {
    repository: Arc<dyn ListingSourceUrlPatternRepository>,
    authoring: UrlPatternAuthoring,
}

impl UrlPatternServiceImpl {
    pub fn new(
        repository: Arc<dyn ListingSourceUrlPatternRepository>,
        authoring: UrlPatternAuthoring,
    ) -> Self {
        Self {
            repository,
            authoring,
        }
    }

    /// Whether the ListingSource's `NO_PATTERN` is an agent decision that expired, so the crawl
    /// decides the source again instead of keeping it out of product crawling for good.
    async fn no_pattern_expired(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<bool, UrlPatternServiceError> {
        match self.authoring.review_repository() {
            Some(review_repository) => Ok(review_repository
                .agent_no_pattern_expired(listing_source_id)
                .await?),
            None => Ok(false),
        }
    }

    async fn open_review(
        &self,
        review_repository: &CrawlerReviewRepository,
        listing_source_id: &ListingSourceId,
        reason: &str,
        decision: UrlPatternDecision,
        urls: &[String],
    ) -> Result<CrawlerReviewId, UrlPatternServiceError> {
        let current_pattern = self.load_pattern(listing_source_id).await?;
        Ok(review_repository
            .create_url_pattern_review(
                listing_source_id,
                reason,
                decision,
                urls,
                current_pattern.as_ref(),
            )
            .await?)
    }
}

#[async_trait::async_trait]
impl UrlPatternService for UrlPatternServiceImpl {
    fn infers_pattern(&self) -> bool {
        matches!(self.authoring, UrlPatternAuthoring::Inferred { .. })
    }

    #[tracing::instrument(skip(self), fields(listing_source_id = %listing_source_id))]
    async fn load_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<ProductUrlPattern>, UrlPatternServiceError> {
        let record = self.repository.find_pattern(listing_source_id).await?;

        let Some(record) = record else {
            return Ok(None);
        };

        Ok(ProductUrlPattern::from_stored(
            record.url_pattern.as_deref(),
            record.url_pattern_exclude.as_deref(),
            record.url_pattern_matching,
            record.url_pattern_requires_product_markup,
            record.url_pattern_listing_rows,
            record.url_pattern_product_page_selector.as_deref(),
        )?)
    }

    async fn store_pattern(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: &ProductUrlPattern,
    ) -> Result<(), UrlPatternServiceError> {
        self.repository
            .save_pattern(listing_source_id, Some(pattern))
            .await?;
        Ok(())
    }

    async fn reset_pattern_classification(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), UrlPatternServiceError> {
        self.repository
            .save_pattern(listing_source_id, None)
            .await?;
        Ok(())
    }

    async fn decision_stored_during_crawl(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_pattern: Option<&ProductUrlPattern>,
    ) -> Result<Option<DecidedUrlPattern>, UrlPatternServiceError> {
        let Some(record) = self.repository.find_pattern(listing_source_id).await? else {
            return Ok(None);
        };
        if record.url_pattern_state == UrlPatternState::NoPattern {
            return Ok(Some(DecidedUrlPattern::NoPattern));
        }
        let stored = match record.url_pattern_state {
            UrlPatternState::Matched => ProductUrlPattern::from_stored(
                record.url_pattern.as_deref(),
                record.url_pattern_exclude.as_deref(),
                record.url_pattern_matching,
                record.url_pattern_requires_product_markup,
                record.url_pattern_listing_rows,
                record.url_pattern_product_page_selector.as_deref(),
            )?,
            _ => None,
        };
        Ok(stored
            .filter(|stored| crawl_pattern.is_none_or(|pattern| !pattern.same_regexes(stored)))
            .map(DecidedUrlPattern::Pattern))
    }

    #[tracing::instrument(
        skip(self, crawl_pattern, urls),
        fields(listing_source_id = %listing_source_id, crawl_root_url = %crawl_root_url, url_count = urls.len())
    )]
    async fn classify_and_save(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_root_url: &str,
        crawl_pattern: Option<&ProductUrlPattern>,
        urls: &[String],
    ) -> Result<Option<ProductUrlPattern>, UrlPatternServiceError> {
        match self
            .decision_stored_during_crawl(listing_source_id, crawl_pattern)
            .await?
        {
            Some(DecidedUrlPattern::NoPattern)
                if !self.no_pattern_expired(listing_source_id).await? =>
            {
                return Ok(None);
            }
            Some(DecidedUrlPattern::NoPattern) => {
                tracing::info!(
                    event = "crawler.spider.no_pattern_expired",
                    crawl_root_url,
                    "The agents' NO_PATTERN decision expired; classification decides the ListingSource again"
                );
                self.reset_pattern_classification(listing_source_id).await?;
            }
            Some(DecidedUrlPattern::Pattern(stored)) => {
                debug!(
                    crawl_root_url,
                    "Using product URL pattern stored during the crawl"
                );
                return Ok(Some(stored));
            }
            None => {}
        }

        if let Some(review_repository) = self.authoring.review_repository()
            && let Some(review_id) = review_repository
                .latest_pending_url_pattern_review_id(listing_source_id)
                .await?
        {
            return Err(UrlPatternServiceError::PendingReview {
                listing_source_id: *listing_source_id,
                review_id,
            });
        }

        let (classification_service, review_repository, apply_directly) = match &self.authoring {
            UrlPatternAuthoring::Inferred {
                classification_service,
                review_repository,
                apply_directly,
            } => (classification_service, review_repository, *apply_directly),
            UrlPatternAuthoring::Manual { review_repository } => {
                let review_id = self
                    .open_review(
                        review_repository,
                        listing_source_id,
                        MANUAL_URL_PATTERN_REASON,
                        UrlPatternDecision::Undecided,
                        urls,
                    )
                    .await?;
                debug!(
                    review_id = %review_id,
                    "Manual URL pattern review opened; crawl waits for an operator pattern"
                );
                return Err(UrlPatternServiceError::PendingReview {
                    listing_source_id: *listing_source_id,
                    review_id,
                });
            }
        };

        self.repository
            .increment_listing_source_llm_calls(listing_source_id, 1)
            .await?;
        let inferred = classification_service
            .find_product_url_pattern(urls)
            .await?;
        let pattern = inferred.clone().map(ProductUrlPattern::from);

        if let Some(review_repository) = review_repository {
            let review_id = self
                .open_review(
                    review_repository,
                    listing_source_id,
                    "url_pattern_generation",
                    UrlPatternDecision::inferred(inferred.as_ref()),
                    urls,
                )
                .await?;
            if apply_directly {
                // Approval stores the pattern, so the review records what became active. A URL
                // pattern has no page coverage to acknowledge.
                let expected_candidate_version =
                    review_repository.candidate_version(review_id).await?;
                review_repository
                    .approve_review(
                        review_id,
                        ReviewActor::System,
                        Approval {
                            expected_candidate_version,
                            notes: Some("Applied directly by CRAWLER_AUTHORING_MODE=auto"),
                            incomplete_coverage: IncompleteCoverage::Refuse,
                        },
                    )
                    .await?;
                debug!(crawl_root_url, review_id = %review_id, "Applied inferred product URL pattern");
                return Ok(pattern);
            }
            return Err(UrlPatternServiceError::PendingReview {
                listing_source_id: *listing_source_id,
                review_id,
            });
        }

        match pattern.as_ref() {
            Some(pattern) => {
                self.store_pattern(listing_source_id, pattern).await?;
                debug!(crawl_root_url, "Persisted product URL pattern");
            }
            None => {
                self.repository.save_no_pattern(listing_source_id).await?;
                debug!(crawl_root_url, "Persisted no product URL pattern");
            }
        }

        Ok(pattern)
    }

    #[tracing::instrument(skip(self), fields(listing_source_id = %root.listing_source_id))]
    async fn mark_as_crawled(
        &self,
        root: &CrawledRoot,
        coverage: FullCrawlCoverage,
    ) -> Result<CrawlOutcomeWrite, UrlPatternServiceError> {
        Ok(self.repository.mark_as_crawled(root, coverage).await?)
    }

    #[tracing::instrument(skip(self, sections), fields(review_id = %review_id, sections = sections.len()))]
    async fn record_sitemap_sections(
        &self,
        review_id: CrawlerReviewId,
        sections: &[SitemapSection],
    ) -> Result<(), UrlPatternServiceError> {
        let Some(review_repository) = self.authoring.review_repository() else {
            return Ok(());
        };
        let sections: Vec<ReviewSitemapSection> = sections
            .iter()
            .map(|section| ReviewSitemapSection {
                url: section.url.clone(),
                pages: section.pages,
                examples: section.examples.clone(),
            })
            .collect();
        let recorded = review_repository
            .record_sitemap_sections(review_id, &sections)
            .await?;
        debug!(
            recorded,
            "Recorded the crawl's sitemap sections on its URL-pattern review"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::classification::url_classification_service::MockUrlClassificationService;
    use crate::spider::classification::url_pattern_repository::ListingSourceUrlPatternRepositoryImpl;
    use crate::spider::classification::url_pattern_repository::{
        ListingSourceUrlPatternRecord, MockListingSourceUrlPatternRepository,
    };
    use regex::Regex;
    use test_api::IntegrationTestService as _;

    /// A stored pattern that differs from the crawl's only by its exclusion is a decision made
    /// while the crawl ran.
    #[tokio::test]
    async fn should_read_a_changed_exclusion_as_a_decision_stored_during_the_crawl() {
        let listing_source_id = ListingSourceId::new();
        let mut repository = MockListingSourceUrlPatternRepository::new();
        repository.expect_find_pattern().returning(move |_| {
            Box::pin(async move {
                Ok(Some(ListingSourceUrlPatternRecord {
                    listing_source_id,
                    url_pattern: Some("/item/".to_owned()),
                    url_pattern_exclude: Some("gift-card".to_owned()),
                    url_pattern_matching: Some(UrlPatternMatching::FullUrlSearch),
                    url_pattern_requires_product_markup: false,
                    url_pattern_listing_rows: None,
                    url_pattern_product_page_selector: None,
                    url_pattern_state: UrlPatternState::Matched,
                    last_crawled: None,
                }))
            })
        });
        let service = UrlPatternServiceImpl::new(
            Arc::new(repository),
            UrlPatternAuthoring::Inferred {
                classification_service: Box::new(MockUrlClassificationService::new()),
                review_repository: None,
                apply_directly: false,
            },
        );
        let without_exclusion = ProductUrlPattern::parse("/item/").unwrap();
        let with_exclusion = without_exclusion
            .clone()
            .with_exclude(Some("gift-card"))
            .unwrap();

        let changed = service
            .decision_stored_during_crawl(&listing_source_id, Some(&without_exclusion))
            .await
            .unwrap();
        let unchanged = service
            .decision_stored_during_crawl(&listing_source_id, Some(&with_exclusion))
            .await
            .unwrap();

        assert!(matches!(
            changed,
            Some(DecidedUrlPattern::Pattern(pattern))
                if pattern.exclude_source() == Some("gift-card")
        ));
        assert!(unchanged.is_none());
    }

    #[tokio::test]
    async fn should_not_reclassify_a_completed_no_pattern_source_until_reset() {
        let listing_source_id = ListingSourceId::new();
        let mut repository = MockListingSourceUrlPatternRepository::new();
        repository
            .expect_find_pattern()
            .times(1)
            .returning(move |_| {
                Box::pin(async move {
                    Ok(Some(ListingSourceUrlPatternRecord {
                        listing_source_id,
                        url_pattern: None,
                        url_pattern_exclude: None,
                        url_pattern_matching: None,
                        url_pattern_requires_product_markup: false,
                        url_pattern_listing_rows: None,
                        url_pattern_product_page_selector: None,
                        url_pattern_state: UrlPatternState::NoPattern,
                        last_crawled: None,
                    }))
                })
            });
        let service = UrlPatternServiceImpl::new(
            Arc::new(repository),
            UrlPatternAuthoring::Inferred {
                classification_service: Box::new(MockUrlClassificationService::new()),
                review_repository: None,
                apply_directly: false,
            },
        );

        let pattern = service
            .classify_and_save(
                &listing_source_id,
                "https://example.com",
                None,
                &["https://example.com/item/1".to_owned()],
            )
            .await
            .unwrap();

        assert!(pattern.is_none());
    }

    /// Inserts a ListingSource crawled on `manual.example.com`.
    async fn insert_crawled_source(pool: &sqlx::PgPool) -> ListingSourceId {
        let listing_source_id = ListingSourceId::new();
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, created, updated) \
             VALUES ($1, 'Manual source', 'manual-source', TRUE, NOW(), NOW())",
        )
        .bind(listing_source_id.as_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert listing source: {error}"));
        crate::test_support::store_crawl_root(
            pool,
            listing_source_id,
            "https://manual.example.com/",
        )
        .await;
        listing_source_id
    }

    fn auto_service(
        pool: &sqlx::PgPool,
        review_repository: &CrawlerReviewRepository,
        classification_service: MockUrlClassificationService,
    ) -> UrlPatternServiceImpl {
        UrlPatternServiceImpl::new(
            Arc::new(ListingSourceUrlPatternRepositoryImpl::new(pool.clone())),
            UrlPatternAuthoring::Inferred {
                classification_service: Box::new(classification_service),
                review_repository: Some(review_repository.clone()),
                apply_directly: true,
            },
        )
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_apply_inferred_pattern_through_approved_review_when_authoring_is_auto() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let mut classification = MockUrlClassificationService::new();
        classification
            .expect_find_product_url_pattern()
            .once()
            .returning(|_| Box::pin(async { Ok(Some(Regex::new("/item/").unwrap())) }));
        let service = auto_service(&pool, &review_repository, classification);
        let urls = ["https://manual.example.com/item/1".to_owned()];

        let pattern = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &urls,
            )
            .await
            .unwrap_or_else(|error| panic!("auto authoring must apply the pattern: {error}"));

        assert_eq!(
            pattern.as_ref().map(ProductUrlPattern::include_source),
            Some("/item/")
        );
        let (live_pattern, review_status): (Option<String>, String) = sqlx::query_as(
            "SELECT s.url_pattern, r.status FROM listing_sources s \
             JOIN crawler_reviews r ON r.listing_source_id = s.listing_source_id \
             WHERE r.artifact_type = 'URL_PATTERN'",
        )
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("read applied pattern and its review: {error}"));
        assert_eq!(live_pattern.as_deref(), Some("/item/"));
        assert_eq!(review_status, "APPROVED");
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_not_infer_pattern_while_a_review_is_pending_when_authoring_is_auto() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let urls = ["https://manual.example.com/item/1".to_owned()];
        let pending = review_repository
            .create_url_pattern_review(
                &listing_source_id,
                MANUAL_URL_PATTERN_REASON,
                UrlPatternDecision::Undecided,
                &urls,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("open operator review: {error}"));
        let mut classification = MockUrlClassificationService::new();
        classification.expect_find_product_url_pattern().never();
        let service = auto_service(&pool, &review_repository, classification);

        let result = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &urls,
            )
            .await;

        assert!(matches!(
            result,
            Err(UrlPatternServiceError::PendingReview { review_id, .. }) if review_id == pending
        ));
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_open_undecided_review_without_llm_call_when_authoring_is_manual() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let service = UrlPatternServiceImpl::new(
            Arc::new(ListingSourceUrlPatternRepositoryImpl::new(pool.clone())),
            UrlPatternAuthoring::Manual {
                review_repository: review_repository.clone(),
            },
        );
        let urls = ["https://manual.example.com/item/1".to_owned()];

        let first = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &urls,
            )
            .await;
        let second = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &urls,
            )
            .await;

        let Err(UrlPatternServiceError::PendingReview { review_id, .. }) = first else {
            panic!("manual authoring must open a pending review");
        };
        assert!(matches!(
            second,
            Err(UrlPatternServiceError::PendingReview { review_id: pending, .. }) if pending == review_id
        ));
        let review = review_repository
            .get_review(review_id)
            .await
            .unwrap_or_else(|error| panic!("read manual URL pattern review: {error}"));
        assert_eq!(review.review.reason, MANUAL_URL_PATTERN_REASON);
        assert_eq!(
            review.review.candidate_payload["decision"]["type"],
            "UNDECIDED"
        );
        let llm_calls: i64 = sqlx::query_scalar(
            "SELECT llm_calls_count FROM listing_sources WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("read LLM call count: {error}"));
        assert_eq!(llm_calls, 0);
    }

    /// Stores `pattern` as an operator approval would while a crawl is running.
    async fn store_pattern(
        pool: &sqlx::PgPool,
        listing_source_id: &ListingSourceId,
        pattern: &str,
    ) {
        ListingSourceUrlPatternRepositoryImpl::new(pool.clone())
            .save_pattern(
                listing_source_id,
                Some(&ProductUrlPattern::parse(pattern).unwrap()),
            )
            .await
            .unwrap_or_else(|error| panic!("store approved pattern: {error}"));
    }

    /// Returns the URL-pattern review count and LLM call count of the source.
    async fn reviews_and_llm_calls(
        pool: &sqlx::PgPool,
        listing_source_id: &ListingSourceId,
    ) -> (i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM crawler_reviews \
                     WHERE listing_source_id = $1 AND artifact_type = 'URL_PATTERN'), \
                    llm_calls_count \
             FROM listing_sources WHERE listing_source_id = $1",
        )
        .bind(listing_source_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("read reviews and LLM calls: {error}"))
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_use_pattern_stored_during_crawl_without_review_when_authoring_is_manual() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        store_pattern(&pool, &listing_source_id, "/item/").await;
        let service = UrlPatternServiceImpl::new(
            Arc::new(ListingSourceUrlPatternRepositoryImpl::new(pool.clone())),
            UrlPatternAuthoring::Manual {
                review_repository: CrawlerReviewRepository::new(pool.clone()),
            },
        );

        let pattern = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &["https://manual.example.com/item/1".to_owned()],
            )
            .await
            .unwrap_or_else(|error| panic!("stored pattern must be used: {error}"));

        assert_eq!(
            pattern.as_ref().map(ProductUrlPattern::include_source),
            Some("/item/")
        );
        assert_eq!(
            reviews_and_llm_calls(&pool, &listing_source_id).await,
            (0, 0)
        );
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_use_pattern_stored_during_crawl_without_inference_when_authoring_is_auto() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        store_pattern(&pool, &listing_source_id, "/item/").await;
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let mut classification = MockUrlClassificationService::new();
        classification.expect_find_product_url_pattern().never();
        let service = auto_service(&pool, &review_repository, classification);

        let pattern = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                None,
                &["https://manual.example.com/item/1".to_owned()],
            )
            .await
            .unwrap_or_else(|error| panic!("stored pattern must be used: {error}"));

        assert_eq!(
            pattern.as_ref().map(ProductUrlPattern::include_source),
            Some("/item/")
        );
        assert_eq!(
            reviews_and_llm_calls(&pool, &listing_source_id).await,
            (0, 0)
        );
    }

    #[test_api::aura_integration_test(services = [crate::test_support::CrawlerDatabase], isolated = true)]
    async fn should_reclassify_stored_pattern_the_crawl_already_used_when_authoring_is_auto() {
        let pool = test_api::get_postgres_client().await;
        let listing_source_id = insert_crawled_source(&pool).await;
        store_pattern(&pool, &listing_source_id, "/product/").await;
        let review_repository = CrawlerReviewRepository::new(pool.clone());
        let mut classification = MockUrlClassificationService::new();
        classification
            .expect_find_product_url_pattern()
            .once()
            .returning(|_| Box::pin(async { Ok(Some(Regex::new("/item/").unwrap())) }));
        let service = auto_service(&pool, &review_repository, classification);
        let failed_pattern = ProductUrlPattern::parse("/product/").unwrap();

        let pattern = service
            .classify_and_save(
                &listing_source_id,
                "https://manual.example.com",
                Some(&failed_pattern),
                &["https://manual.example.com/item/1".to_owned()],
            )
            .await
            .unwrap_or_else(|error| panic!("failed pattern must be reclassified: {error}"));

        assert_eq!(
            pattern.as_ref().map(ProductUrlPattern::include_source),
            Some("/item/")
        );
        assert_eq!(
            reviews_and_llm_calls(&pool, &listing_source_id).await,
            (1, 1)
        );
    }
}
