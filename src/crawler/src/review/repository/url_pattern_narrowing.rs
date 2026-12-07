//! The narrowing of an over-broad URL pattern from a product-schema review: when a review's pages
//! are non-product pages the live pattern takes, the author proposes an exclusion for their URL
//! shape, and the crawler opens a URL-pattern review whose candidate is the live pattern with that
//! exclusion added. The reviewer agent or a human decides it through the review rail like any
//! other, never a direct write of the live configuration, and an agent's approval is refused while
//! the decision would drop a product whose listing was captured. The contract is in
//! `docs/crawler/extraction-and-review.md` (narrowing the URL pattern).

use super::human_edit::stored_url_sample;
use super::non_product_loop::is_held_for_non_product_loop;
use super::repair_rounds::{
    AgentRequest, human_required, refuse_author_during_arbitration, rounds_under_lock,
};
use super::review_events::{ReviewMutation, commit_with_event};
use super::review_log::{ReviewLogEntry, log_committed_review};
use super::url_pattern_sample::{MAX_SAMPLE_URLS, candidate_product_count, insert_sample_urls};
use super::verdicts::{captured_product_urls, lock_live_url_pattern};
use super::{
    CrawlerReviewRepository, ReviewPlacement, ReviewRepositoryError, fetch_review_pages,
    listing_source_id_from_uuid, place_url_pattern_review,
};
use crate::CrawlerReviewId;
use crate::review::agent_decisions::FinalRound;
use crate::review::approval_guard::captured_product_url_check;
use crate::review::model::{
    ARTIFACT_PRODUCT_SCHEMA, ARTIFACT_URL_PATTERN, CrawlerReviewPage, ReviewActor,
    STATUS_PENDING_REVIEW, UrlPatternDecision, UrlPatternReviewCandidate,
};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::classification::url_classifier::UrlClassifier;
use crate::spider::classification::url_metadata::UrlClass;
use crate::spider::classification::url_pattern_repository::UrlPatternState;
use listing_source_core::ListingSourceId;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use std::collections::HashSet;

/// The reason of a URL-pattern review that narrows the live pattern by an exclusion proposed on a
/// product-schema review.
pub const URL_PATTERN_NARROWING_REASON: &str = "url_pattern_narrowing";

/// The longest exclusion regex and the longest note a proposal takes, in characters.
pub const MAX_EXCLUSION_CHARS: usize = 500;

/// An exclusion the author proposes for the live URL pattern of a product-schema review's
/// ListingSource: `exclude`, a regex matched as the live pattern's exclusion is, and a `note`
/// saying what the pages it takes show.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UrlPatternExclusionProposal {
    pub exclude: String,
    pub note: String,
}

/// The URL-pattern review a proposal opened, with the exclusion its candidate holds: the live
/// exclusion, if any, and the proposed one, either taking a URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposedUrlPatternNarrowing {
    pub url_pattern_review_id: CrawlerReviewId,
    pub exclude: String,
    /// The review pages the narrowed pattern no longer takes.
    pub excluded_review_pages: Vec<String>,
}

impl CrawlerReviewRepository {
    /// Opens the URL-pattern review that narrows the live pattern of the product-schema review
    /// `review_id`'s ListingSource by `proposal`'s exclusion, for the actor that may change the
    /// review: the author agent on a pending review that does not wait for a human or whose final
    /// round started, or a human. The exclusion must compile with the live pattern, take at least
    /// one review page and only review pages marked as no product page, and leave every product
    /// whose listing was captured a product URL. A ListingSource without a `MATCHED` pattern, or
    /// with a pending URL-pattern review, is refused.
    pub async fn propose_url_pattern_exclusion(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        proposal: &UrlPatternExclusionProposal,
    ) -> Result<ProposedUrlPatternNarrowing, ReviewRepositoryError> {
        let exclude = proposal.exclude.trim();
        let note = proposal.note.trim();
        if exclude.is_empty() || exclude.chars().count() > MAX_EXCLUSION_CHARS {
            return Err(ReviewRepositoryError::InvalidUrlPatternExclusion(format!(
                "exclude must be a regex of 1 to {MAX_EXCLUSION_CHARS} characters"
            )));
        }
        if note.is_empty() || note.chars().count() > MAX_EXCLUSION_CHARS {
            return Err(ReviewRepositoryError::InvalidUrlPatternExclusion(format!(
                "note must say in 1 to {MAX_EXCLUSION_CHARS} characters what the pages the exclusion takes show"
            )));
        }
        let mut transaction = self.pool.begin().await?;
        let listing_source_id = self
            .lock_review_for_narrowing(&mut transaction, review_id, actor)
            .await?;
        // Locked as an approval locks it, so no decision stored meanwhile is narrowed from a stale
        // read and reverted by this review's approval.
        let live = lock_live_url_pattern(&mut transaction, &listing_source_id).await?;
        let live_pattern = live
            .live_pattern()?
            .filter(|_| live.url_pattern_state == UrlPatternState::Matched.as_str())
            .ok_or(ReviewRepositoryError::NoLiveUrlPattern(listing_source_id))?;
        let (decision, narrowed) = narrowed_decision(&live_pattern, exclude)?;
        let pages = fetch_review_pages(&mut *transaction, review_id).await?;
        let excluded_review_pages =
            excluded_pages(&pages, &live_pattern, &narrowed, self.url_classifier)?;
        let candidate = UrlPatternReviewCandidate::new(decision, Some(&live_pattern));
        let captured = captured_product_urls(&mut transaction, &listing_source_id).await?;
        if let Some(dropped) =
            captured_product_url_check(&candidate, &captured, self.url_classifier)
        {
            return Err(ReviewRepositoryError::ExclusionDropsCapturedProducts(
                dropped,
            ));
        }
        let url_pattern_review_id = self
            .open_narrowing_review(
                &mut transaction,
                &listing_source_id,
                &candidate,
                &live_pattern,
                &narrowed,
                json!({
                    "proposed_on_review_id": review_id.to_string(),
                    "proposed_by": actor.as_str(),
                    "proposed_exclude": exclude,
                    "note": note,
                    "excluded_review_pages": excluded_review_pages,
                }),
            )
            .await?;
        transaction.commit().await?;
        log_committed_review(
            &self.pool,
            url_pattern_review_id,
            vec![ReviewLogEntry::opened(URL_PATTERN_NARROWING_REASON)],
        )
        .await;
        Ok(ProposedUrlPatternNarrowing {
            url_pattern_review_id,
            exclude: narrowed.exclude_source().unwrap_or_default().to_owned(),
            excluded_review_pages,
        })
    }

    /// The pattern the pending `url_pattern_narrowing` review of the ListingSource would make live,
    /// `None` while none is pending. A candidate that does not decode or compile fails, since the
    /// crawler stored it itself.
    pub async fn pending_narrowed_url_pattern(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<ProductUrlPattern>, ReviewRepositoryError> {
        let Some(payload) = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT candidate_payload FROM crawler_reviews \
             WHERE listing_source_id = $1 AND artifact_type = $2 AND reason = $3 AND status = $4",
        )
        .bind(listing_source_id.as_uuid())
        .bind(ARTIFACT_URL_PATTERN)
        .bind(URL_PATTERN_NARROWING_REASON)
        .bind(STATUS_PENDING_REVIEW)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        UrlPatternReviewCandidate::deserialize(&payload)
            .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?
            .validated_pattern()
            .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)
    }

    /// Records, on the product-schema review `review_id` the crawler holds for the
    /// [non-product page loop](super::non_product_loop), `actor`'s account in `notes` of why no
    /// exclusion of the URL pattern separates the review's pages from the shop's products, such as
    /// placeholder pages under the product URL shape. Until a human acts on the review, the console
    /// then admits the agents' verdict that rules its pages no product pages. Taken from the actor
    /// that may propose an exclusion, on a review held for the loop only.
    pub async fn record_no_url_pattern_exclusion(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        notes: &str,
    ) -> Result<(), ReviewRepositoryError> {
        let notes = notes.trim();
        if notes.is_empty() || notes.chars().count() > MAX_EXCLUSION_CHARS {
            return Err(ReviewRepositoryError::InvalidUrlPatternExclusion(format!(
                "notes must say in 1 to {MAX_EXCLUSION_CHARS} characters which URL shape the review's pages share with the shop's products"
            )));
        }
        let mut transaction = self.pool.begin().await?;
        self.lock_review_for_narrowing(&mut transaction, review_id, actor)
            .await?;
        if !is_held_for_non_product_loop(&mut *transaction, review_id).await? {
            return Err(ReviewRepositoryError::NotHeldForNonProductLoop(review_id));
        }
        sqlx::query("UPDATE crawler_reviews SET updated = NOW() WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::NoUrlPatternExclusionRecorded { notes },
        )
        .await
    }

    /// Locks the product-schema review `review_id` for a proposal by `actor` and answers its
    /// ListingSource, as a source label locks it: the reviewer agent proposes nothing, an agent
    /// proposes only on a pending review that does not wait for a human or whose final round
    /// started.
    async fn lock_review_for_narrowing(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> Result<ListingSourceId, ReviewRepositoryError> {
        let row = sqlx::query(
            "SELECT listing_source_id, artifact_type, status \
             FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
        )
        .bind(review_id.as_uuid())
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(ReviewRepositoryError::NotFound(review_id))?;
        if !actor.may_change_candidates() {
            return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        let artifact_type: String = row.try_get("artifact_type")?;
        if artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Err(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                artifact_type,
            ));
        }
        let status: String = row.try_get("status")?;
        if status != STATUS_PENDING_REVIEW {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }
        if actor.is_agent() {
            let rounds = rounds_under_lock(transaction, review_id, &self.agent_decisions).await?;
            if rounds.final_round == FinalRound::NotStarted
                && self.agent_decisions.waits_for_human(&status, rounds)
            {
                return Err(human_required(review_id, rounds, &self.agent_decisions));
            }
            refuse_author_during_arbitration(review_id, actor, rounds, AgentRequest::Change)?;
        }
        Ok(listing_source_id_from_uuid(
            row.try_get::<uuid::Uuid, _>("listing_source_id")?,
        )?)
    }

    /// Opens the URL-pattern review of `candidate`, the live pattern narrowed, with a sample of the
    /// ListingSource's stored URLs classified under both, so the reviewer sees which URLs it drops.
    /// `proposal` records where the exclusion came from. A pending URL-pattern review of the source
    /// is refused, since it decides the pattern already.
    async fn open_narrowing_review(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        listing_source_id: &ListingSourceId,
        candidate: &UrlPatternReviewCandidate,
        live_pattern: &ProductUrlPattern,
        narrowed: &ProductUrlPattern,
        proposal: serde_json::Value,
    ) -> Result<CrawlerReviewId, ReviewRepositoryError> {
        let sample = narrowing_sample(
            transaction,
            listing_source_id,
            narrowed,
            self.url_classifier,
        )
        .await?;
        let sample_urls: Vec<String> = sample.iter().map(|(url, _)| url.clone()).collect();
        let validation_summary = json!({
            "sample_count": sample.len(),
            "candidate_product_count": candidate_product_count(&sample_urls, Some(narrowed)),
            "narrowing": proposal,
        });
        let placement = place_url_pattern_review(
            transaction,
            listing_source_id,
            URL_PATTERN_NARROWING_REASON,
            serde_json::to_value(candidate)?,
            validation_summary,
        )
        .await?;
        let review_id = match placement {
            ReviewPlacement::Opened(review_id) => review_id,
            ReviewPlacement::Joined(pending) => {
                return Err(ReviewRepositoryError::UrlPatternReviewPending(pending));
            }
        };
        insert_sample_urls(
            transaction,
            review_id,
            &sample,
            self.url_classifier,
            Some(live_pattern),
            Some(narrowed),
        )
        .await?;
        Ok(review_id)
    }
}

/// The most URLs the narrowed pattern drops that a narrowing review's sample opens with.
const MAX_DROPPED_SAMPLE_URLS: usize = 200;

/// The sample of a narrowing review: first up to [`MAX_DROPPED_SAMPLE_URLS`] of the
/// ListingSource's active product URLs that `narrowed` no longer takes, in the order of a hash of
/// the URL, so the reviewer judges what the exclusion drops on a shop of any size; then its other
/// stored URLs as any URL-pattern review samples them, up to [`MAX_SAMPLE_URLS`] in all.
async fn narrowing_sample(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    narrowed: &ProductUrlPattern,
    url_classifier: UrlClassifier,
) -> Result<Vec<(String, String)>, ReviewRepositoryError> {
    let products: Vec<(String, String)> = sqlx::query_as(
        "SELECT url, url_class FROM listing_source_urls \
         WHERE listing_source_id = $1 AND url_class = 'product' \
           AND crawler_disposition = 'ACTIVE' \
         ORDER BY md5(url), url",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&mut **transaction)
    .await?;
    let mut sample: Vec<(String, String)> = products
        .into_iter()
        .filter(|(url, _)| url_classifier.classify(url, Some(narrowed)) != UrlClass::ProductListing)
        .take(MAX_DROPPED_SAMPLE_URLS)
        .collect();
    let dropped: HashSet<String> = sample.iter().map(|(url, _)| url.clone()).collect();
    let rest = stored_url_sample(&mut **transaction, listing_source_id).await?;
    sample.extend(rest.into_iter().filter(|(url, _)| !dropped.contains(url)));
    sample.truncate(MAX_SAMPLE_URLS as usize);
    Ok(sample)
}

/// The live `pattern` with `exclude` added to its exclusion, as the decision a narrowing review
/// holds and the pattern it compiles to. The live exclusion stays: either takes a URL. An
/// exclusion that does not compile is refused.
fn narrowed_decision(
    pattern: &ProductUrlPattern,
    exclude: &str,
) -> Result<(UrlPatternDecision, ProductUrlPattern), ReviewRepositoryError> {
    // On its own first, so the live exclusion's group cannot balance it or hide a scheme or host.
    pattern
        .clone()
        .with_exclude(Some(exclude))
        .map_err(|error| ReviewRepositoryError::InvalidUrlPatternExclusion(error.to_string()))?;
    let exclude = match pattern.exclude_source() {
        Some(live) => format!("(?:{live})|(?:{exclude})"),
        None => exclude.to_owned(),
    };
    let decision = UrlPatternDecision::Pattern {
        value: pattern.include_source().to_owned(),
        exclude: Some(exclude),
        matching: pattern.matching(),
        requires_product_markup: pattern.requires_product_markup(),
        listing_rows: pattern.listing_rows().cloned().map(Box::new),
    };
    let narrowed = decision
        .candidate_pattern()
        .map_err(|error| ReviewRepositoryError::InvalidUrlPatternExclusion(error.to_string()))?
        .ok_or_else(|| {
            ReviewRepositoryError::InvalidUrlPatternExclusion(
                "the narrowed decision holds no pattern".to_owned(),
            )
        })?;
    Ok((decision, narrowed))
}

/// The URLs of the review `pages` that the `live` pattern takes as product URLs and `narrowed` no
/// longer does, both classified by `url_classifier`. The exclusion is evidence-bound: it must take
/// at least one page, and every page it takes must be marked as no product page, so the reviewer
/// judges the pages the pattern drops.
fn excluded_pages(
    pages: &[CrawlerReviewPage],
    live: &ProductUrlPattern,
    narrowed: &ProductUrlPattern,
    url_classifier: UrlClassifier,
) -> Result<Vec<String>, ReviewRepositoryError> {
    let is_product = |url: &str, pattern: &ProductUrlPattern| {
        url_classifier.classify(url, Some(pattern)) == UrlClass::ProductListing
    };
    let excluded: Vec<&CrawlerReviewPage> = pages
        .iter()
        .filter(|page| is_product(&page.url, live) && !is_product(&page.url, narrowed))
        .collect();
    let unmarked: Vec<String> = excluded
        .iter()
        .filter(|page| !page.is_marked_not_product())
        .map(|page| page.url.clone())
        .collect();
    if !unmarked.is_empty() {
        return Err(ReviewRepositoryError::ExclusionTakesUnmarkedPages(unmarked));
    }
    if excluded.is_empty() {
        return Err(ReviewRepositoryError::ExclusionTakesNoReviewPage);
    }
    let mut urls: Vec<String> = excluded.into_iter().map(|page| page.url.clone()).collect();
    urls.sort();
    urls.dedup();
    Ok(urls)
}
