//! The row-identity sweep of a live schema matrix: on a ListingSource whose items are rows of its
//! listing pages, the candidate's identity rule is applied to every row of the listing pages its
//! review pages come from, fetched live with them. A value such as a page builder's element id
//! can name one row on each listing page and still repeat across them, as the first row of every
//! category page does on some shops: the review's few rows cannot show that, while every listing
//! sharing it would be parked in an identity conflict at runtime and never captured. The
//! [approval guard](crate::review::approval_guard) refuses such a candidate; the contract is in
//! `docs/crawler/extraction-and-review.md` (listing rows).

use crate::review::captured_identity_sample::selected_extraction;
use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crate::scraper::plausibility::capturable_identity;
use crate::spider::classification::listing_rows::{
    ListingRows, ListingRowsError, item_url, listing_page_url, row_key,
};
use scraper::Html;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

/// The most listing pages a refresh sweeps, each fetched at the shop's pacing next to the review
/// pages.
pub(crate) const MAX_SWEPT_LISTING_PAGES: usize = 3;
/// The most rows the sweep evaluates over all its pages.
const MAX_SWEPT_ROWS: usize = 400;
/// The most rows a finding names per identity, and the most identities the guard names.
pub(crate) const MAX_NAMED: usize = 5;

/// A listing page the sweep fetched live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweptListingPage {
    pub url: Url,
    pub html: String,
}

/// An identity the candidate derives from rows that show different items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRowIdentity {
    pub identity: String,
    /// The item URLs of the first rows that derive it, with the title the candidate reads.
    pub rows: Vec<SweptRow>,
}

/// A row of a swept listing page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweptRow {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// The listing pages of the review's item URLs among `review_page_urls`, in order and each once,
/// at most [`MAX_SWEPT_LISTING_PAGES`]; none on a ListingSource whose review pages are no rows.
pub(crate) fn listing_pages_to_sweep<'a>(
    review_page_urls: impl Iterator<Item = &'a Url>,
) -> Vec<Url> {
    let mut pages: Vec<Url> = Vec::new();
    for url in review_page_urls.filter(|url| row_key(url).is_some()) {
        let page = listing_page_url(url);
        if !pages.contains(&page) {
            pages.push(page);
        }
        if pages.len() == MAX_SWEPT_LISTING_PAGES {
            break;
        }
    }
    pages
}

/// The identities `schemas` derive, as runtime selection picks a schema, from rows of `pages`
/// under `rule` that show different items: rows sharing an identity show one item only when each
/// shows the same title, as an item listed in two categories does. A row the schemas derive no
/// identity from is captured under the hash of its own URL and shares none.
pub(crate) fn shared_row_identities(
    rule: &ListingRows,
    schemas: &[ProductCssSelectorSchema],
    pages: &[SweptListingPage],
) -> Result<Vec<SharedRowIdentity>, ListingRowsError> {
    let mut by_identity: BTreeMap<String, Vec<SweptRow>> = BTreeMap::new();
    let mut evaluated = 0;
    'pages: for page in pages {
        for row in rule.rows(&page.html)? {
            if evaluated == MAX_SWEPT_ROWS {
                break 'pages;
            }
            evaluated += 1;
            let html = Html::parse_document(&row.document);
            let Some(raw) = selected_extraction(schemas, &row.document, &html) else {
                continue;
            };
            let Some(identity) = capturable_identity(&raw.source_listing_id) else {
                continue;
            };
            by_identity.entry(identity).or_default().push(SweptRow {
                url: item_url(&page.url, &row.key).to_string(),
                title: raw.title().map(|title| title.trim().to_owned()),
            });
        }
    }
    Ok(by_identity
        .into_iter()
        .filter(|(_, rows)| rows.len() > 1 && !show_one_item(rows))
        .map(|(identity, mut rows)| {
            rows.truncate(MAX_NAMED);
            SharedRowIdentity { identity, rows }
        })
        .collect())
}

/// Whether `rows` all show the same, non-blank title, compared without case and spacing.
fn show_one_item(rows: &[SweptRow]) -> bool {
    let normalized = |row: &SweptRow| {
        row.title
            .as_deref()
            .map(|title| {
                title
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
            })
            .filter(|title| !title.is_empty())
    };
    let first = normalized(&rows[0]);
    first.is_some() && rows.iter().all(|row| normalized(row) == first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::{
        CssSelector, ExtractionCardinality, ExtractionKind, ExtractionRule,
    };
    use crate::spider::classification::listing_rows::RowKey;
    use std::collections::BTreeMap;

    fn rule() -> ListingRows {
        ListingRows {
            row: "div.produkt".to_owned(),
            key: RowKey::Attribute {
                name: "data-id".to_owned(),
            },
        }
    }

    fn text(selector: &str) -> Option<ExtractionRule> {
        Some(ExtractionRule {
            selector: CssSelector::from(selector.to_owned()),
            additional_selectors: Vec::new(),
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        })
    }

    /// A schema whose title is the row's `h3` and whose identity is `identity_selector`'s text.
    fn schema(identity_selector: &str) -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: text(identity_selector),
            title: text("h3"),
            description: text("p"),
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: None,
            images: None,
            raw_attributes: BTreeMap::new(),
            sanitize: Default::default(),
        }
    }

    fn page(path: &str, rows: &[(&str, &str, &str)]) -> SweptListingPage {
        let rows: String = rows
            .iter()
            .map(|(key, title, number)| {
                format!(
                    r#"<div class="produkt" data-id="{key}"><h3>{title}</h3><p>Antik</p><span class="nr">{number}</span><span class="tpl">{key}</span></div>"#
                )
            })
            .collect();
        SweptListingPage {
            url: Url::parse(&format!("https://antique-shop.example{path}")).expect("url"),
            html: format!("<html><body>{rows}</body></html>"),
        }
    }

    /// The first row of each category page carries the page builder's element id `99b73cf`, so
    /// an identity rule on that id names two different items: both would be parked in an
    /// identity conflict and never captured.
    #[test]
    fn should_report_an_identity_two_listing_pages_derive_for_different_items() {
        let pages = [
            page(
                "/silber/",
                &[
                    ("99b73cf", "Teedose", "4711"),
                    ("04a1e9f", "Weinprobierschalen", "4712"),
                ],
            ),
            page(
                "/uhren/",
                &[
                    ("99b73cf", "Stockuhr", "4801"),
                    ("0736902", "Taschenuhr", "4802"),
                ],
            ),
        ];

        let shared = shared_row_identities(&rule(), &[schema("span.tpl")], &pages).expect("rule");

        assert_eq!(
            shared,
            vec![SharedRowIdentity {
                identity: "99b73cf".to_owned(),
                rows: vec![
                    SweptRow {
                        url: "https://antique-shop.example/silber/?aura-row=99b73cf".to_owned(),
                        title: Some("Teedose".to_owned()),
                    },
                    SweptRow {
                        url: "https://antique-shop.example/uhren/?aura-row=99b73cf".to_owned(),
                        title: Some("Stockuhr".to_owned()),
                    },
                ],
            }]
        );
    }

    #[test]
    fn should_pass_an_identity_that_names_one_item_on_every_page() {
        let pages = [
            page(
                "/silber/",
                &[
                    ("a1", "Teedose", "4711"),
                    ("a2", "Weinprobierschalen", "4712"),
                ],
            ),
            page(
                "/neu/",
                &[("b1", "Teedose", "4711"), ("b2", "Stockuhr", "4801")],
            ),
        ];

        assert_eq!(
            shared_row_identities(&rule(), &[schema("span.nr")], &pages).expect("rule"),
            Vec::new()
        );
    }

    #[test]
    fn should_sweep_the_listing_pages_of_row_review_pages_only_once_each() {
        let urls: Vec<Url> = [
            "https://antique-shop.example/silber/?aura-row=1",
            "https://antique-shop.example/silber/?aura-row=2",
            "https://antique-shop.example/produkt/teedose",
            "https://antique-shop.example/uhren/?aura-row=3",
        ]
        .iter()
        .map(|url| Url::parse(url).expect("url"))
        .collect();

        assert_eq!(
            listing_pages_to_sweep(urls.iter())
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            vec![
                "https://antique-shop.example/silber/",
                "https://antique-shop.example/uhren/"
            ]
        );
    }
}
