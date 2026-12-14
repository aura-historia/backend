//! A listing page under a listing-row rule is no product page: its scrape stores the item URL of
//! each of its rows, which are scraped as products of their own
//! (`docs/crawler/extraction-and-review.md#listing-rows`).

use crate::scraper::scraper_service::domain::errors::ScraperError;
use crate::scraper::scraper_service::domain::product::ScrapeRequest;
use crate::scraper::scraper_service::pipeline::scrape_product::RedirectTarget;
use crate::scraper::scraper_service::service::ScraperServiceImpl;
use crate::spider::classification::listing_rows::{ListingRows, item_url, row_key};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::utils::url::CrawledUrl;
use sha2::{Digest, Sha256};
use tracing::debug;
use url::Url;

/// The schema fingerprint a listing page's scrape records, which no product schema set has.
pub(crate) const LISTING_PAGE_FINGERPRINT: &str = "LISTING_ROWS";

/// The URL pattern and listing-row rule `request` expands: `Some` when the ListingSource's pattern
/// has a rule and `request` names a listing page rather than one of its rows.
pub(super) fn listing_page_rule(
    request: &ScrapeRequest,
) -> Option<(&ProductUrlPattern, &ListingRows)> {
    let pattern = request.product_url_pattern.as_ref()?;
    let rule = pattern.listing_rows()?;
    row_key(&request.url).is_none().then_some((pattern, rule))
}

impl ScraperServiceImpl {
    /// Stores the item URLs of `html`, the listing page `request` fetched at `page_url`, under
    /// `pattern` and its `rule`, and touches the page as scraped. A listing page that `redirect`ed
    /// off the pattern, such as a deleted category sent to the homepage, stores no item, and only
    /// item URLs the pattern takes are stored.
    pub(super) async fn expand_listing_page(
        &self,
        request: &ScrapeRequest,
        (pattern, rule): (&ProductUrlPattern, &ListingRows),
        html: &str,
        page_url: &Url,
        redirect: RedirectTarget,
    ) -> Result<(), ScraperError> {
        // The pattern validated the rule when it was loaded.
        let keys: Vec<String> = rule
            .rows(html)
            .map_err(|error| ScraperError::HttpError {
                url: request.url.clone(),
                kind: crate::network::policy::NetworkErrorKind::Unknown,
                details: format!("the listing-row rule does not apply: {error}"),
            })?
            .into_iter()
            .map(|row| row.key)
            .collect();
        if keys.is_empty() {
            crate::logging::warn_in_source!(
                listing_source_id = %request.listing_source_id,
                url = %request.url,
                "The listing-row rule reads no row on a listing page"
            );
        }
        let items: Vec<Url> = if matches!(
            redirect,
            RedirectTarget::SamePage | RedirectTarget::ProductPage
        ) {
            keys.iter()
                .map(|key| item_url(page_url, key))
                .filter(|item| {
                    let spellings = CrawledUrl::new(item.clone()).page_spellings();
                    pattern.takes_page(spellings.iter().map(Url::as_str))
                })
                .collect()
        } else {
            Vec::new()
        };
        debug!(url = %request.url, items = items.len(), "Storing the item URLs of a listing page");
        self.candidate_service
            .register_listing_row_urls(&request.listing_source_id, pattern, &items)
            .await
            .map_err(|source| ScraperError::ListingRowRegistration {
                url: request.url.clone(),
                source: Box::new(source),
            })?;
        self.touch_unchanged_page(
            &request.listing_source_id,
            &request.url,
            &rows_hash(&keys),
            LISTING_PAGE_FINGERPRINT,
            request.expected_last_captured_raw_input_sha256.as_deref(),
        )
        .await;
        Ok(())
    }
}

/// The hash a listing page's scrape records: the keys of its rows, so an operator sees when the
/// page's items changed.
fn rows_hash(keys: &[String]) -> String {
    let mut hasher = Sha256::new();
    for key in keys {
        hasher.update(key.as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
