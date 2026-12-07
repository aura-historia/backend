//! The live schema matrix of a product-schema review: what approving the review's candidate
//! would make live, evaluated on the review's pages as the shop serves them now, and stored as
//! the review's cached matrix while it still describes the review. A candidate proposed for the
//! review is evaluated the same way, on the review's pages and on further URLs of its
//! ListingSource, without being stored.

use super::repair_rounds::{AgentRequest, refuse_agent_while_human_required};
use super::review_source::{MAX_EVALUATED_URLS, listing_source_crawl_host, review_source_url};
use super::reviewer_page_url::ReviewPageIdentity;
use super::schema_payload::{ProductSchemaCandidateEdit, ProductSchemaReviewCandidate};
use super::{
    CrawlerReviewRepository, ReviewRepositoryError, fetch_review_pages, listing_source_id_from_uuid,
};
use crate::CrawlerReviewId;
use crate::review::captured_identity_sample::{
    CAPTURED_IDENTITY_SAMPLE_SIZE, CapturedIdentitySample, CapturedProductUrl, SampledCapturedPage,
};
use crate::review::model::{
    ARTIFACT_PRODUCT_SCHEMA, CrawlerReviewPage, LiveMatrixEvaluation, ReviewActor,
    ReviewSchemaMatrix, SchemaMatrix, SchemaReviewPageInput, UrlHashReviewPage,
};
use crate::review::row_identity_sweep::{SweptListingPage, shared_row_identities};
use crate::review::schema_evaluation::evaluate_schema_matrix_for_live_review_pages;
use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crate::scraper::css_selector::product_schema_repository::{
    ListingSourceProductSchemaRepository, ListingSourceProductSchemaRepositoryImpl,
};
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::scraper::css_selector::removed_page_schema_repository::{
    RemovedPageSchemaRepository, RemovedPageSchemaRepositoryImpl,
};
use crate::scraper::raw_input::is_captured_under_url_hash;
use crate::spider::classification::listing_rows::{ListingRows, listing_rows_from_persisted};
use sqlx::Row;
use std::collections::HashMap;
use time::OffsetDateTime;
use url::Url;

/// How many of the ListingSource's listing pages a refresh reads an item URL of, to find listing
/// pages for the row-identity sweep besides those of the review's own rows.
const SOURCE_ITEM_URLS: i64 = 50;

pub struct EvaluatedSchemaMatrix {
    pub matrix: SchemaMatrix,
    candidate_hash: String,
    /// The review pages the matrix evaluated.
    page_ids: Vec<uuid::Uuid>,
}

impl EvaluatedSchemaMatrix {
    fn candidate_version(&self) -> Option<i64> {
        self.matrix
            .live_evaluation
            .as_ref()
            .map(|evaluation| evaluation.candidate_version)
    }
}

/// The identities the listings of a matrix's pages were captured under, by page URL.
#[derive(Default)]
struct CapturedPageIdentities {
    /// The identities each schema's identity rule is compared with on its page.
    compared: HashMap<String, String>,
    /// The pages whose listing was captured under its URL hash: no rule can derive it and the
    /// listing keeps it, so the identity a schema reads from the page now contradicts nothing.
    url_hash_pages: Vec<UrlHashReviewPage>,
}

/// A product-schema candidate proposed for a review and not stored, ready to be evaluated on
/// the review's pages and on URLs of its ListingSource: what approving it, once stored, would make
/// live.
pub struct CandidateProposal {
    review_id: CrawlerReviewId,
    listing_source_id: uuid::Uuid,
    listing_source_name: String,
    going_live: ProductSchemaReviewCandidate,
    /// The review's pages, to fetch live.
    pub pages: Vec<CrawlerReviewPage>,
    /// The URLs of the ListingSource to fetch live and evaluate next to the review's pages.
    pub urls: Vec<Url>,
}

impl CandidateProposal {
    pub fn review_id(&self) -> CrawlerReviewId {
        self.review_id
    }
}

/// A product-schema review as a live evaluation reads it.
struct ReviewUnderEvaluation {
    listing_source_id: uuid::Uuid,
    listing_source_name: String,
    artifact_type: String,
    candidate_payload: serde_json::Value,
    candidate_version: i64,
    candidate_hash: String,
    removed_page_schemas_base: serde_json::Value,
}

impl CrawlerReviewRepository {
    /// Evaluates, on the review `pages` fetched from `fetched_at` on, the product-schema
    /// configuration approving the review's current candidate would make live: its schemas, and
    /// its removed-page templates rebased onto the stored ones. Its schemas are evaluated on the
    /// `captured_sample` too, the [captured identity sample](CapturedIdentitySample) drawn by
    /// [`Self::captured_identity_sample_urls`] and fetched with the pages. The matrix records what
    /// it evaluated and when, so an approval can tell whether it still describes the review. The
    /// pages are parsed on a blocking thread awaited to its end, so a caller runs this within a
    /// console live job, whose place under the console's limit bounds that thread.
    pub async fn evaluate_schema_matrix_for_live_pages(
        &self,
        review_id: CrawlerReviewId,
        pages: Vec<(CrawlerReviewPage, String)>,
        captured_sample: Vec<SampledCapturedPage>,
        swept_listing_pages: Vec<SweptListingPage>,
        fetched_at: OffsetDateTime,
    ) -> Result<EvaluatedSchemaMatrix, ReviewRepositoryError> {
        let review = self.review_under_evaluation(review_id).await?;
        let candidate = ProductSchemaReviewCandidate::read(&review.candidate_payload)?;
        let going_live = self.going_live(&review, &candidate).await?;
        let page_urls: Vec<&str> = pages.iter().map(|(page, _)| page.url.as_str()).collect();
        let CapturedPageIdentities {
            compared: captured_identities,
            url_hash_pages,
        } = self
            .captured_identities(review.listing_source_id, &page_urls)
            .await?;
        let page_ids = pages
            .iter()
            .filter(|(page, _)| !page.is_marked_not_product())
            .map(|(page, _)| *page.review_page_id.as_uuid())
            .collect();
        let configuration_sha256 = going_live.fingerprint()?;
        let live_schemas = self.live_schemas(review.listing_source_id).await?;
        let listing_rows = if swept_listing_pages.is_empty() {
            None
        } else {
            self.live_listing_rows(review.listing_source_id).await?
        };
        let (mut matrix, captured_identity_sample, shared_row_identities) =
            evaluate_on_blocking_thread(move || {
                let matrix = evaluate_schema_matrix_for_live_review_pages(
                    review_id,
                    &review.listing_source_name,
                    &going_live.schemas,
                    &going_live.removed_page_schemas,
                    &pages,
                    &[],
                    &captured_identities,
                );
                let sample = CapturedIdentitySample::evaluate(
                    &going_live.schemas,
                    &going_live.removed_page_schemas,
                    &live_schemas,
                    &captured_sample,
                );
                let shared = listing_rows
                    .map(|rule| {
                        shared_row_identities(&rule, &going_live.schemas, &swept_listing_pages)
                    })
                    .transpose();
                (matrix, sample, shared)
            })
            .await?;
        // The rule decoded and validated when it was stored: one whose selectors no longer parse
        // is invalid persisted state, never read as no finding.
        let shared_row_identities = shared_row_identities
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?
            .unwrap_or_default();
        matrix.live_evaluation = Some(LiveMatrixEvaluation {
            candidate_version: review.candidate_version,
            configuration_sha256,
            fetched_at,
            captured_identity_sample: Some(captured_identity_sample),
            url_hash_review_pages: url_hash_pages,
            shared_row_identities,
        });
        matrix.record_url_hash_reads();
        Ok(EvaluatedSchemaMatrix {
            matrix,
            candidate_hash: review.candidate_hash,
            page_ids,
        })
    }

    /// Checks a product-schema candidate `proposed` for the review, in the shape of a whole
    /// candidate edit, and the ListingSource `urls` to evaluate it on, before anything is fetched:
    /// the proposal must be one the review would take as an edit, and every URL a plain http(s)
    /// URL of the review's ListingSource, at most [`MAX_EVALUATED_URLS`] of them. Nothing is
    /// stored, so the review's candidate, version and stored matrix stay as they are.
    pub async fn propose_candidate(
        &self,
        review_id: CrawlerReviewId,
        proposed: &serde_json::Value,
        urls: &[String],
    ) -> Result<CandidateProposal, ReviewRepositoryError> {
        let review = self.review_under_evaluation(review_id).await?;
        if review.artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Err(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                review.artifact_type,
            ));
        }
        if urls.len() > MAX_EVALUATED_URLS {
            return Err(ReviewRepositoryError::TooManyEvaluatedUrls);
        }
        let current = ProductSchemaReviewCandidate::decode_stored(&review.candidate_payload)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        let candidate = ProductSchemaCandidateEdit::parse(proposed)?.apply_to(&current)?;
        let going_live = self.going_live(&review, &candidate).await?;
        let crawl_host = listing_source_crawl_host(&self.pool, review.listing_source_id).await?;
        let urls = urls
            .iter()
            .map(|url| review_source_url(url, crawl_host.as_deref()))
            .collect::<Result<Vec<_>, _>>()?;
        // A page marked as no product page is no page the proposal has to resolve.
        let pages = fetch_review_pages(&self.pool, review_id)
            .await?
            .into_iter()
            .filter(|page| !page.is_marked_not_product())
            .collect();
        Ok(CandidateProposal {
            review_id,
            listing_source_id: review.listing_source_id,
            listing_source_name: review.listing_source_name,
            going_live,
            pages,
            urls,
        })
    }

    /// Evaluates the `proposal` on its review `pages` and its `url_pages` as the shop serves them
    /// now. The matrix is no live evaluation of the review: it records none and is not stored, so
    /// it never stands in for the review's own live matrix. The pages are parsed on a blocking
    /// thread awaited to its end, so a caller runs this within a console live job, whose place
    /// under the console's limit bounds that thread.
    pub async fn evaluate_candidate_proposal(
        &self,
        proposal: CandidateProposal,
        pages: Vec<(CrawlerReviewPage, String)>,
        url_pages: Vec<SchemaReviewPageInput>,
    ) -> Result<SchemaMatrix, ReviewRepositoryError> {
        let page_urls: Vec<&str> = pages
            .iter()
            .map(|(page, _)| page.url.as_str())
            .chain(url_pages.iter().map(|page| page.url.as_str()))
            .collect();
        let captured_identities = self
            .captured_identities(proposal.listing_source_id, &page_urls)
            .await?
            .compared;
        evaluate_on_blocking_thread(move || {
            evaluate_schema_matrix_for_live_review_pages(
                proposal.review_id,
                &proposal.listing_source_name,
                &proposal.going_live.schemas,
                &proposal.going_live.removed_page_schemas,
                &pages,
                &url_pages,
                &captured_identities,
            )
        })
        .await
    }

    async fn review_under_evaluation(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<ReviewUnderEvaluation, ReviewRepositoryError> {
        let review = sqlx::query(
            "SELECT r.listing_source_id, s.listing_source_name, r.artifact_type,
                    r.candidate_payload, r.candidate_version, r.removed_page_schemas_base,
                    encode(digest(r.candidate_payload::text, 'sha256'), 'hex') AS candidate_hash
             FROM crawler_reviews r
             JOIN listing_sources s USING (listing_source_id)
             WHERE r.review_id = $1",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        Ok(ReviewUnderEvaluation {
            listing_source_id: review.try_get("listing_source_id")?,
            listing_source_name: review.try_get("listing_source_name")?,
            artifact_type: review.try_get("artifact_type")?,
            candidate_payload: review.try_get("candidate_payload")?,
            candidate_version: review.try_get("candidate_version")?,
            candidate_hash: review.try_get("candidate_hash")?,
            removed_page_schemas_base: review.try_get("removed_page_schemas_base")?,
        })
    }

    /// The product-schema configuration approving `candidate` on the `review` would make live
    /// now: see [`ProductSchemaReviewCandidate::going_live`].
    async fn going_live(
        &self,
        review: &ReviewUnderEvaluation,
        candidate: &ProductSchemaReviewCandidate,
    ) -> Result<ProductSchemaReviewCandidate, ReviewRepositoryError> {
        let listing_source_id = listing_source_id_from_uuid(review.listing_source_id)?;
        let base: Vec<RemovedPageSchema> =
            serde_json::from_value(review.removed_page_schemas_base.clone())
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        let stored = RemovedPageSchemaRepositoryImpl::new(&self.pool)
            .find_removed_page_schema(&listing_source_id)
            .await?
            .map(|stored| stored.removed_page_schemas)
            .unwrap_or_default();
        Ok(candidate.going_live(&base, &stored))
    }

    /// The ListingSource's live product schemas, none before its first approval.
    pub(super) async fn live_schemas(
        &self,
        listing_source_id: uuid::Uuid,
    ) -> Result<Vec<ProductCssSelectorSchema>, ReviewRepositoryError> {
        let listing_source_id = listing_source_id_from_uuid(listing_source_id)?;
        Ok(ListingSourceProductSchemaRepositoryImpl::new(&self.pool)
            .find_product_schema(&listing_source_id)
            .await?
            .map(|live| live.product_schemas)
            .unwrap_or_default())
    }

    /// The listing-row rule of the ListingSource's approved URL pattern, `None` without one; a
    /// stored rule that does not decode fails, so invalid persisted state is never read as none.
    async fn live_listing_rows(
        &self,
        listing_source_id: uuid::Uuid,
    ) -> Result<Option<ListingRows>, ReviewRepositoryError> {
        let stored: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern_listing_rows END \
             FROM listing_sources WHERE listing_source_id = $1",
        )
        .bind(listing_source_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(listing_rows_from_persisted(stored)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?)
    }

    /// One listing-row item URL of each of up to [`SOURCE_ITEM_URLS`] listing pages of the review's
    /// ListingSource, whose listing pages the row-identity sweep may judge besides those of the
    /// review's own rows: rows still listed whose last scrape did not fail, one per page so a long
    /// page does not crowd out the others, in an order fixed by the page, so refreshing the matrix
    /// again sweeps the same pages rather than drawing others until one passes. A stored URL that
    /// no longer parses is left out.
    pub async fn listing_row_item_urls(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<Vec<Url>, ReviewRepositoryError> {
        let review = self.review_under_evaluation(review_id).await?;
        let stored: Vec<String> = sqlx::query_scalar(
            "SELECT url FROM ( \
               SELECT DISTINCT ON (page) url, page FROM ( \
                 SELECT url, regexp_replace(url, '[?&]aura-row=[^&#]*', '') AS page \
                 FROM listing_source_urls \
                 WHERE listing_source_id = $1 AND url_class = 'product' \
                   AND url ~ '[?&]aura-row=' \
                   AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD') \
                   AND last_error_kind IS NULL \
               ) row_items ORDER BY page, url \
             ) pages ORDER BY md5(page) LIMIT $2",
        )
        .bind(review.listing_source_id)
        .bind(SOURCE_ITEM_URLS)
        .fetch_all(&self.pool)
        .await?;
        Ok(stored
            .iter()
            .filter_map(|url| Url::parse(url).ok())
            .collect())
    }

    /// A random sample of at most [`CAPTURED_IDENTITY_SAMPLE_SIZE`] product URLs of the review's
    /// ListingSource whose listings were captured, other than the review's pages in any stored
    /// spelling, each with the identity it was captured under: what a live matrix evaluates its
    /// candidate on so the approval guard sees an identity rule that contradicts what is
    /// already captured. A stored URL that no longer parses is left out.
    pub async fn captured_identity_sample_urls(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<Vec<CapturedProductUrl>, ReviewRepositoryError> {
        let review = self.review_under_evaluation(review_id).await?;
        let review_urls: Vec<String> = fetch_review_pages(&self.pool, review_id)
            .await?
            .iter()
            .flat_map(|page| ReviewPageIdentity::stored_spellings(&page.url))
            .collect();
        self.captured_product_urls(review.listing_source_id, &review_urls)
            .await
    }

    /// A random sample of at most [`CAPTURED_IDENTITY_SAMPLE_SIZE`] active or sold product URLs of
    /// the ListingSource whose listings were captured, other than `excluded_urls`, each with the
    /// identity it was captured under and whether that is its URL-hash fallback. A stored URL that no longer parses is left out.
    pub(super) async fn captured_product_urls(
        &self,
        listing_source_id: uuid::Uuid,
        excluded_urls: &[String],
    ) -> Result<Vec<CapturedProductUrl>, ReviewRepositoryError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT url, last_source_listing_id, raw_source_record_key
             FROM listing_source_urls
             WHERE listing_source_id = $1
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_source_listing_id IS NOT NULL
               AND NOT (url = ANY($2))
             ORDER BY random()
             LIMIT $3",
        )
        .bind(listing_source_id)
        .bind(excluded_urls)
        .bind(CAPTURED_IDENTITY_SAMPLE_SIZE)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(url, captured_identity, source_record_key)| {
                Some(CapturedProductUrl::stored(
                    Url::parse(&url).ok()?,
                    captured_identity,
                    &source_record_key,
                ))
            })
            .collect())
    }

    /// The source listing id each page's listing was captured under, by page URL, for the
    /// `page_urls` whose listing has been captured. A page is matched with the crawler URL
    /// that names it, however the two spell it: a reviewer page is stored as fetched after
    /// redirects, and a crawler URL stored before the crawler kept the trailing slash lacks it
    /// until the spider rediscovers the page. The exact spelling wins over another one.
    async fn captured_identities(
        &self,
        listing_source_id: uuid::Uuid,
        page_urls: &[&str],
    ) -> Result<CapturedPageIdentities, ReviewRepositoryError> {
        let pages: Vec<(&str, Option<ReviewPageIdentity>)> = page_urls
            .iter()
            .map(|url| (*url, ReviewPageIdentity::of_stored(url)))
            .collect();
        let spellings: Vec<String> = pages
            .iter()
            .flat_map(|(url, _)| ReviewPageIdentity::stored_spellings(url))
            .collect();
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT url, last_source_listing_id, raw_source_record_key
             FROM listing_source_urls
             WHERE listing_source_id = $1
               AND url = ANY($2)
               AND last_source_listing_id IS NOT NULL
             ORDER BY url",
        )
        .bind(listing_source_id)
        .bind(&spellings)
        .fetch_all(&self.pool)
        .await?;
        let mut captured = CapturedPageIdentities::default();
        for (page_url, identity) in pages {
            let Some((url, captured_identity, source_record_key)) =
                rows.iter().find(|(url, _, _)| url == page_url).or_else(|| {
                    rows.iter().find(|(url, _, _)| {
                        identity.is_some() && ReviewPageIdentity::of_stored(url) == identity
                    })
                })
            else {
                continue;
            };
            if is_captured_under_url_hash(captured_identity, source_record_key, url) {
                captured.url_hash_pages.push(UrlHashReviewPage {
                    url: page_url.to_owned(),
                    captured_identity: captured_identity.clone(),
                    read_identity: None,
                });
            } else {
                captured
                    .compared
                    .insert(page_url.to_owned(), captured_identity.clone());
            }
        }
        Ok(captured)
    }

    /// Refuses, before `actor`'s live job on the review fetches anything (a live matrix refresh, a
    /// candidate evaluation or a page projection), a review agent's job on a review that waits for a
    /// human, so the agents fetch no shop pages for a review they cannot change or decide; storing
    /// a refreshed matrix checks it again.
    pub async fn check_live_job(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> Result<(), ReviewRepositoryError> {
        if !actor.is_agent() {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        let status = lock_review_status(&mut transaction, review_id).await?;
        refuse_agent_while_human_required(
            &mut transaction,
            review_id,
            actor,
            &status,
            &self.agent_decisions,
            AgentRequest::Change,
        )
        .await?;
        transaction.rollback().await?;
        Ok(())
    }

    /// Stores the matrix of `actor`'s refresh as the review's cached matrix while the review still
    /// holds the candidate it evaluated and every page it evaluated, and returns it with the
    /// review's pages it did not evaluate. Pages that joined the review while it was evaluated are
    /// not in it until the next evaluation: they must not keep a refresh from ever storing its
    /// matrix while waiting pages keep joining. A review agent's refresh of a review that came to
    /// wait for a human while it ran stores nothing.
    pub async fn store_schema_matrix_if_current(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        evaluated: EvaluatedSchemaMatrix,
    ) -> Result<ReviewSchemaMatrix, ReviewRepositoryError> {
        let matrix = serde_json::to_value(&evaluated.matrix)?;
        let mut transaction = self.pool.begin().await?;
        // The row lock waits for page joins and edits in flight, which lock the review first.
        let (status, candidate_version, candidate_hash) =
            sqlx::query_as::<_, (String, i64, String)>(
                "SELECT status, candidate_version, \
                        encode(digest(candidate_payload::text, 'sha256'), 'hex') \
                 FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
            )
            .bind(review_id.as_uuid())
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        refuse_agent_while_human_required(
            &mut transaction,
            review_id,
            actor,
            &status,
            &self.agent_decisions,
            AgentRequest::Change,
        )
        .await?;
        let pages = fetch_review_pages(&mut *transaction, review_id).await?;
        if evaluated.candidate_version() != Some(candidate_version)
            || candidate_hash != evaluated.candidate_hash
            || !evaluated.page_ids.iter().all(|id| {
                pages.iter().any(|page| {
                    page.review_page_id.as_uuid() == id && !page.is_marked_not_product()
                })
            })
        {
            return Err(ReviewRepositoryError::CandidateChangedDuringEvaluation {
                candidate_version,
            });
        }
        // `schema_matrix_summary` judges the matrix schema generation stored, so it leaves with
        // that matrix instead of standing next to a refreshed one.
        sqlx::query(
            "UPDATE crawler_reviews
             SET validation_summary = jsonb_set(
                     CASE jsonb_typeof(validation_summary)
                         WHEN 'object' THEN validation_summary - 'schema_matrix_summary'
                         ELSE jsonb_build_object('summary', validation_summary)
                     END,
                     '{schema_matrix}',
                     $2::jsonb,
                     true
                 ),
                 updated = NOW()
             WHERE review_id = $1",
        )
        .bind(review_id.as_uuid())
        .bind(matrix)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(ReviewSchemaMatrix::of(evaluated.matrix, &pages))
    }
}

/// Runs `evaluate`, which parses every page it evaluates, on a blocking thread and waits for it to
/// end. Parsing a shop's page costs more than its size on deeply nested markup, and on an async
/// worker it would hold up the console's other requests. Waiting for the end keeps the evaluation
/// within the console live job that awaits it, under that job's place in the console's limit.
async fn evaluate_on_blocking_thread<T: Send + 'static>(
    evaluate: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ReviewRepositoryError> {
    tokio::task::spawn_blocking(evaluate)
        .await
        .map_err(|source| ReviewRepositoryError::MatrixEvaluationStopped { source })
}

/// Locks the review for the rest of the transaction and reads its status.
async fn lock_review_status(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
) -> Result<String, ReviewRepositoryError> {
    sqlx::query_scalar("SELECT status FROM crawler_reviews WHERE review_id = $1 FOR UPDATE")
        .bind(review_id.as_uuid())
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn should_stop_with_the_panic_as_its_cause_when_the_evaluation_panics() {
        let evaluated =
            evaluate_on_blocking_thread(|| -> SchemaMatrix { panic!("evaluation panicked") }).await;

        let Err(ReviewRepositoryError::MatrixEvaluationStopped { source }) = evaluated else {
            panic!("a panicking evaluation must stop with an error, not a matrix or another error");
        };
        assert!(source.is_panic(), "{source}");
    }
}
