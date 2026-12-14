//! The product page test of a ListingSource's URL pattern: for a shop whose product, category and
//! information pages share one URL shape, the pattern takes them all and only a page whose own
//! structured data describes one product, or that its product page selector matches, is a product
//! page (`docs/crawler/extraction-and-review.md#product-markup-requirement`,
//! `#product-page-selector`).

use crate::review::product_markup::shows_a_product_page;
use crate::scraper::scraper_service::domain::errors::ScraperError;
use crate::scraper::scraper_service::pipeline::scrape_product::FetchedPage;
use crate::scraper::scraper_service::service::ScraperServiceImpl;

impl ScraperServiceImpl {
    /// Keeps a page that fails its URL pattern's product page test out of extraction and schema
    /// authoring: a never-captured URL whose page describes no single product, or that the
    /// pattern's product page selector does not match, takes the expiring no-product verdict, as
    /// an empty document does, and fails as no product page. A captured listing is left to its
    /// schemas, so a shop that drops its markup or changes its template withdraws nothing. `Ok`
    /// for any other page.
    pub(crate) async fn require_product_page(
        &self,
        page: FetchedPage<'_>,
    ) -> Result<(), ScraperError> {
        let captured = page.captured_identity.is_some()
            || page.expected_last_captured_raw_input_sha256.is_some();
        if captured || shows_a_product_page(page.product_url_pattern, page.html, page.url) {
            return Ok(());
        }
        self.rule_no_product_page_best_effort(page.listing_source_id, page.requested_url)
            .await;
        let details = match page
            .product_url_pattern
            .and_then(|pattern| pattern.product_page_selector())
        {
            Some(selector) => format!(
                "the URL pattern's product page selector `{}` matches no element of the page",
                selector.as_str()
            ),
            None => "the URL pattern requires product markup and the page's structured data \
                     describes no single product as the page's own"
                .to_owned(),
        };
        Err(ScraperError::NotProductPage {
            url: page.requested_url.clone(),
            details,
        })
    }
}
