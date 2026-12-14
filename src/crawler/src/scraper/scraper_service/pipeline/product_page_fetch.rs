//! Fetching the requested product page: each fetch failure becomes the scrape error and the
//! transport observation that the scrape's outcome reports.

use crate::network::policy::{NetworkErrorKind, domain_failure_kind, url_on_crawl_host};
use crate::scraper::scraper_service::domain::errors::{
    HttpErrorMetadata, RemovalEvidence, RemovalEvidenceKind, ScraperError,
};
use crate::scraper::scraper_service::domain::product::{
    FetchFailureSource, ScrapeRequest, answers_responsively, record_product_page_fetch,
    record_transport_failure, record_transport_success,
};
use crate::scraper::scraper_service::html_fetcher::listing_rows::ListingRowFinding;
use crate::scraper::scraper_service::html_fetcher::{FetchError, FetchedHtml, robots_refusal_kind};
use crate::scraper::scraper_service::pipeline::scrape_product::{
    RedirectTarget, answers_another_listing_page, is_same_logical_host,
};
use crate::scraper::scraper_service::service::ScraperServiceImpl;
use crate::spider::classification::listing_rows::{item_url, listing_page_url, row_key};
use tracing::debug;
use url::Url;

/// The removal a redirect to `final_url` shows when the shop's robots rules refuse that target,
/// which is then judged by its URL alone: the shop's homepage, or another page outside the
/// product URL pattern. `refusal` names the rule in the removal's details. `None` for a target
/// on another host or one the pattern takes, which is refused.
fn disallowed_redirect_removal(
    request: &ScrapeRequest,
    final_url: &Url,
    refusal: &str,
) -> Option<ScraperError> {
    let url = &request.url;
    if !is_same_logical_host(url, final_url) {
        return None;
    }
    let (kind, reason) =
        match RedirectTarget::of(url, final_url, request.product_url_pattern.as_ref()) {
            RedirectTarget::Homepage => (RemovalEvidenceKind::RedirectToHomepage, "the homepage"),
            RedirectTarget::OutsideProductPattern => (
                RemovalEvidenceKind::RedirectToDisallowedPage,
                "a page outside its product URL pattern",
            ),
            RedirectTarget::SamePage | RedirectTarget::ProductPage => return None,
        };
    Some(ScraperError::product_listing_removed(
        url.clone(),
        format!(
            "product URL redirected to {reason}, which {refusal}: original={url}, final={final_url}"
        ),
        RemovalEvidence::page(kind, final_url.clone(), None),
        Vec::new(),
    ))
}

/// The scrape error of a page whose robots directives refused its capture at `final_url`. Only a
/// refusal of the requested page itself, under any spelling of it, is a refusal of the URL,
/// which a stored listing is withdrawn after; a redirect target that refuses capture is judged
/// by its URL alone, as one robots.txt disallows, and is otherwise reported as the refusal of
/// that target (`docs/crawler/networking.md#page-robots-directives`).
fn page_directive_refusal(
    request: &ScrapeRequest,
    final_url: Url,
    details: String,
) -> ScraperError {
    let url = &request.url;
    let kind = NetworkErrorKind::PageDirectiveDisallowed;
    let is_requested_page = is_same_logical_host(url, &final_url)
        && RedirectTarget::of(url, &final_url, request.product_url_pattern.as_ref())
            == RedirectTarget::SamePage;
    if is_requested_page {
        return ScraperError::HttpError {
            url: url.clone(),
            kind,
            details: format!("{details} {final_url}"),
        };
    }
    disallowed_redirect_removal(
        request,
        &final_url,
        "refuses capture by its robots directives",
    )
    .unwrap_or_else(|| ScraperError::HttpError {
        details: format!(
            "product URL redirected to a page whose {details}: original={url}, final={final_url}"
        ),
        url: final_url,
        kind,
    })
}

/// The status the shop answered a product-page fetch with, when it answered with one.
fn answered_status(result: &Result<FetchedHtml, FetchError>) -> Option<u16> {
    match result {
        Ok(fetched) => Some(fetched.status.as_u16()),
        Err(FetchError::Network {
            kind: NetworkErrorKind::HttpStatus(status),
            ..
        }) => Some(*status),
        Err(FetchError::NetworkWithMetadata { kind, status, .. }) => status.or(match kind {
            NetworkErrorKind::HttpStatus(status) => Some(*status),
            _ => None,
        }),
        Err(_) => None,
    }
}

/// A fetch failure the scrape circuit counts against the host that answered it.
struct CrawlHostFailure {
    kind: NetworkErrorKind,
    status: Option<u16>,
    retry_after: Option<std::time::Duration>,
}

/// `error` as a failure of the host that answered it, when the scrape circuit counts its kind.
fn crawl_host_failure(error: &FetchError) -> Option<CrawlHostFailure> {
    let (kind, status, retry_after) = match error {
        FetchError::Network { kind, .. } => (*kind, None, None),
        FetchError::NetworkWithMetadata {
            kind,
            status,
            retry_after,
            ..
        } => (*kind, *status, *retry_after),
        _ => return None,
    };
    domain_failure_kind(kind).map(|_| CrawlHostFailure {
        kind,
        status,
        retry_after,
    })
}

impl ScraperServiceImpl {
    /// The scrape error of a URL that answered with no HTML document at `final_url`, which is no
    /// product page: a URL whose listing was never captured takes the no-product verdict, as an
    /// empty document does, so it is neither scraped nor stored as a product URL again for a
    /// while. A captured listing is not withdrawn on it, since no removal evidence shows, and its
    /// URL returns at its scrape interval (`docs/crawler/networking.md#non-html-answers`).
    async fn non_html_answer(
        &self,
        request: &ScrapeRequest,
        final_url: Url,
        media_type: String,
    ) -> ScraperError {
        let url = request.url.clone();
        let details = format!("the URL answers {media_type}, no HTML page: final={final_url}");
        if request.has_captured_listing() {
            return ScraperError::NonHtmlAnswer { url, details };
        }
        self.rule_no_product_page_best_effort(&request.listing_source_id, &url)
            .await;
        ScraperError::NotProductPage { url, details }
    }

    /// The scrape error of an item URL whose listing page answered without its row
    /// (`docs/crawler/extraction-and-review.md#listing-rows`). A page that still shows rows but not
    /// the item's removes a captured listing, under the mass-removal guard as every removal, and
    /// gives a never-captured URL the no-product verdict; a page without rows, or a host without a
    /// readable rule, shows nothing about the item and fails the URL without removing it.
    async fn missing_listing_row(
        &self,
        request: &ScrapeRequest,
        item_url: Url,
        finding: ListingRowFinding,
        source: Option<&(dyn std::fmt::Display + Sync)>,
    ) -> ScraperError {
        let url = request.url.clone();
        let mut details = format!("listing row {finding}: item_url={item_url}");
        if let Some(source) = source {
            details.push_str(&format!(": {source}"));
        }
        if finding != ListingRowFinding::Gone {
            return ScraperError::HttpError {
                url,
                kind: NetworkErrorKind::Unknown,
                details,
            };
        }
        if request.has_captured_listing() {
            return ScraperError::product_listing_removed(
                url,
                details,
                RemovalEvidence::page(RemovalEvidenceKind::ListingRowGone, item_url, None),
                Vec::new(),
            );
        }
        self.rule_no_product_page_best_effort(&request.listing_source_id, &url)
            .await;
        ScraperError::NotProductPage { url, details }
    }

    /// The failure of an item whose listing page moved to `final_url`, another listing page,
    /// which holds no row of the item.
    async fn moved_listing_page(&self, request: &ScrapeRequest, final_url: &Url) -> ScraperError {
        let moved = format!("the listing page answered as {final_url}");
        self.missing_listing_row(
            request,
            request.url.clone(),
            ListingRowFinding::NoRows,
            Some(&moved),
        )
        .await
    }

    /// Where the listing page of `url`, an item URL on a host the ListingSource left, redirects off
    /// that host, as the item's URL there: a host without a crawl-enabled source has no listing-row
    /// rule, so the item's own fetch reads no row, while the shop sends the page on to its new host.
    /// None when the page does not redirect off its host or `url` is no item URL.
    async fn left_hosts_listing_page_target(&self, url: &Url) -> Option<Url> {
        let key = row_key(url)?;
        match self.html_fetcher.fetch(&listing_page_url(url)).await {
            Err(FetchError::RedirectOffHost { target }) => Some(item_url(&target, &key)),
            _ => None,
        }
    }

    /// Fetches `target`, the page on the ListingSource's crawl host that `request`'s URL, stored on
    /// a host the source left such as a shop's former domain, redirected to
    /// (`docs/crawler/networking.md#destination-policy`). The target is admitted by robots.txt and
    /// paced as a request of its own. The former host answered with the redirect, so whatever
    /// the target answers is never removal evidence. A failure the scrape circuit counts (a
    /// timeout, a lost connection, 408, 429, 503, 504) is the crawl host's own answer, with its
    /// status and `Retry-After`, so the circuit holds the crawl host back as for any of its pages;
    /// any other failure at the target fails the URL as the redirect off its host. A target that
    /// is another listing page holds no row of the item that followed it.
    async fn follow_onto_crawl_host(
        &self,
        request: &ScrapeRequest,
        domain: &str,
        target: Url,
        fetch_started_at: std::time::Instant,
    ) -> Result<FetchedHtml, ScraperError> {
        debug!(target = %target, "Following a redirect from a former host onto the crawl host");
        let followed = self.html_fetcher.fetch(&target).await;
        record_product_page_fetch(answered_status(&followed), fetch_started_at.elapsed());
        let error = match followed {
            Ok(fetched) if serves_another_listing_page(request, &fetched.final_url) => {
                record_transport_success();
                return Err(self.moved_listing_page(request, &fetched.final_url).await);
            }
            Ok(fetched) => {
                record_transport_success();
                return Ok(fetched);
            }
            Err(error) => error,
        };
        let url = &request.url;
        if let Some(failure) = crawl_host_failure(&error) {
            record_transport_failure(
                url,
                FetchFailureSource::Primary,
                request.expected_last_captured_raw_input_sha256.as_deref(),
                failure.kind,
                failure.status,
                failure.retry_after,
                self.domain_fetch_stats_for(domain, failure.kind),
            );
            return Err(ScraperError::HttpErrorWithMetadata(Box::new(
                HttpErrorMetadata {
                    url: url.clone(),
                    kind: failure.kind,
                    status_code: failure.status,
                    retry_after: failure.retry_after,
                    details: format!(
                        "the crawl host failed at the target of a former host's redirect: target={target}: {error}"
                    ),
                },
            )));
        }
        record_transport_failure(
            url,
            FetchFailureSource::Primary,
            request.expected_last_captured_raw_input_sha256.as_deref(),
            NetworkErrorKind::UnsafeTarget,
            None,
            None,
            None,
        );
        record_transport_success();
        Err(ScraperError::RedirectOffHost {
            url: url.clone(),
            details: format!(
                "redirect onto the crawl host failed at its target, which settles no move: target={target}: {error}"
            ),
            target: Box::new(target),
        })
    }

    /// Fetches the page `request` names on `domain` and records the transport observation. A
    /// 404 or 410, or a redirect on the shop's own host to the homepage or to a page outside the
    /// product URL pattern that robots.txt disallows, fails as a removed listing; every other
    /// fetch failure fails as an HTTP error. A disallowed target is not fetched, so its URL alone
    /// judges it (`docs/crawler/networking.md#redirect-removal-evidence`).
    pub(super) async fn fetch_product_page(
        &self,
        request: &ScrapeRequest,
        domain: &str,
    ) -> Result<FetchedHtml, ScraperError> {
        let url = &request.url;
        let expected_last_captured_raw_input_sha256 =
            request.expected_last_captured_raw_input_sha256.as_deref();
        debug!(domain, "Fetching product page HTML");
        let fetch_started_at = std::time::Instant::now();
        let mut fetched = self.html_fetcher.fetch(url).await;
        if matches!(
            &fetched,
            Err(FetchError::ListingRow {
                finding: ListingRowFinding::NoRule,
                ..
            })
        ) && !url_on_crawl_host(url, &request.crawl_host)
            && let Some(target) = self.left_hosts_listing_page_target(url).await
        {
            fetched = Err(FetchError::RedirectOffHost { target });
        }
        let fetch_result = match fetched {
            Err(FetchError::RedirectOffHost { target })
                if url_on_crawl_host(&target, &request.crawl_host) =>
            {
                return self
                    .follow_onto_crawl_host(request, domain, target, fetch_started_at)
                    .await;
            }
            result => result,
        };
        record_product_page_fetch(answered_status(&fetch_result), fetch_started_at.elapsed());
        match fetch_result {
            // An item's listing page that moved to another listing page without rows, such as a
            // category renamed and emptied, answers with that page, which is no page of the item.
            Ok(fetched) if serves_another_listing_page(request, &fetched.final_url) => {
                record_transport_success();
                Err(self.moved_listing_page(request, &fetched.final_url).await)
            }
            Ok(fetched) => {
                record_transport_success();
                Ok(fetched)
            }
            // The shop answered with a redirect, so it is responsive; where
            // the redirect leads decides the outcome, as far as its URL shows.
            Err(FetchError::RedirectDisallowed { final_url }) => {
                if let Some(removal) =
                    disallowed_redirect_removal(request, &final_url, "robots.txt disallows")
                {
                    record_transport_success();
                    return Err(removal);
                }
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    NetworkErrorKind::RobotsDisallowed,
                    None,
                    None,
                    None,
                );
                record_transport_success();
                Err(ScraperError::HttpError {
                    url: url.clone(),
                    kind: NetworkErrorKind::RobotsDisallowed,
                    details: format!(
                        "product URL redirected to a URL robots.txt disallows: final={final_url}"
                    ),
                })
            }
            // The page was not requested, so the refusal is no answer of the shop. A robots.txt
            // this fetch loaded is, unless it answered as a circuit counts it (408, 429, 503, 504):
            // the probe after a cooldown is judged by it too.
            Err(FetchError::RobotsRefused {
                refusal,
                shop_answer,
                details,
            }) => {
                let kind = robots_refusal_kind(refusal);
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    kind,
                    None,
                    None,
                    None,
                );
                if shop_answer.is_some_and(answers_responsively) {
                    record_transport_success();
                }
                Err(ScraperError::HttpError {
                    url: url.clone(),
                    kind,
                    details,
                })
            }
            // The shop answered, with something no browser shows as a page.
            Err(FetchError::NotHtml {
                final_url,
                media_type,
            }) => {
                record_transport_success();
                Err(self.non_html_answer(request, final_url, media_type).await)
            }
            // The listing page answered, without the item's row.
            Err(FetchError::ListingRow {
                item_url,
                finding,
                source,
            }) => {
                record_transport_success();
                Err(self
                    .missing_listing_row(
                        request,
                        item_url,
                        finding,
                        source
                            .as_deref()
                            .map(|source| source as &(dyn std::fmt::Display + Sync)),
                    )
                    .await)
            }
            // The shop answered with a redirect off its host and off the crawl host, which is not
            // followed: the URL fails, and the target tells the scrape circuit where the shop's
            // pages lead.
            Err(FetchError::RedirectOffHost { target }) => {
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    NetworkErrorKind::UnsafeTarget,
                    None,
                    None,
                    None,
                );
                record_transport_success();
                Err(ScraperError::RedirectOffHost {
                    url: url.clone(),
                    details: format!(
                        "redirect target host does not match configured host: target={target}"
                    ),
                    target: Box::new(target),
                })
            }
            Err(FetchError::PageDirectiveRefused { final_url, details }) => {
                let kind = NetworkErrorKind::PageDirectiveDisallowed;
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    kind,
                    None,
                    None,
                    self.domain_fetch_stats_for(domain, kind),
                );
                Err(page_directive_refusal(request, final_url, details))
            }
            Err(FetchError::Network {
                kind: NetworkErrorKind::HttpStatus(status @ (404 | 410)),
                details,
            })
            | Err(FetchError::NetworkWithMetadata {
                kind: NetworkErrorKind::HttpStatus(status @ (404 | 410)),
                details,
                ..
            }) => {
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    NetworkErrorKind::HttpStatus(status),
                    Some(status),
                    None,
                    None,
                );
                Err(ScraperError::product_listing_removed(
                    url.clone(),
                    details,
                    RemovalEvidence::gone_status(status),
                    Vec::new(),
                ))
            }
            Err(FetchError::Network { kind, details }) => {
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    kind,
                    None,
                    None,
                    self.domain_fetch_stats_for(domain, kind),
                );
                Err(ScraperError::HttpError {
                    url: url.clone(),
                    kind,
                    details,
                })
            }
            Err(FetchError::NetworkWithMetadata {
                kind,
                status,
                retry_after,
                details,
            }) => {
                record_transport_failure(
                    url,
                    FetchFailureSource::Primary,
                    expected_last_captured_raw_input_sha256,
                    kind,
                    status,
                    retry_after,
                    self.domain_fetch_stats_for(domain, kind),
                );
                Err(ScraperError::HttpErrorWithMetadata(Box::new(
                    HttpErrorMetadata {
                        url: url.clone(),
                        kind,
                        status_code: status,
                        retry_after,
                        details,
                    },
                )))
            }
        }
    }
}

/// Whether `final_url`, where `request`'s item URL was answered, is another listing page rather
/// than the item's row ([`answers_another_listing_page`]).
fn serves_another_listing_page(request: &ScrapeRequest, final_url: &Url) -> bool {
    answers_another_listing_page(
        &request.url,
        final_url,
        request.product_url_pattern.as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::scraper_service::ScrapeMode;
    use crate::scraper::scraper_service::domain::errors::ListingRemoval;
    use crate::spider::classification::product_url_pattern::ProductUrlPattern;

    fn request(url: &str) -> ScrapeRequest {
        let url = Url::parse(url).unwrap();
        ScrapeRequest {
            listing_source_id: listing_source_core::ListingSourceId::new(),
            crawl_host: crate::network::policy::canonical_crawl_host(
                url.host_str().unwrap_or_default(),
            ),
            source_record_key: url.to_string(),
            last_source_listing_id: None,
            url,
            product_url_pattern: Some(ProductUrlPattern::parse("/product/").unwrap()),
            last_scraped_hash: None,
            last_scraped_schema_fingerprint: None,
            expected_last_captured_raw_input_sha256: None,
            mode: ScrapeMode::Normal,
        }
    }

    fn refusal(requested: &str, refused: &str) -> ScraperError {
        page_directive_refusal(
            &request(requested),
            Url::parse(refused).unwrap(),
            "meta robots tag forbids capture (noindex)".to_owned(),
        )
    }

    fn refused_url(error: &ScraperError) -> &Url {
        match error {
            ScraperError::HttpError {
                url,
                kind: NetworkErrorKind::PageDirectiveDisallowed,
                ..
            } => url,
            other => panic!("expected a page-directive refusal, got {other:?}"),
        }
    }

    /// A refusal of the requested page, under any spelling of it, is the URL's own refusal.
    #[test]
    fn should_report_a_refusal_of_the_requested_page_as_the_urls_own() {
        let requested = "https://shop.example/product/vase";
        for refused in [
            requested,
            "https://shop.example/product/vase/",
            "https://shop.example/en/product/vase",
        ] {
            let error = refusal(requested, refused);

            assert_eq!(refused_url(&error).as_str(), requested, "{refused}");
        }
    }

    /// A redirect target that refuses capture is never the URL's own refusal: its URL alone
    /// shows a removal, as for a target robots.txt disallows, or the refusal names the target.
    #[test]
    fn should_judge_a_refusing_redirect_target_by_its_url() {
        let requested = "https://shop.example/product/vase";

        let homepage = refusal(requested, "https://shop.example/");
        let elsewhere = refusal(requested, "https://shop.example/search?q=vase");
        let other_product = refusal(requested, "https://shop.example/product/bowl");
        let other_host = refusal(requested, "https://other.example/product/vase");

        for (error, evidence) in [
            (homepage, RemovalEvidenceKind::RedirectToHomepage),
            (elsewhere, RemovalEvidenceKind::RedirectToDisallowedPage),
        ] {
            let ScraperError::ProductListingRemoved(removal) = &error else {
                panic!("expected a removal, got {error:?}");
            };
            let ListingRemoval {
                evidence: found,
                details,
                ..
            } = removal.as_ref();
            assert_eq!(found.kind, evidence);
            assert!(
                details.contains("refuses capture by its robots directives"),
                "{details}"
            );
        }
        assert_eq!(
            refused_url(&other_product).as_str(),
            "https://shop.example/product/bowl"
        );
        assert_eq!(
            refused_url(&other_host).as_str(),
            "https://other.example/product/vase"
        );
    }

    mod non_html_answer {
        use crate::scraper::candidate_service::MockScraperCandidateService;
        use crate::scraper::css_selector::product_schema_service::MockProductListingSchemaService;
        use crate::scraper::scraper_service::domain::product::DomainFetchHealth;
        use crate::scraper::scraper_service::html_fetcher::{FetchError, MockHtmlFetcher};
        use crate::scraper::scraper_service::service::{
            DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE, ScraperServiceImpl,
        };
        use crate::scraper::scraper_service::tests::{
            listing_source_id, normal_request, product_url, with_test_scrape_observation,
        };
        use crate::scraper::scraper_service::{ScrapeRequest, ScraperError, ScraperService};
        use crate::spider::classification::url_metadata::CrawlerUrlWriteOutcome;
        use std::sync::Arc;
        use url::Url;

        /// The JPEG a WordPress attachment link redirects to (viebahnfinearts.com, #3152).
        fn image() -> Url {
            Url::parse("https://example.com/wp-content/uploads/2025/08/armchairs.jpg").unwrap()
        }

        /// A scraper whose fetch of the product page ends on [`image`], answered as `image/jpeg`.
        fn scraper(candidates: MockScraperCandidateService) -> ScraperServiceImpl {
            let mut fetcher = MockHtmlFetcher::new();
            fetcher.expect_fetch().once().returning(|_| {
                Box::pin(async {
                    Err(FetchError::NotHtml {
                        final_url: image(),
                        media_type: "image/jpeg".to_owned(),
                    })
                })
            });
            fetcher.expect_domain_fetch_stats().returning(|_| None);
            ScraperServiceImpl::new_with_schema_seed_pages(
                Box::new(fetcher),
                Box::new(MockProductListingSchemaService::new()),
                Arc::new(candidates),
                1,
                DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
            )
        }

        async fn scrape(
            candidates: MockScraperCandidateService,
            request: ScrapeRequest,
        ) -> (Result<(), ScraperError>, DomainFetchHealth) {
            let outcome = with_test_scrape_observation(scraper(candidates).scrape(request)).await;
            (outcome.result.map(|_| ()), outcome.scrape_health)
        }

        #[tokio::test]
        async fn should_rule_an_uncaptured_url_that_answers_an_image_no_product_page() {
            let url = product_url();
            let mut candidates = MockScraperCandidateService::new();
            let ruled = url.clone();
            candidates
                .expect_rule_no_product_page()
                .once()
                .withf(move |_, received| received == &ruled)
                .returning(|_, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));

            let (result, health) =
                scrape(candidates, normal_request(&listing_source_id(), &url)).await;

            let Err(ScraperError::NotProductPage {
                url: reported,
                details,
            }) = result
            else {
                panic!("expected no product page, got {result:?}");
            };
            assert_eq!(reported, url);
            assert!(details.contains("image/jpeg"), "{details}");
            assert!(details.contains(image().as_str()), "{details}");
            assert_eq!(health, DomainFetchHealth::Responsive);
        }

        /// A captured listing is kept: one non-HTML answer is no removal evidence.
        #[tokio::test]
        async fn should_keep_a_captured_listing_whose_url_answers_an_image() {
            let url = product_url();
            let mut candidates = MockScraperCandidateService::new();
            candidates.expect_rule_no_product_page().never();
            let request = ScrapeRequest {
                last_source_listing_id: Some("SKU-42".to_owned()),
                expected_last_captured_raw_input_sha256: Some(vec![0x11; 32]),
                ..normal_request(&listing_source_id(), &url)
            };

            let (result, health) = scrape(candidates, request).await;

            let Err(ScraperError::NonHtmlAnswer {
                url: reported,
                details,
            }) = result
            else {
                panic!("expected a kept listing, got {result:?}");
            };
            assert_eq!(reported, url);
            assert!(details.contains("image/jpeg"), "{details}");
            assert!(details.contains(image().as_str()), "{details}");
            assert_eq!(health, DomainFetchHealth::Responsive);
        }
    }

    /// A shop that moved to another domain redirects the product page there. Unless the target
    /// settles a move onto the crawl host, the URL fails as `UnsafeTarget` with the target, and the
    /// redirect is a responsive answer, which the scrape circuit needs to see a run of such
    /// redirects.
    mod redirect_off_host {
        use crate::network::policy::NetworkErrorKind;
        use crate::scraper::candidate_service::MockScraperCandidateService;
        use crate::scraper::css_selector::product_schema_service::MockProductListingSchemaService;
        use crate::scraper::scraper_service::domain::product::{DomainFetchHealth, ScrapeRequest};
        use crate::scraper::scraper_service::html_fetcher::{FetchError, MockHtmlFetcher};
        use crate::scraper::scraper_service::service::{
            DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE, ScraperServiceImpl,
        };
        use crate::scraper::scraper_service::tests::{
            listing_source_id, normal_request, product_url, with_test_scrape_observation,
        };
        use crate::scraper::scraper_service::{ScraperError, ScraperService};
        use std::sync::Arc;
        use url::Url;

        fn new_home() -> Url {
            Url::parse("https://www.new-home.example/product/vase").unwrap()
        }

        #[tokio::test]
        async fn should_fail_as_an_unsafe_target_that_names_the_target_and_answered() {
            let mut fetcher = MockHtmlFetcher::new();
            fetcher.expect_fetch().once().returning(|_| {
                Box::pin(async { Err(FetchError::RedirectOffHost { target: new_home() }) })
            });
            fetcher.expect_domain_fetch_stats().returning(|_| None);
            let scraper = ScraperServiceImpl::new_with_schema_seed_pages(
                Box::new(fetcher),
                Box::new(MockProductListingSchemaService::new()),
                Arc::new(MockScraperCandidateService::new()),
                1,
                DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
            );
            let url = product_url();

            let outcome = with_test_scrape_observation(
                scraper.scrape(normal_request(&listing_source_id(), &url)),
            )
            .await;

            let Err(ScraperError::RedirectOffHost {
                url: reported,
                target,
                ..
            }) = &outcome.result
            else {
                panic!("expected an off-host redirect, got {:?}", outcome.result);
            };
            assert_eq!(reported, &url);
            assert_eq!(**target, new_home());
            assert_eq!(outcome.scrape_health, DomainFetchHealth::Responsive);
            let failure = outcome
                .fetch_failure
                .expect("the fetch failure is recorded");
            assert_eq!(failure.kind, NetworkErrorKind::UnsafeTarget);
            assert_eq!(failure.status_code, None);
        }

        /// A URL left on a shop's former host whose redirect onto the crawl host ends in a 404
        /// shows no removal on the former host: it fails as the redirect, and the 404 is not
        /// recorded against the former host.
        #[tokio::test]
        async fn should_fail_as_the_redirect_when_its_target_on_the_crawl_host_fails() {
            let mut fetcher = MockHtmlFetcher::new();
            fetcher
                .expect_fetch()
                .once()
                .withf(|fetched| fetched == &product_url())
                .returning(|_| {
                    Box::pin(async { Err(FetchError::RedirectOffHost { target: new_home() }) })
                });
            fetcher
                .expect_fetch()
                .once()
                .withf(|fetched| fetched == &new_home())
                .returning(|_| {
                    Box::pin(async {
                        Err(FetchError::Network {
                            kind: NetworkErrorKind::HttpStatus(404),
                            details: "HTTP 404".to_owned(),
                        })
                    })
                });
            fetcher.expect_domain_fetch_stats().returning(|_| None);
            let scraper = ScraperServiceImpl::new_with_schema_seed_pages(
                Box::new(fetcher),
                Box::new(MockProductListingSchemaService::new()),
                Arc::new(MockScraperCandidateService::new()),
                1,
                DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
            );
            let url = product_url();
            let request = ScrapeRequest {
                crawl_host: "new-home.example".to_owned(),
                ..normal_request(&listing_source_id(), &url)
            };

            let outcome = with_test_scrape_observation(scraper.scrape(request)).await;

            let Err(ScraperError::RedirectOffHost {
                target, details, ..
            }) = &outcome.result
            else {
                panic!(
                    "expected the redirect to fail the URL, got {:?}",
                    outcome.result
                );
            };
            assert_eq!(**target, new_home());
            assert!(details.contains("404"), "{details}");
            assert_eq!(outcome.scrape_health, DomainFetchHealth::Responsive);
            let failure = outcome
                .fetch_failure
                .expect("the fetch failure is recorded");
            assert_eq!(failure.kind, NetworkErrorKind::UnsafeTarget);
            assert_eq!(failure.status_code, None);
        }

        /// A failure at the crawl-host target that the scrape circuit counts is the crawl host's
        /// own answer, with its status and `Retry-After`, so the circuit holds the crawl host back.
        #[tokio::test]
        async fn should_fail_as_the_crawl_hosts_own_answer_when_its_target_is_unavailable() {
            let mut fetcher = MockHtmlFetcher::new();
            fetcher
                .expect_fetch()
                .once()
                .withf(|fetched| fetched == &product_url())
                .returning(|_| {
                    Box::pin(async { Err(FetchError::RedirectOffHost { target: new_home() }) })
                });
            fetcher
                .expect_fetch()
                .once()
                .withf(|fetched| fetched == &new_home())
                .returning(|_| {
                    Box::pin(async {
                        Err(FetchError::NetworkWithMetadata {
                            kind: NetworkErrorKind::HttpStatus(503),
                            status: Some(503),
                            retry_after: Some(std::time::Duration::from_secs(120)),
                            details: "HTTP 503".to_owned(),
                        })
                    })
                });
            fetcher.expect_domain_fetch_stats().returning(|_| None);
            let scraper = ScraperServiceImpl::new_with_schema_seed_pages(
                Box::new(fetcher),
                Box::new(MockProductListingSchemaService::new()),
                Arc::new(MockScraperCandidateService::new()),
                1,
                DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
            );
            let url = product_url();
            let request = ScrapeRequest {
                crawl_host: "new-home.example".to_owned(),
                ..normal_request(&listing_source_id(), &url)
            };

            let outcome = with_test_scrape_observation(scraper.scrape(request)).await;

            let Err(ScraperError::HttpErrorWithMetadata(metadata)) = &outcome.result else {
                panic!(
                    "expected the crawl host's failure, got {:?}",
                    outcome.result
                );
            };
            assert_eq!(
                (metadata.kind, metadata.status_code, metadata.retry_after),
                (
                    NetworkErrorKind::HttpStatus(503),
                    Some(503),
                    Some(std::time::Duration::from_secs(120))
                )
            );
            assert!(
                matches!(
                    outcome.scrape_health,
                    DomainFetchHealth::CircuitFailure { .. }
                ),
                "{:?}",
                outcome.scrape_health
            );
            let failure = outcome
                .fetch_failure
                .expect("the fetch failure is recorded");
            assert_eq!(failure.kind, NetworkErrorKind::HttpStatus(503));
        }
    }
}
