//! What the pages a crawl fetched from its frontier, after its walk from the root, met of
//! product pages (`docs/crawler/scheduling-and-retries.md#unproductive-truncation`).

use crate::spider::utils::url::CrawledUrl;
use std::collections::HashSet;
use url::Url;

/// The pages a crawl fetched from its frontier and the distinct product pages they met: a
/// fetched page the product pattern takes, and a product page a fetched page links, whether the
/// ListingSource stores it or not. The walk from the root is left out, since every crawl walks
/// the same pages near the root, which in any real shop link the same stored products whatever
/// the crawl then visits.
#[derive(Debug, Default)]
pub(super) struct FrontierYield {
    pages: usize,
    product_pages: HashSet<String>,
}

/// [`FrontierYield`] as counts, for the crawl's diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FrontierYieldCounts {
    /// Pages the crawl fetched from its frontier.
    pub pages: usize,
    /// Distinct product pages those pages were or linked.
    pub product_pages: usize,
}

impl FrontierYield {
    /// Counts a page the crawl fetched from its frontier.
    pub(super) fn record_page(&mut self) {
        self.pages = self.pages.saturating_add(1);
    }

    /// Counts `page`, a product page a fetched page of the frontier was, linked or redirected
    /// to, once whatever its trailing slash; at most `max_product_pages` distinct product pages
    /// are remembered.
    pub(super) fn record_product_page(&mut self, page: &Url, max_product_pages: usize) {
        if self.product_pages.len() < max_product_pages {
            self.product_pages
                .insert(CrawledUrl::new(page.clone()).page_spelling().to_string());
        }
    }

    pub(super) fn counts(&self) -> FrontierYieldCounts {
        FrontierYieldCounts {
            pages: self.pages,
            product_pages: self.product_pages.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(path: &str) -> Url {
        Url::parse(&format!("https://shop.example{path}")).unwrap()
    }

    #[test]
    fn should_count_each_product_page_once_whatever_its_trailing_slash() {
        let mut tally = FrontierYield::default();

        tally.record_page();
        tally.record_page();
        tally.record_product_page(&url("/product/1"), 10);
        tally.record_product_page(&url("/product/1/"), 10);
        tally.record_product_page(&url("/product/2"), 10);

        assert_eq!(
            tally.counts(),
            FrontierYieldCounts {
                pages: 2,
                product_pages: 2,
            }
        );
    }

    #[test]
    fn should_remember_at_most_its_bound_of_product_pages() {
        let mut tally = FrontierYield::default();

        for page in 0..5 {
            tally.record_product_page(&url(&format!("/product/{page}")), 3);
        }

        assert_eq!(tally.counts().product_pages, 3);
    }
}
