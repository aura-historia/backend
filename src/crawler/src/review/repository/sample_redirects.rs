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
use crate::review::approval_guard::{SampleRedirect, SurveyedRows, redirect_probe_urls};
use crate::review::model::{
    ARTIFACT_URL_PATTERN, STATUS_PENDING_REVIEW, UrlPatternReviewCandidate,
};
use crate::scraper::candidate_service::{RedirectDestination, stored_redirect_destination};
use crate::spider::classification::listing_rows::{ListingRows, ROW_PARAMETER, listing_page_url};
use listing_source_core::ListingSourceId;
use serde::Deserialize;
use url::Url;

/// How long a recorded fetch of a sample URL stands as evidence of where it leads, in seconds: a
/// day, so the console fetches a review's probe URLs at most about daily however often its approval
/// checks are read.
const REDIRECT_EVIDENCE_MAX_AGE_SECS: f64 = 86_400.0;

/// The redirect probe URLs the console has yet to fetch for a review, and the listing-row rule
/// whose reading of each page it records with the fetch.
#[derive(Debug, Default)]
pub struct RedirectProbes {
    pub urls: Vec<Url>,
    pub listing_rows: Option<ListingRows>,
}

/// What the console found when it fetched a sample URL: the URL it led to, whether that page
/// describes one product, and, for a candidate with a listing-row rule, what the rule read on it.
pub struct SampleFetch<'a> {
    pub url: &'a Url,
    pub final_url: &'a Url,
    pub describes_one_product: bool,
    pub rows: Option<&'a SurveyedRows>,
}

impl CrawlerReviewRepository {
    /// The redirect probe URLs of the pending URL-pattern review `review_id`'s current candidate
    /// without a fetch recorded within [`REDIRECT_EVIDENCE_MAX_AGE_SECS`], or, under a
    /// listing-row rule, without a survey of that rule, which the console fetches before the
    /// guard reads them, with the rule to survey them under. None for any other review, and for a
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
        let listing_rows = candidate
            .decision
            .candidate_pattern()
            .ok()
            .flatten()
            .and_then(|pattern| pattern.listing_rows().cloned());
        let crawl_host = url_pattern_review_crawl_host(&mut transaction, review_id).await?;
        let sample = fetch_sample_urls(&mut *transaction, review_id).await?;
        let mut urls = Vec::new();
        for url in redirect_probe_urls(&candidate, &crawl_host, &sample) {
            let recorded = recorded_redirect_target(&mut transaction, review_id, &url).await?;
            let surveyed = |recorded: &RecordedFetch| match &listing_rows {
                Some(rule) => recorded
                    .rows
                    .as_ref()
                    .is_some_and(|rows| rows.rule == *rule),
                None => true,
            };
            if !recorded.as_ref().is_some_and(surveyed) {
                urls.push(url);
            }
        }
        Ok(RedirectProbes { urls, listing_rows })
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
        let mut transaction = self.pool.begin().await?;
        let rows_of_probe = probe_rows(&mut transaction, review_id, fetch.url).await?;
        sqlx::query(
            "UPDATE crawler_review_urls \
             SET redirect_target = $3, redirect_checked = clock_timestamp(), \
                 redirect_target_describes_one_product = $4, listing_row_survey = $5 \
             WHERE review_id = $1 AND url = ANY($2)",
        )
        .bind(review_id.as_uuid())
        .bind(rows_of_probe)
        .bind(fetch.final_url.as_str())
        .bind(fetch.describes_one_product)
        .bind(rows)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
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

/// What the console found when it fetched a sample URL.
struct RecordedFetch {
    final_url: Url,
    describes_one_product: bool,
    rows: Option<SurveyedRows>,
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
    let recorded: Option<(String, bool, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT redirect_target, redirect_target_describes_one_product, listing_row_survey \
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
        .map(|(target, describes_one_product, rows)| {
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
            Ok(RecordedFetch {
                final_url,
                describes_one_product,
                rows,
            })
        })
        .transpose()
}
