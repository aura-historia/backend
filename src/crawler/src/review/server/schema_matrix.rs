//! The console's live schema matrix of a product-schema review: reading the stored matrix, the
//! running refresh or its failure, and refreshing it from the review's pages fetched live, which
//! only an explicit refresh does. The contract is in `docs/crawler/extraction-and-review.md`
//! (review rail), `docs/crawler/networking.md` and `docs/crawler/operations.md` (review service).

use super::{
    ReviewServer, live_fetch_error, live_fetch_failure, live_jobs_busy, review_error,
    review_page_url,
};
use crate::CrawlerReviewId;
use crate::network::robots::MAX_CRAWL_DELAY;
use crate::review::captured_identity_sample::{CapturedProductUrl, SampledCapturedPage};
use crate::review::http::HttpResponse;
use crate::review::matrix_refresh::{
    HandBack, HumanRequiredRefusal, MatrixRefreshFailure, MatrixRefreshOutcome, MatrixRefreshStatus,
};
use crate::review::model::{
    ARTIFACT_PRODUCT_SCHEMA, CrawlerReviewPage, ReviewActor, ReviewDetail, ReviewSchemaMatrix,
    SchemaMatrix,
};
use crate::review::repository::ReviewRepositoryError;
use crate::review::row_identity_sweep::{
    MAX_SWEPT_LISTING_PAGES, MAX_SWEPT_PAGE_FETCHES, SweepPlan, SweptListingPage,
    listing_pages_to_sweep,
};
use crate::review::schema_evaluation::stored_schema_matrix;
use crate::scraper::scraper_service::html_fetcher::HtmlFetcher;
use crate::spider::classification::listing_rows::row_key;
use crate::spider::utils::url::CrawledUrl;
use serde_json::json;
use std::time::Duration;
use tracing::{debug, info, warn};

/// The pages a matrix refresh fetched live: the review pages with their HTML, the sampled
/// captured product URLs and the listing pages of the review's listing rows.
type LivePages = (
    Vec<(CrawlerReviewPage, String)>,
    Vec<SampledCapturedPage>,
    Vec<SweptListingPage>,
);

/// A matrix refresh fetches every review page at the shop's `Crawl-delay`, so it runs in
/// the background with a budget per page: the longest honoured delay plus a full fetch.
const MATRIX_REFRESH_PAGE_BUDGET: Duration =
    MAX_CRAWL_DELAY.saturating_add(Duration::from_secs(30));

/// How a plain matrix read answers a review that holds no matrix of its current candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoMatrixAnswer {
    /// `404` with `reason` `NO_MATRIX`: what the review agents' reader expects.
    NotFound,
    /// `200` with `status` `none`, for the console, which asks (`probe=true`) before it offers to
    /// evaluate, so its devtools log no failed request for a state that is normal.
    Status,
}

impl ReviewServer {
    /// `GET /api/reviews/{id}/matrix`: the running refresh, the last refresh's failure as `actor`
    /// learns it, or the stored matrix. An agent's own refresh refused with `HUMAN_REQUIRED` is
    /// answered only while the review still waits for that human. A plain read never fetches the
    /// shop: without a stored matrix it answers as `absent` says, and the reader asks for a
    /// refresh.
    pub(super) async fn read_schema_matrix(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        absent: NoMatrixAnswer,
    ) -> HttpResponse {
        let refusal = match self.matrix_refreshes.status(review_id, actor) {
            MatrixRefreshStatus::Running => return matrix_refreshing(review_id),
            MatrixRefreshStatus::Failed(response) => return response,
            MatrixRefreshStatus::RefusedForHuman(refusal) => Some(refusal),
            MatrixRefreshStatus::Idle => None,
        };
        // The review is read after the refresh's status, so a refusal found there is judged on the
        // review as it is since the refusal, never on one read before it came to wait.
        let detail = match self.product_schema_review(review_id).await {
            Ok(detail) => detail,
            Err(response) => return response,
        };
        if let Some(refused) = refusal.and_then(|refusal| refusal.answer_while_waiting(&detail)) {
            return refused;
        }
        match cached_schema_matrix(&detail) {
            Some(matrix) => HttpResponse::json(200, &ReviewSchemaMatrix::of(matrix, &detail.pages)),
            None => no_matrix_yet(review_id, absent),
        }
    }

    /// `GET /api/reviews/{id}/matrix?refresh=true`: starts `actor`'s refresh of the review's
    /// matrix as a live job, or joins the running one, and answers with the matrix when it
    /// finishes in time, otherwise with `202` for the console to poll.
    pub(super) async fn refresh_schema_matrix(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> HttpResponse {
        if let Err(response) = self.product_schema_review(review_id).await {
            return response;
        }
        if let Err(error) = self.repository.check_live_job(review_id, actor).await {
            return review_error(error);
        }
        let refresh = self.clone().evaluate_live_schema_matrix(review_id, actor);
        let refreshing =
            match self
                .matrix_refreshes
                .start_or_join(review_id, actor, &self.live_jobs, refresh)
            {
                Ok(refreshing) => refreshing,
                Err(busy) => return live_jobs_busy(busy),
            };
        match refreshing.outcome_within(self.matrix_refresh_wait).await {
            Some(Ok(matrix)) => HttpResponse::json(200, &matrix),
            Some(Err(response)) => response,
            None => matrix_refreshing(review_id),
        }
    }

    /// The review, refused unless it is a product-schema review: only it has pages to evaluate
    /// live, a URL-pattern review is judged on its sample labels. An unknown review is refused
    /// before a refresh starts, so requests for unknown ids leave no refresh behind in the
    /// registry.
    async fn product_schema_review(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<ReviewDetail, HttpResponse> {
        let detail = self
            .repository
            .get_review(review_id)
            .await
            .map_err(review_error)?;
        if detail.review.artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Err(review_error(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                detail.review.artifact_type,
            )));
        }
        Ok(detail)
    }

    /// Fetches each of the review's `pages` that is no marked non-product page live, the
    /// `captured_sample`, and the listing pages the review's listing rows come from, within one
    /// deadline sized for the shop's pacing. A review page or a listing page that fails to fetch
    /// fails the refresh, so a candidate is never judged without its rows' siblings; a sampled
    /// captured URL that fails is recorded as not fetched, as a captured product may be gone
    /// since.
    async fn live_review_pages(
        &self,
        review_id: CrawlerReviewId,
        pages: Vec<CrawlerReviewPage>,
        captured_sample: Vec<CapturedProductUrl>,
        source_item_urls: Vec<url::Url>,
    ) -> Result<LivePages, HttpResponse> {
        let pages: Vec<CrawlerReviewPage> = pages
            .into_iter()
            .filter(|page| !page.is_marked_not_product())
            .collect();
        let deadline =
            matrix_refresh_deadline(pages.len() + captured_sample.len() + MAX_SWEPT_PAGE_FETCHES);
        let fetch_all = async {
            let pages = self.fetch_review_pages(pages).await?;
            let sample = self.fetch_captured_sample(captured_sample).await;
            let review_page_urls: Vec<url::Url> = pages
                .iter()
                .filter_map(|(page, _)| url::Url::parse(&page.url).ok())
                .collect();
            let plan = listing_pages_to_sweep(review_page_urls.iter(), source_item_urls.iter());
            let listing_pages = fetch_swept_listing_pages(self.html_fetcher.as_ref(), plan).await?;
            Ok((pages, sample, listing_pages))
        };
        tokio::time::timeout(deadline, fetch_all)
            .await
            .unwrap_or_else(|_| Err(matrix_refresh_timeout(review_id, deadline)))
    }

    /// Fetches each sampled captured product URL live, one after the other at the shop's pacing.
    async fn fetch_captured_sample(
        &self,
        captured_sample: Vec<CapturedProductUrl>,
    ) -> Vec<SampledCapturedPage> {
        let mut sampled = Vec::with_capacity(captured_sample.len());
        for page in captured_sample {
            let html = match self.html_fetcher.fetch(&page.url).await {
                Ok(fetched) => Some(fetched.html),
                Err(error) => {
                    debug!(
                        url = %page.url,
                        error = %error,
                        "A sampled captured product URL could not be fetched for the live matrix"
                    );
                    None
                }
            };
            sampled.push(SampledCapturedPage { page, html });
        }
        sampled
    }

    /// Fetches each of `pages` live, one after the other at the shop's pacing.
    pub(super) async fn fetch_review_pages(
        &self,
        pages: Vec<CrawlerReviewPage>,
    ) -> Result<Vec<(CrawlerReviewPage, String)>, HttpResponse> {
        let mut fetched = Vec::with_capacity(pages.len());
        for page in pages {
            let url = review_page_url(&page)?;
            let html = self
                .html_fetcher
                .fetch(&url)
                .await
                .map(|fetched| fetched.html)
                .map_err(|err| live_fetch_error(&page, &err))?;
            fetched.push((page, html));
        }
        Ok(fetched)
    }

    /// `actor`'s refresh of the review's matrix, run as a live job: fetches the review's pages,
    /// evaluates them on a blocking thread and stores the matrix. The job's place under the
    /// console's limit lasts until this future ends, so the evaluation runs under it and takes
    /// none of its own (see [`LiveJobPermit`](crate::review::live_jobs::LiveJobPermit)).
    async fn evaluate_live_schema_matrix(
        self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
    ) -> MatrixRefreshOutcome {
        let fetched_at = time::OffsetDateTime::now_utc();
        let review = self
            .repository
            .get_review(review_id)
            .await
            .map_err(review_error)?;
        let hand_back = HandBack::of(&review);
        let captured_sample = self
            .repository
            .captured_identity_sample_urls(review_id)
            .await
            .map_err(review_error)?;
        let source_item_urls = if has_listing_row_pages(&review.pages) {
            self.repository
                .listing_row_item_urls(review_id)
                .await
                .map_err(review_error)?
        } else {
            Vec::new()
        };
        let (pages, captured_sample, swept_listing_pages) = self
            .live_review_pages(review_id, review.pages, captured_sample, source_item_urls)
            .await?;
        let evaluated = self
            .repository
            .evaluate_schema_matrix_for_live_pages(
                review_id,
                pages,
                captured_sample,
                swept_listing_pages,
                fetched_at,
            )
            .await
            .map_err(review_error)?;
        self.repository
            .store_schema_matrix_if_current(review_id, actor, evaluated)
            .await
            .map_err(|error| refused_matrix_store(actor, hand_back, error))
    }
}

/// Whether any of the review's `pages` is a listing row, so the refresh sweeps listing pages.
fn has_listing_row_pages(pages: &[CrawlerReviewPage]) -> bool {
    pages.iter().any(|page| {
        url::Url::parse(&page.url)
            .ok()
            .is_some_and(|url| row_key(&url).is_some())
    })
}

/// Fetches the listing pages of `plan` live, one after the other at the shop's pacing: each of
/// the review rows' pages, failing when one fails, then the pages of the ListingSource's other
/// items until [`MAX_SWEPT_LISTING_PAGES`] are swept, passing over one that fails or redirects to
/// another page, whose rows the scraper would not register under it. Each page is named by the
/// URL its fetch ended at, as the scraper names the items it registers from it.
async fn fetch_swept_listing_pages(
    fetcher: &dyn HtmlFetcher,
    plan: SweepPlan,
) -> Result<Vec<SweptListingPage>, HttpResponse> {
    let mut swept = Vec::new();
    for url in plan.review_pages {
        let fetched = fetcher.fetch(&url).await.map_err(|error| {
            warn!(
                url = %url,
                error = ?error,
                "Failed to fetch the listing page of a review row for the live matrix's row-identity sweep"
            );
            live_fetch_failure(
                url.as_str(),
                "failed to fetch the listing page of a review row",
                &error,
            )
        })?;
        swept.push(SweptListingPage {
            url: fetched.final_url,
            html: fetched.html,
        });
    }
    for url in plan.other_pages {
        if swept.len() >= MAX_SWEPT_LISTING_PAGES {
            break;
        }
        match fetcher.fetch(&url).await {
            Ok(fetched)
                if CrawledUrl::new(fetched.final_url.clone())
                    .is_same_page(&CrawledUrl::new(url.clone())) =>
            {
                swept.push(SweptListingPage {
                    url: fetched.final_url,
                    html: fetched.html,
                });
            }
            Ok(fetched) => info!(
                url = %url,
                final_url = %fetched.final_url,
                "A listing page of the row-identity sweep redirects to another page; passed over"
            ),
            Err(error) => info!(
                url = %url,
                error = ?error,
                "A listing page of the row-identity sweep could not be fetched; passed over"
            ),
        }
    }
    Ok(swept)
}

/// Why the review refused to store `actor`'s refreshed matrix, which started after `hand_back`. A
/// review agent's refresh of a review that came to wait for a human while it ran is refused
/// because of the agent's role, so the refusal and its words for the agents reach that agent only,
/// until a human hands the review back; any other refusal fails the refresh for the review.
fn refused_matrix_store(
    actor: ReviewActor,
    hand_back: HandBack,
    error: ReviewRepositoryError,
) -> MatrixRefreshFailure {
    match error {
        ReviewRepositoryError::HumanRequired { .. } => {
            MatrixRefreshFailure::HumanRequired(HumanRequiredRefusal {
                actor,
                response: review_error(error),
                hand_back,
            })
        }
        error => MatrixRefreshFailure::Review(review_error(error)),
    }
}

/// The schema matrix cached on the review with the cross-page findings of the current checks,
/// or `None` when it holds none, or one that no longer decodes, which only a refresh replaces.
fn cached_schema_matrix(detail: &ReviewDetail) -> Option<SchemaMatrix> {
    stored_schema_matrix(&detail.review.validation_summary)?
        .inspect_err(|err| {
            warn!(
                review_id = %detail.review.review_id,
                error = ?err,
                "Cached schema matrix is invalid; answering that the review has no matrix until a refresh"
            );
        })
        .ok()
}

/// Answers a plain matrix read of a review that holds no matrix of its current candidate: the
/// reader asks for a refresh when it wants the shop's pages fetched.
fn no_matrix_yet(review_id: CrawlerReviewId, absent: NoMatrixAnswer) -> HttpResponse {
    if absent == NoMatrixAnswer::Status {
        return HttpResponse::json(
            200,
            &json!({ "status": "none", "reason": "NO_MATRIX", "review_id": review_id }),
        );
    }
    HttpResponse::json(
        404,
        &json!({
            "error": "the review holds no schema matrix of its current candidate; a matrix read without refresh fetches nothing, so refresh the matrix to evaluate the candidate on the live review pages",
            "reason": "NO_MATRIX",
            "review_id": review_id,
        }),
    )
}

pub(super) fn matrix_refresh_deadline(page_count: usize) -> Duration {
    MATRIX_REFRESH_PAGE_BUDGET.saturating_mul(u32::try_from(page_count.max(1)).unwrap_or(u32::MAX))
}

fn matrix_refreshing(review_id: CrawlerReviewId) -> HttpResponse {
    HttpResponse::json(
        202,
        &json!({
            "status": "refreshing",
            "review_id": review_id,
            "message": "live review pages are fetched at the shop's robots.txt Crawl-delay; poll the matrix without refresh",
        }),
    )
}

pub(super) fn matrix_refresh_timeout(
    review_id: CrawlerReviewId,
    deadline: Duration,
) -> HttpResponse {
    warn!(review_id = %review_id, deadline_secs = deadline.as_secs(), "Schema matrix refresh timed out");
    HttpResponse::json(
        502,
        &json!({
            "error": "schema matrix refresh timed out",
            "details": format!("live review pages did not finish within {}s", deadline.as_secs()),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::policy::NetworkErrorKind;
    use crate::scraper::scraper_service::html_fetcher::{FetchError, FetchedHtml};
    use std::sync::Mutex;
    use url::Url;

    /// A shop whose `/weg/` page is gone and whose `/alt/` page redirects to its home page; every
    /// other page answers with its path. It records each URL it was asked for.
    #[derive(Default)]
    struct Shop {
        fetched: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl HtmlFetcher for Shop {
        async fn fetch(&self, url: &Url) -> Result<FetchedHtml, FetchError> {
            self.fetched
                .lock()
                .expect("lock")
                .push(url.path().to_owned());
            match url.path() {
                "/weg/" => Err(FetchError::Network {
                    kind: NetworkErrorKind::HttpStatus(404),
                    details: "gone".to_owned(),
                }),
                "/alt/" => Ok(FetchedHtml::new(
                    "<html><body>Home</body></html>".to_owned(),
                    url.join("/").expect("url"),
                    reqwest::StatusCode::OK,
                )),
                path => Ok(FetchedHtml::new(
                    format!("<html><body>{path}</body></html>"),
                    url.clone(),
                    reqwest::StatusCode::OK,
                )),
            }
        }
    }

    fn pages(paths: &[&str]) -> Vec<Url> {
        paths
            .iter()
            .map(|path| Url::parse(&format!("https://antique-shop.example{path}")).expect("url"))
            .collect()
    }

    #[tokio::test]
    async fn should_pass_over_other_pages_that_fail_or_moved_until_the_sweep_is_full() {
        let shop = Shop::default();
        let plan = SweepPlan {
            review_pages: pages(&["/silber/"]),
            other_pages: pages(&["/weg/", "/alt/", "/uhren/", "/glas/", "/moebel/"]),
        };

        let Ok(swept) = fetch_swept_listing_pages(&shop, plan).await else {
            panic!("the sweep failed");
        };

        assert_eq!(
            swept.iter().map(|page| page.url.path()).collect::<Vec<_>>(),
            vec!["/silber/", "/uhren/", "/glas/"]
        );
        assert_eq!(
            *shop.fetched.lock().expect("lock"),
            vec!["/silber/", "/weg/", "/alt/", "/uhren/", "/glas/"],
            "no page is fetched once the sweep is full"
        );
    }

    #[tokio::test]
    async fn should_fail_when_the_listing_page_of_a_review_row_fails() {
        let plan = SweepPlan {
            review_pages: pages(&["/silber/", "/weg/"]),
            other_pages: pages(&["/uhren/"]),
        };

        let failed = fetch_swept_listing_pages(&Shop::default(), plan).await;

        assert!(failed.is_err());
    }
}
