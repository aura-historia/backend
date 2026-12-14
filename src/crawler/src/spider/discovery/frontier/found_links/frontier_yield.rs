//! What the pages a crawl fetched from its frontier, after its walk from the root, met of
//! product pages (`docs/crawler/scheduling-and-retries.md#unproductive-truncation`).

use std::collections::HashSet;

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
    /// Counts a page the crawl fetched from its frontier, and the page as a product page when
    /// `is_product`; at most `max_product_pages` distinct product pages are remembered.
    pub(super) fn record_page(&mut self, page: &str, is_product: bool, max_product_pages: usize) {
        self.pages = self.pages.saturating_add(1);
        if is_product {
            self.record_product_page(page, max_product_pages);
        }
    }

    /// Counts `page`, a product page a fetched page of the frontier linked.
    pub(super) fn record_product_page(&mut self, page: &str, max_product_pages: usize) {
        if self.product_pages.len() < max_product_pages {
            self.product_pages
                .insert(page.trim_end_matches('/').to_ascii_lowercase());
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

    #[test]
    fn should_count_each_product_page_once_whatever_its_trailing_slash_or_case() {
        let mut tally = FrontierYield::default();

        tally.record_page("https://shop.example/product/1", true, 10);
        tally.record_page("https://shop.example/category/", false, 10);
        tally.record_product_page("https://shop.example/product/1/", 10);
        tally.record_product_page("https://shop.example/Product/2", 10);

        assert_eq!(
            tally.counts(),
            FrontierYieldCounts {
                pages: 2,
                product_pages: 2,
            }
        );
    }

    #[test]
    fn should_keep_counting_pages_beyond_the_product_pages_it_remembers() {
        let mut tally = FrontierYield::default();

        for page in 0..5 {
            tally.record_page(&format!("https://shop.example/product/{page}"), true, 3);
        }

        assert_eq!(
            tally.counts(),
            FrontierYieldCounts {
                pages: 5,
                product_pages: 3,
            }
        );
    }
}
