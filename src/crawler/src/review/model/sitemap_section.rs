//! What the sitemaps of a crawl that waits on a URL-pattern review listed, file by file, as the
//! review's validation summary keeps it under `sitemap_sections`
//! (`docs/crawler/extraction-and-review.md#url-pattern-sample-evidence`). It is evidence for the authors of
//! the URL pattern, never a product signal: the crawler draws no conclusion from it.

use serde::{Deserialize, Serialize};

/// The key of the validation summary that holds a URL-pattern review's sitemap sections.
pub const SITEMAP_SECTIONS_KEY: &str = "sitemap_sections";

/// One sitemap file and what it listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitemapSection {
    /// The file, in the crawler's stored spelling.
    pub url: String,
    /// Pages the file listed on the shop's host that no file read before it listed.
    pub pages: usize,
    /// The first of those pages, in the crawler's stored spelling.
    pub examples: Vec<String>,
}

/// The sitemap sections the review's `validation_summary` records; none when it records none or
/// a value that does not decode, which is evidence lost, not a decision changed.
pub fn sitemap_sections_of(validation_summary: &serde_json::Value) -> Vec<SitemapSection> {
    validation_summary
        .get(SITEMAP_SECTIONS_KEY)
        .and_then(|sections| Vec::<SitemapSection>::deserialize(sections).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_read_the_recorded_sections_and_none_from_a_summary_without_valid_ones() {
        let section = SitemapSection {
            url: "https://shop.example/product-sitemap.xml".to_owned(),
            pages: 2,
            examples: vec!["https://shop.example/chair/".to_owned()],
        };

        assert_eq!(
            sitemap_sections_of(&json!({ "sitemap_sections": [section.clone()] })),
            [section]
        );
        assert!(sitemap_sections_of(&json!({ "sample_count": 3 })).is_empty());
        assert!(sitemap_sections_of(&json!({ "sitemap_sections": [{ "url": 1 }] })).is_empty());
    }
}
