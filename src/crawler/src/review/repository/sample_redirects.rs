//! Where the sample URLs a URL-pattern candidate takes lead when the console fetches them, the
//! evidence the approval guard reads to refuse a pattern whose URLs redirect to no product page,
//! such as a site builder's `goto` links. The console fetches the [redirect probe
//! URLs](crate::review::approval_guard::redirect_probe_urls) that have no recent fetch recorded and
//! records each final URL on its sample row. The contract is in
//! `docs/crawler/extraction-and-review.md` (approval guard).

use super::reviewer_page_url::ReviewPageIdentity;
use super::sample_labels::url_pattern_review_crawl_host;
use super::url_pattern_sample::fetch_sample_urls;
use super::{CrawlerReviewRepository, ReviewRepositoryError};
use crate::CrawlerReviewId;
use crate::review::approval_guard::{
    SampleRedirect, SelectorMatch, SurveyedRows, redirect_probe_urls,
    selector_reading_from_persisted,
};
use crate::review::model::{
    ARTIFACT_URL_PATTERN, STATUS_PENDING_REVIEW, UrlPatternReviewCandidate,
};
use crate::scraper::candidate_service::{RedirectDestination, stored_redirect_destination};
use crate::spider::classification::listing_rows::{ListingRows, ROW_PARAMETER, listing_page_url};
use crate::spider::classification::product_page_selector::ProductPageSelector;
use listing_source_core::ListingSourceId;
use serde::Deserialize;
use url::Url;

/// How long a recorded fetch of a sample URL stands as evidence of where it leads, in seconds: a
/// day, so the console fetches a review's probe URLs at most about daily however often its approval
/// checks are read.
const REDIRECT_EVIDENCE_MAX_AGE_SECS: f64 = 86_400.0;
/// How long a failed fetch of a sample URL stands, in seconds: an hour, after which the console
/// fetches the URL again, and until which the guard reads it as failed rather than queued.
const FAILED_PROBE_RETRY_SECS: f64 = 3_600.0;

/// The redirect probe URLs the console has yet to fetch for a review, and the listing-row rule
/// and the product page selector whose reading of each page it records with the fetch.
#[derive(Debug, Default)]
pub struct RedirectProbes {
    pub urls: Vec<Url>,
    pub listing_rows: Option<ListingRows>,
    pub product_page_selector: Option<ProductPageSelector>,
}

/// What the console found when it fetched a sample URL: the URL it led to, whether that page
/// describes one product, and, for a candidate with a listing-row rule or a product page
/// selector, what the rule read on it or whether the selector matched it.
pub struct SampleFetch<'a> {
    pub url: &'a Url,
    pub final_url: &'a Url,
    pub describes_one_product: bool,
    pub rows: Option<&'a SurveyedRows>,
    pub selector_match: Option<&'a SelectorMatch>,
}

impl CrawlerReviewRepository {
    /// The redirect probe URLs of the pending URL-pattern review `review_id`'s current candidate
    /// without a fetch recorded within [`REDIRECT_EVIDENCE_MAX_AGE_SECS`], or, under a
    /// listing-row rule or a product page selector, without a reading of that rule or selector,
    /// which the console fetches before the guard reads them, with the rule and the selector to
    /// read them under. None for any other review, and for a
    /// candidate that does not decode or has no pattern, which fail elsewhere.
    pub async fn redirect_probes_due(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<RedirectProbes, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let candidate: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT candidate_payload FROM crawler_reviews \
             WHERE review_id = $1 AND artifact_type = $2 AND status = $3",
        )
        .bind(review_id.as_uuid())
        .bind(ARTIFACT_URL_PATTERN)
        .bind(STATUS_PENDING_REVIEW)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(candidate) =
            candidate.and_then(|payload| UrlPatternReviewCandidate::deserialize(&payload).ok())
        else {
            return Ok(RedirectProbes::default());
        };
        let pattern = candidate.decision.candidate_pattern().ok().flatten();
        let listing_rows = pattern
            .as_ref()
            .and_then(|pattern| pattern.listing_rows().cloned());
        let product_page_selector = pattern
            .as_ref()
            .and_then(|pattern| pattern.product_page_selector().cloned());
        let crawl_host = url_pattern_review_crawl_host(&mut transaction, review_id).await?;
        let sample = fetch_sample_urls(&mut *transaction, review_id).await?;
        let mut urls = Vec::new();
        for url in redirect_probe_urls(&candidate, &crawl_host, &sample) {
            let recorded = recorded_redirect_target(&mut transaction, review_id, &url).await?;
            let surveyed = |recorded: &RecordedFetch| {
                listing_rows.as_ref().is_none_or(|rule| {
                    recorded
                        .rows
                        .as_ref()
                        .is_some_and(|rows| rows.rule == *rule)
                }) && product_page_selector.as_ref().is_none_or(|selector| {
                    recorded
                        .selector_match
                        .as_ref()
                        .is_some_and(|reading| reading.selector == *selector)
                })
            };
            // Only a selector's checks tell a failed fetch from a queued one, so only under a
            // selector does a failure wait out its hour; the other checks fetch it again.
            let waits_out_failure = product_page_selector.is_some()
                && recently_failed(&mut transaction, review_id, &url).await?;
            if !recorded.as_ref().is_some_and(surveyed) && !waits_out_failure {
                urls.push(url);
            }
        }
        Ok(RedirectProbes {
            urls,
            listing_rows,
            product_page_selector,
        })
    }

    /// Records that the console's fetch of the sample URL `url` of the review `review_id` failed
    /// now, on the [sample rows that stand for it](probe_rows), so the guard reads it as failed
    /// rather than queued and the console tries it again only after [`FAILED_PROBE_RETRY_SECS`].
    /// A URL outside the review's sample records nothing.
    pub async fn record_sample_probe_failure(
        &self,
        review_id: CrawlerReviewId,
        url: &Url,
    ) -> Result<(), sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let rows_of_probe = probe_rows(&mut transaction, review_id, url).await?;
        sqlx::query(
            "UPDATE crawler_review_urls SET redirect_probe_failed = clock_timestamp() \
             WHERE review_id = $1 AND url = ANY($2)",
        )
        .bind(review_id.as_uuid())
        .bind(rows_of_probe)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Records the console's `fetch` of a sample URL of the review `review_id` now on the
    /// [sample rows that stand for it](probe_rows). A URL outside the review's sample records
    /// nothing.
    pub async fn record_sample_redirect(
        &self,
        review_id: CrawlerReviewId,
        fetch: &SampleFetch<'_>,
    ) -> Result<(), sqlx::Error> {
        let rows = fetch
            .rows
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let selector_match = fetch
            .selector_match
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let mut transaction = self.pool.begin().await?;
        let rows_of_probe = probe_rows(&mut transaction, review_id, fetch.url).await?;
        sqlx::query(
            "UPDATE crawler_review_urls \
             SET redirect_target = $3, redirect_checked = clock_timestamp(), \
                 redirect_target_describes_one_product = $4, listing_row_survey = $5, \
                 product_page_selector_survey = $6, redirect_probe_failed = NULL \
             WHERE review_id = $1 AND url = ANY($2)",
        )
        .bind(review_id.as_uuid())
        .bind(rows_of_probe)
        .bind(fetch.final_url.as_str())
        .bind(fetch.describes_one_product)
        .bind(rows)
        .bind(selector_match)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// The review's `probe_urls` whose latest fetch failed within [`FAILED_PROBE_RETRY_SECS`], which
/// the approval guard tells from those still queued.
pub(super) async fn fetch_failed_probes(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    probe_urls: &[Url],
) -> Result<Vec<Url>, sqlx::Error> {
    let mut failed = Vec::new();
    for url in probe_urls {
        if recently_failed(transaction, review_id, url).await? {
            failed.push(url.clone());
        }
    }
    Ok(failed)
}

/// Whether the console's latest fetch of the sample URL `url`, as its [rows](probe_rows) record
/// it, failed within [`FAILED_PROBE_RETRY_SECS`].
async fn recently_failed(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    url: &Url,
) -> Result<bool, sqlx::Error> {
    let rows_of_probe = probe_rows(transaction, review_id, url).await?;
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM crawler_review_urls \
         WHERE review_id = $1 AND url = ANY($2) \
           AND redirect_probe_failed > NOW() - make_interval(secs => $3))",
    )
    .bind(review_id.as_uuid())
    .bind(rows_of_probe)
    .bind(FAILED_PROBE_RETRY_SECS)
    .fetch_one(&mut **transaction)
    .await
}

/// The recorded fetches of the review's `probe_urls`, as the approval guard reads them: each
/// with whether the crawler stores its redirect target as no product URL of the ListingSource
/// `listing_source_id`. A probe URL without a recent fetch is left out.
pub(super) async fn fetch_sample_redirects(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    listing_source_id: &ListingSourceId,
    probe_urls: &[Url],
) -> Result<Vec<SampleRedirect>, sqlx::Error> {
    let mut redirects = Vec::with_capacity(probe_urls.len());
    for url in probe_urls {
        let Some(RecordedFetch {
            final_url,
            describes_one_product,
            rows,
            selector_match,
        }) = recorded_redirect_target(transaction, review_id, url).await?
        else {
            continue;
        };
        let final_url_stored_as_non_product = final_url != *url
            && stored_redirect_destination(&mut **transaction, listing_source_id, &final_url)
                .await?
                == RedirectDestination::NotAProductOfListingSource;
        redirects.push(SampleRedirect {
            url: url.clone(),
            final_url,
            final_url_stored_as_non_product,
            describes_one_product,
            rows,
            selector_match,
        });
    }
    Ok(redirects)
}

/// The sample rows of the review `review_id` that stand for the probe URL `probe`: its own, in
/// any spelling the crawler stores it under, and the rows of the items on the listing page
/// `probe` is, since a probe of an item URL fetches the item's listing page, which the sample need
/// not hold itself.
async fn probe_rows(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    probe: &Url,
) -> Result<Vec<String>, sqlx::Error> {
    let spellings = ReviewPageIdentity::spellings(probe);
    let items: Vec<String> = sqlx::query_scalar(
        "SELECT url FROM crawler_review_urls \
         WHERE review_id = $1 AND strpos(url, $2) > 0",
    )
    .bind(review_id.as_uuid())
    .bind(format!("{ROW_PARAMETER}="))
    .fetch_all(&mut **transaction)
    .await?;
    let items_on_probe: Vec<String> = items
        .into_iter()
        .filter(|item| {
            Url::parse(item).is_ok_and(|item| {
                spellings
                    .iter()
                    .any(|spelling| spelling == listing_page_url(&item).as_str())
            })
        })
        .collect();
    Ok(spellings.into_iter().chain(items_on_probe).collect())
}

/// A recorded fetch as stored: the target, whether it describes one product, the listing-row
/// survey and the product page selector survey.
type RecordedRow = Option<(
    String,
    bool,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
)>;

/// What the console found when it fetched a sample URL.
struct RecordedFetch {
    final_url: Url,
    describes_one_product: bool,
    rows: Option<SurveyedRows>,
    selector_match: Option<SelectorMatch>,
}

/// Where the sample URL `url`, as its [rows](probe_rows) record it, led when the console fetched
/// it within [`REDIRECT_EVIDENCE_MAX_AGE_SECS`]; a stored target that is no URL fails closed. A
/// fetch recorded before the console read the page's markup is none, so it is fetched again rather
/// than read as a page without product markup.
async fn recorded_redirect_target(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    url: &Url,
) -> Result<Option<RecordedFetch>, sqlx::Error> {
    let rows_of_probe = probe_rows(transaction, review_id, url).await?;
    let recorded: RecordedRow = sqlx::query_as(
        "SELECT redirect_target, redirect_target_describes_one_product, listing_row_survey, \
                product_page_selector_survey \
         FROM crawler_review_urls \
         WHERE review_id = $1 AND url = ANY($2) AND redirect_target IS NOT NULL \
           AND redirect_target_describes_one_product IS NOT NULL \
           AND redirect_checked > NOW() - make_interval(secs => $3) \
         ORDER BY redirect_checked DESC LIMIT 1",
    )
    .bind(review_id.as_uuid())
    .bind(rows_of_probe)
    .bind(REDIRECT_EVIDENCE_MAX_AGE_SECS)
    .fetch_optional(&mut **transaction)
    .await?;
    recorded
        .map(|(target, describes_one_product, rows, selector_match)| {
            let final_url = Url::parse(&target).map_err(|error| {
                sqlx::Error::Decode(
                    format!("invalid persisted crawler_review_urls.redirect_target: {error}")
                        .into(),
                )
            })?;
            let rows = rows
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| {
                    sqlx::Error::Decode(
                        format!(
                            "invalid persisted crawler_review_urls.listing_row_survey: {error}"
                        )
                        .into(),
                    )
                })?;
            let selector_match = selector_match
                .map(selector_reading_from_persisted)
                .transpose()
                .map_err(|error| {
                    sqlx::Error::Decode(
                        format!(
                            "invalid persisted crawler_review_urls.product_page_selector_survey: {error}"
                        )
                        .into(),
                    )
                })?
                .flatten();
            Ok(RecordedFetch {
                final_url,
                describes_one_product,
                rows,
                selector_match,
            })
        })
        .transpose()
}
