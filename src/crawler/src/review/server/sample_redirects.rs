//! The console's fetch of a URL-pattern review's redirect probe URLs, so the approval guard can
//! see where the URLs a candidate takes lead before an agent approves it. The contract is in
//! `docs/crawler/extraction-and-review.md` (approval guard).

use super::ReviewServer;
use crate::CrawlerReviewId;
use crate::review::approval_guard::{SelectorMatch, SurveyedRows};
use crate::review::product_markup::describes_one_product;
use crate::review::repository::{RedirectProbes, SampleFetch};
use crate::spider::classification::listing_rows::ListingRows;
use crate::spider::classification::product_page_selector::ProductPageSelector;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tracing::{debug, warn};
use url::Url;

/// How long a request waits for the probe fetches, leaving room within the request deadline for
/// the guard and the verdict. Fetches still due go on in the background and record their result
/// for the next read.
pub(super) const REDIRECT_PROBE_WAIT: Duration = Duration::from_secs(15);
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
    /// review's checks starts none and waits for nothing, rather than queueing the same URLs behind
    /// the shop's crawl delay a second time, and has the task look for due URLs once more before it
    /// ends. The task reads the due URLs again before each fetch, so the pages of a candidate staged
    /// meanwhile come next, and tries each URL once for each way of reading it, so it ends however
    /// the fetches go.
    pub(super) async fn probe_sample_redirects(&self, review_id: CrawlerReviewId) {
        let Some(claim) = self.redirect_probes.claim(review_id) else {
            debug!(review_id = %review_id, "the review's redirect probes are already being fetched");
            return;
        };
        let server = self.clone();
        let probes = tokio::spawn(async move {
            let mut claim = claim;
            let mut tried = TriedProbes::default();
            loop {
                while let Some(probe) = server.next_redirect_probe(review_id, &mut tried).await {
                    server.fetch_redirect_probes(review_id, probe).await;
                }
                match claim.end() {
                    Ok(()) => break,
                    Err(looks_again) => claim = looks_again,
                }
            }
        });
        // Dropping the handle at the deadline leaves the task running.
        let _ = tokio::time::timeout(self.redirect_probe_wait, probes).await;
    }

    /// The first probe URL of the review `review_id` due now that this task has not tried yet
    /// under the candidate's current way of reading it, marked tried, or `None` when there is none
    /// or the due URLs cannot be read.
    async fn next_redirect_probe(
        &self,
        review_id: CrawlerReviewId,
        tried: &mut TriedProbes,
    ) -> Option<RedirectProbes> {
        match self.repository.redirect_probes_due(review_id).await {
            Ok(due) => tried.next(due),
            Err(error) => {
                warn!(review_id = %review_id, error = %error, "could not read the redirect probe URLs of the review");
                None
            }
        }
    }

    /// Fetches the `probes` of the review `review_id` one after the other and records what each
    /// showed, or that its fetch failed.
    async fn fetch_redirect_probes(&self, review_id: CrawlerReviewId, probes: RedirectProbes) {
        let RedirectProbes {
            urls,
            listing_rows,
            product_page_selector,
        } = probes;
        for url in urls {
            let fetched = match tokio::time::timeout(
                REDIRECT_PROBE_FETCH_DEADLINE,
                self.html_fetcher.fetch(&url),
            )
            .await
            {
                Ok(Ok(fetched)) => fetched,
                Ok(Err(error)) => {
                    debug!(review_id = %review_id, url = %url, error = %error, "could not fetch a redirect probe URL");
                    self.record_probe_failure(review_id, &url).await;
                    continue;
                }
                // The deadline counts the wait behind the shop's crawl delay, which the crawl may
                // have queued, so it is no failure of the page: the URL stays due.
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
            if let Err(error) = self
                .repository
                .record_sample_redirect(review_id, &fetch)
                .await
            {
                warn!(review_id = %review_id, error = %error, "could not record where a sample URL redirected");
            }
        }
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
/// console, each with whether a read came while the task ran.
#[derive(Clone, Default)]
pub(super) struct ProbesInFlight(Arc<Mutex<HashMap<CrawlerReviewId, bool>>>);

impl ProbesInFlight {
    /// Claims the probe task of the review `review_id`, or `None` while another task holds it,
    /// which then looks for due URLs once more before it ends. The claim ends with
    /// [`ProbeClaim::end`], or when it is dropped, however the task ends.
    pub(super) fn claim(&self, review_id: CrawlerReviewId) -> Option<ProbeClaim> {
        match self.reviews().entry(review_id) {
            Entry::Occupied(mut running) => {
                *running.get_mut() = true;
                None
            }
            Entry::Vacant(free) => {
                free.insert(false);
                Some(ProbeClaim {
                    in_flight: self.clone(),
                    review_id,
                    ended: false,
                })
            }
        }
    }

    /// The claimed reviews. A task that panicked while holding the lock left the map itself
    /// whole, as each change to it is one insert, update or remove, so the lock is taken over.
    fn reviews(&self) -> std::sync::MutexGuard<'_, HashMap<CrawlerReviewId, bool>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A review's claim on its probe task.
pub(super) struct ProbeClaim {
    in_flight: ProbesInFlight,
    review_id: CrawlerReviewId,
    ended: bool,
}

impl ProbeClaim {
    /// Ends the claim of a task that found nothing more due, or hands it back, as the task is to
    /// look once more, when a read came while it ran. Both happen under the lock a read claims
    /// under, so no read falls between the task's last look and the claim's end.
    pub(super) fn end(mut self) -> Result<(), Self> {
        let looks_again = {
            let mut reviews = self.in_flight.reviews();
            match reviews.get_mut(&self.review_id) {
                Some(read_came) if *read_came => {
                    *read_came = false;
                    true
                }
                _ => {
                    reviews.remove(&self.review_id);
                    false
                }
            }
        };
        if looks_again {
            return Err(self);
        }
        self.ended = true;
        Ok(())
    }
}

impl Drop for ProbeClaim {
    fn drop(&mut self) {
        if !self.ended {
            self.in_flight.reviews().remove(&self.review_id);
        }
    }
}

/// The probe URLs one task tried under the way of reading them it tried them under, so a URL
/// that stays due, such as one whose fetch failed or timed out, is not fetched again by the same
/// task, while a candidate that reads the pages otherwise has them all fetched again.
#[derive(Default)]
struct TriedProbes {
    reading: Option<(Option<ListingRows>, Option<ProductPageSelector>)>,
    urls: HashSet<Url>,
}

impl TriedProbes {
    /// The first URL of `due` not tried under its way of reading it, marked tried, with that way.
    fn next(&mut self, due: RedirectProbes) -> Option<RedirectProbes> {
        let RedirectProbes {
            urls,
            listing_rows,
            product_page_selector,
        } = due;
        let reading = (listing_rows, product_page_selector);
        if self.reading.as_ref() != Some(&reading) {
            self.urls.clear();
        }
        let (listing_rows, product_page_selector) = self.reading.insert(reading).clone();
        let url = urls.into_iter().find(|url| self.urls.insert(url.clone()))?;
        Some(RedirectProbes {
            urls: vec![url],
            listing_rows,
            product_page_selector,
        })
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

    /// A read that found the task running asks it to look for due URLs once more before it ends,
    /// so a candidate staged as the task ran out is not left unprobed.
    #[test]
    fn should_have_the_task_look_again_when_a_read_came_while_it_ran() {
        let in_flight = ProbesInFlight::default();
        let review_id = CrawlerReviewId::new();

        let claim = in_flight
            .claim(review_id)
            .unwrap_or_else(|| panic!("first claim"));
        assert!(in_flight.claim(review_id).is_none());
        let claim = claim
            .end()
            .expect_err("a read came while the task ran, so it looks again");
        assert!(claim.end().is_ok());

        assert!(in_flight.claim(review_id).is_some());
    }

    fn probes(urls: &[&str], selector: Option<&str>) -> RedirectProbes {
        RedirectProbes {
            urls: urls
                .iter()
                .map(|url| Url::parse(url).unwrap_or_else(|error| panic!("{url}: {error}")))
                .collect(),
            listing_rows: None,
            product_page_selector: selector.map(|selector| {
                ProductPageSelector::new(selector).unwrap_or_else(|error| panic!("{error}"))
            }),
        }
    }

    fn next_url(tried: &mut TriedProbes, due: RedirectProbes) -> Option<String> {
        tried
            .next(due)
            .map(|probe| probe.urls.iter().map(Url::to_string).collect())
    }

    /// A task fetches one due URL at a time, so a candidate staged meanwhile has its pages fetched
    /// next, and tries a URL that stays due, such as one whose fetch failed, once, so it ends; a
    /// candidate that reads the pages otherwise has them all tried again.
    #[test]
    fn should_take_one_untried_url_at_a_time_for_each_way_of_reading_it() {
        let mut tried = TriedProbes::default();
        let (vase, chair) = ("https://shop.example/vase", "https://shop.example/chair");
        let post = Some("body.single-post");

        assert_eq!(
            next_url(&mut tried, probes(&[vase, chair], post)).as_deref(),
            Some(vase)
        );
        assert_eq!(
            next_url(&mut tried, probes(&[vase, chair], post)).as_deref(),
            Some(chair)
        );
        assert_eq!(next_url(&mut tried, probes(&[vase, chair], post)), None);
        assert_eq!(
            next_url(
                &mut tried,
                probes(&[vase, chair], Some("body.single-product"))
            )
            .as_deref(),
            Some(vase)
        );
    }
}
