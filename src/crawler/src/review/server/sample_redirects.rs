//! The console's fetch of a URL-pattern review's redirect probe URLs, so the approval guard can
//! see where the URLs a candidate takes lead before an agent approves it. The contract is in
//! `docs/crawler/extraction-and-review.md` (approval guard).

use super::ReviewServer;
use crate::CrawlerReviewId;
use crate::review::approval_guard::{SelectorMatch, SurveyedRows};
use crate::review::product_markup::describes_one_product;
use crate::review::repository::{RedirectProbes, SampleFetch};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tracing::{debug, warn};

/// How long a request waits for the probe fetches, leaving room within the request deadline for
/// the guard and the verdict. Fetches still due go on in the background and record their result
/// for the next read.
const REDIRECT_PROBE_WAIT: Duration = Duration::from_secs(15);
/// How long one probe fetch may take, its wait behind the shop's crawl delay included. The probe
/// fetches in the background one URL after the other, so it does not use the live-inspection
/// deadline a request has to answer within.
const REDIRECT_PROBE_FETCH_DEADLINE: Duration = Duration::from_secs(120);

impl ReviewServer {
    /// Fetches the redirect probe URLs of the review `review_id` that have no recent fetch
    /// recorded, one after the other at the shop's pacing, and records where each led, what the
    /// candidate's listing-row rule, if it has one, read on the page, and whether its product page
    /// selector, if it has one, matched it. Best effort: a URL the fetcher fails records the
    /// failure, one whose fetch outlasts the deadline records nothing, and nothing here refuses the
    /// request; the guard refuses while none of the URLs has a recorded fetch.
    ///
    /// A review's probes run in one task at a time: while one fetches, a further read of the
    /// review's checks starts none and reads what that task has recorded so far, rather than
    /// queueing the same URLs behind the shop's crawl delay a second time. The pages of a candidate
    /// staged meanwhile are fetched on the first read after that task ends.
    pub(super) async fn probe_sample_redirects(&self, review_id: CrawlerReviewId) {
        let Some(claim) = self.redirect_probes.claim(review_id) else {
            debug!(review_id = %review_id, "the review's redirect probes are already being fetched");
            return;
        };
        let RedirectProbes {
            urls: due,
            listing_rows,
            product_page_selector,
        } = match self.repository.redirect_probes_due(review_id).await {
            Ok(due) if !due.urls.is_empty() => due,
            Ok(_) => return,
            Err(error) => {
                warn!(review_id = %review_id, error = %error, "could not read the redirect probe URLs of the review");
                return;
            }
        };
        let server = self.clone();
        let probes = tokio::spawn(async move {
            let _claim = claim;
            for url in due {
                let fetched = match tokio::time::timeout(
                    REDIRECT_PROBE_FETCH_DEADLINE,
                    server.html_fetcher.fetch(&url),
                )
                .await
                {
                    Ok(Ok(fetched)) => fetched,
                    Ok(Err(error)) => {
                        debug!(review_id = %review_id, url = %url, error = %error, "could not fetch a redirect probe URL");
                        server.record_probe_failure(review_id, &url).await;
                        continue;
                    }
                    // The deadline counts the wait behind the shop's crawl delay, which another
                    // probe of the same review or the crawl may have queued, so it is no failure
                    // of the page: the URL stays due.
                    Err(_) => {
                        debug!(review_id = %review_id, url = %url, "a redirect probe URL's fetch timed out");
                        continue;
                    }
                };
                // A rule that cannot read the page records no survey, which the guard reads as
                // none; the rule's selectors were validated when it was staged.
                let rows = listing_rows.as_ref().and_then(|rule| {
                    rule.survey(&fetched.html)
                        .map(|survey| SurveyedRows {
                            rule: rule.clone(),
                            survey,
                        })
                        .ok()
                });
                let selector_match = product_page_selector
                    .as_ref()
                    .map(|selector| SelectorMatch {
                        selector: selector.clone(),
                        elements: selector.matched_elements(&fetched.html),
                    });
                let fetch = SampleFetch {
                    url: &url,
                    final_url: &fetched.final_url,
                    describes_one_product: describes_one_product(&fetched.html, &fetched.final_url),
                    rows: rows.as_ref(),
                    selector_match: selector_match.as_ref(),
                };
                if let Err(error) = server
                    .repository
                    .record_sample_redirect(review_id, &fetch)
                    .await
                {
                    warn!(review_id = %review_id, error = %error, "could not record where a sample URL redirected");
                }
            }
        });
        // Dropping the handle at the deadline leaves the task running.
        let _ = tokio::time::timeout(REDIRECT_PROBE_WAIT, probes).await;
    }

    /// Records that the fetch of the review `review_id`'s probe URL `url` failed, so the guard
    /// reads it as failed rather than still queued. Best effort, as the fetch is.
    async fn record_probe_failure(&self, review_id: CrawlerReviewId, url: &url::Url) {
        if let Err(error) = self
            .repository
            .record_sample_probe_failure(review_id, url)
            .await
        {
            warn!(review_id = %review_id, error = %error, "could not record a failed redirect probe fetch");
        }
    }
}

/// The reviews whose redirect probes a background task is fetching, shared by every clone of the
/// console.
#[derive(Clone, Default)]
pub(super) struct ProbesInFlight(Arc<Mutex<HashSet<CrawlerReviewId>>>);

impl ProbesInFlight {
    /// Claims the probe task of the review `review_id`, or `None` while another task holds it.
    /// The claim ends when it is dropped, however the task ends.
    fn claim(&self, review_id: CrawlerReviewId) -> Option<ProbeClaim> {
        self.reviews().insert(review_id).then(|| ProbeClaim {
            in_flight: self.clone(),
            review_id,
        })
    }

    /// The claimed reviews. A task that panicked while holding the lock left the set itself
    /// whole, as each change to it is one insert or remove, so the lock is taken over.
    fn reviews(&self) -> std::sync::MutexGuard<'_, HashSet<CrawlerReviewId>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A review's claim on its probe task.
struct ProbeClaim {
    in_flight: ProbesInFlight,
    review_id: CrawlerReviewId,
}

impl Drop for ProbeClaim {
    fn drop(&mut self) {
        self.in_flight.reviews().remove(&self.review_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A review's probes run in one task at a time, so a second read of its checks does not queue
    /// the same fetches behind the shop's crawl delay again.
    #[test]
    fn should_let_one_probe_task_of_a_review_run_at_a_time() {
        let in_flight = ProbesInFlight::default();
        let review_id = CrawlerReviewId::new();
        let other_review = CrawlerReviewId::new();

        let claim = in_flight.claim(review_id);
        assert!(claim.is_some());
        assert!(in_flight.claim(review_id).is_none());
        assert!(in_flight.claim(other_review).is_some());

        drop(claim);
        assert!(in_flight.claim(review_id).is_some());
    }
}
