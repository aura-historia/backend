use crate::logging::warn_in_source;
use crate::network::policy::{NetworkErrorKind, domain_failure_kind};
use crate::review::product_markup::describes_one_product;
use crate::scraper::candidate_service::SchemaSeedCandidate;
use crate::scraper::scraper_service::domain::errors::{HttpErrorMetadata, ScraperError};
use crate::scraper::scraper_service::domain::product::{
    FetchFailureSource, ScrapeMode, record_transport_failure,
};
use crate::scraper::scraper_service::html_fetcher::{DomainFetchStats, FetchError};
use crate::scraper::scraper_service::pipeline::empty_document::empty_document;
use crate::scraper::scraper_service::pipeline::scrape_product::{
    answers_another_listing_page, is_redirect_to_non_product_page,
};
use crate::scraper::scraper_service::service::ScraperServiceImpl;
use crate::spider::classification::listing_rows::row_key;
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use listing_source_core::ListingSourceId;
use tracing::debug;
use url::Url;

pub(crate) struct SchemaSeedPage {
    pub(crate) url: Url,
    pub(crate) raw_html: String,
}

impl ScraperServiceImpl {
    /// Fetches up to `schema_seed_pages` HTML pages to use as context when
    /// generating a schema for the first time.  Always includes `primary_html`
    /// as the first entry. A sampled page that redirects to a non-product page, is an
    /// [empty document](empty_document), or lacks the product markup the pattern requires is
    /// skipped. URL-scoped failures are best effort, but
    /// circuit-opening transport failures are returned immediately.
    #[tracing::instrument(
        skip(self, primary_html),
        fields(listing_source_id = %listing_source_id, url = %url, schema_seed_pages = self.schema_seed_pages)
    )]
    pub(crate) async fn collect_schema_seed_pages(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        product_url_pattern: Option<&ProductUrlPattern>,
        primary_html: &str,
        mode: ScrapeMode,
    ) -> Result<Vec<SchemaSeedPage>, ScraperError> {
        let mut pages = vec![SchemaSeedPage {
            url: url.clone(),
            raw_html: primary_html.to_string(),
        }];
        if self.schema_seed_pages <= 1
            || matches!(mode, ScrapeMode::CircuitProbe | ScrapeMode::PrimaryOnly)
        {
            return Ok(pages);
        }

        let sample_urls = match self
            .sample_schema_seed_candidates(listing_source_id, url, self.schema_seed_pages - 1)
            .await
        {
            Ok(urls) => urls,
            Err(err) => {
                warn_in_source!(
                    error = ?err,
                    "Failed to load random schema-seed URLs; falling back to current page only"
                );
                return Ok(pages);
            }
        };

        for seed_candidate in sample_urls {
            if pages.len() >= self.schema_seed_pages {
                break;
            }
            let sample_url = seed_candidate.url;
            // Under a listing-row rule the pattern takes the listing pages too, which are no
            // product page; only an item URL is one (`docs/crawler/extraction-and-review.md#listing-rows`).
            if product_url_pattern.is_some_and(|pattern| pattern.listing_rows().is_some())
                && row_key(&sample_url).is_none()
            {
                continue;
            }
            match self.html_fetcher.fetch(&sample_url).await {
                Ok(sample) => {
                    if is_redirect_to_non_product_page(
                        &sample_url,
                        &sample.final_url,
                        product_url_pattern,
                    ) || answers_another_listing_page(
                        &sample_url,
                        &sample.final_url,
                        product_url_pattern,
                    ) {
                        warn_in_source!(
                            sample_url = %sample_url,
                            final_url = %sample.final_url,
                            "Skipping sampled schema-seed page because it redirected to a non-product page"
                        );
                        continue;
                    }
                    // Its own scrape classifies it; as a seed it would only put a page no
                    // schema fits into the review and its verdict.
                    if empty_document(&sample.html).is_some() {
                        debug!(
                            sample_url = %sample_url,
                            "Skipping a sampled schema-seed page that is an empty document"
                        );
                        continue;
                    }
                    // Under a pattern that requires product markup, a page without it is no
                    // product page however its URL looks (`docs/crawler/extraction-and-review.md#product-markup-requirement`).
                    if product_url_pattern.is_some_and(ProductUrlPattern::requires_product_markup)
                        && !describes_one_product(&sample.html, &sample.final_url)
                    {
                        debug!(
                            sample_url = %sample_url,
                            "Skipping a sampled schema-seed page without product markup"
                        );
                        continue;
                    }
                    pages.push(SchemaSeedPage {
                        url: sample_url.clone(),
                        raw_html: sample.html,
                    });
                }
                Err(err) => {
                    if let Some(error) = scrape_failure_error(&sample_url, err.clone()) {
                        record_fetch_transport_error(
                            &sample_url,
                            seed_candidate
                                .expected_last_captured_raw_input_sha256
                                .as_deref(),
                            &err,
                            sample_url
                                .host_str()
                                .and_then(|domain| self.domain_fetch_stats_for(domain, err.kind())),
                        );
                        return Err(error);
                    }
                    if err.kind().is_robots_rules_refusal() {
                        debug!(
                            error = %err,
                            sample_url = %sample_url,
                            "Skipping a sampled schema-seed page the shop's robots rules refuse"
                        );
                        continue;
                    }
                    warn_in_source!(
                        error = ?err,
                        sample_url = %sample_url,
                        "Failed to fetch sampled schema-seed page; continuing with available samples"
                    );
                }
            }
        }

        Ok(pages)
    }

    /// Samples up to `limit` stored product URLs of `listing_source_id` other than `url` to seed a new
    /// schema for the page `url` with, each URL once. A page a rejected manual review covers is
    /// never taken: the sample is drawn again without it, so other product pages take its place,
    /// and when none is left the new review opens with fewer seed pages, or with the page alone.
    ///
    /// The sample query leaves out the URLs drawn so far by their string, which matches a row only
    /// while its stored spelling is the one it parses to. A row stored in another spelling can come
    /// back, so a URL drawn before is dropped again here, and a draw that brings no URL not drawn
    /// before ends the sampling, as the next draw would leave out the same URLs: a rejected page
    /// stored in another spelling would otherwise be drawn again forever. The new review may then
    /// open with fewer seed pages than the ListingSource still has.
    async fn sample_schema_seed_candidates(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        limit: usize,
    ) -> Result<Vec<SchemaSeedCandidate>, sqlx::Error> {
        let mut excluded_urls = vec![url.to_string()];
        let mut seeds = Vec::with_capacity(limit);
        while seeds.len() < limit {
            let wanted = limit - seeds.len();
            let sample = self
                .candidate_service
                .get_random_product_urls_for_schema_seed(
                    listing_source_id,
                    &excluded_urls,
                    wanted as i64,
                )
                .await?;
            let pool_exhausted = sample.len() < wanted;
            let mut drew_a_new_url = false;
            for candidate in sample {
                let key = candidate.url.to_string();
                if excluded_urls.contains(&key) {
                    continue;
                }
                excluded_urls.push(key);
                drew_a_new_url = true;
                if self
                    .is_rejected_page(listing_source_id, &candidate.url)
                    .await?
                {
                    debug!(
                        sample_url = %candidate.url,
                        "Leaving a page rejected as a non-product page out of the schema-seed sample"
                    );
                } else {
                    seeds.push(candidate);
                }
            }
            if pool_exhausted || !drew_a_new_url {
                break;
            }
        }
        Ok(seeds)
    }
}

fn record_fetch_transport_error(
    url: &Url,
    expected_last_captured_raw_input_sha256: Option<&[u8]>,
    error: &FetchError,
    fetch_stats: Option<DomainFetchStats>,
) {
    record_transport_failure(
        url,
        FetchFailureSource::SchemaSeed,
        expected_last_captured_raw_input_sha256,
        error.kind(),
        error.status(),
        error.retry_after(),
        fetch_stats,
    );
}

/// The error a failed seed fetch ends the scrape with: a failure that is scrape-circuit evidence,
/// except a dropped page connection, which once is a normal transient fault, so the seed is
/// skipped and sampling continues. A dropped robots.txt connection still ends the scrape.
fn scrape_failure_error(url: &Url, error: FetchError) -> Option<ScraperError> {
    if error.kind() == NetworkErrorKind::ConnectionDropped {
        return None;
    }
    match error {
        FetchError::Network { kind, details } if domain_failure_kind(kind).is_some() => {
            Some(ScraperError::HttpError {
                url: url.clone(),
                kind,
                details,
            })
        }
        FetchError::NetworkWithMetadata {
            kind,
            status,
            retry_after,
            details,
        } if domain_failure_kind(kind).is_some() => Some(ScraperError::HttpErrorWithMetadata(
            Box::new(HttpErrorMetadata {
                url: url.clone(),
                kind,
                status_code: status,
                retry_after,
                details,
            }),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dropped(kind: NetworkErrorKind) -> FetchError {
        FetchError::Network {
            kind,
            details: "connection closed before message completed".to_owned(),
        }
    }

    #[test]
    fn should_skip_a_seed_whose_page_connection_was_dropped_but_end_on_a_dropped_robots_txt() {
        let url = Url::parse("https://shop.example.com/product/1").unwrap();

        assert!(scrape_failure_error(&url, dropped(NetworkErrorKind::ConnectionDropped)).is_none());
        assert!(
            scrape_failure_error(&url, dropped(NetworkErrorKind::RobotsConnectionDropped))
                .is_some()
        );
    }
}
