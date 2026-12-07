//! Listing rows: a shop that shows its items only as rows of listing pages, each without a page of
//! its own (#3272). The ListingSource's URL pattern takes the listing pages and its
//! [`ListingRows`] rule reads the rows; each row is an item with its own [item URL](item_url), the
//! listing page's URL with the row's key in the [`ROW_PARAMETER`] query parameter, which the
//! crawler fetches as the row alone (`docs/crawler/extraction-and-review.md#listing-rows`).

use schemars::JsonSchema;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;
use url::Url;

/// The query parameter an item URL carries its row's key in. The crawler takes it off before it
/// fetches the listing page.
pub const ROW_PARAMETER: &str = "aura-row";

/// The most characters a row key holds; a longer one is no key.
const MAX_ROW_KEY_CHARS: usize = 200;

/// How a ListingSource's listing pages show their items: each element `row` selects on a listing
/// page that has a [`RowKey`] is one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListingRows {
    /// The CSS selector of one item's row on a listing page.
    pub row: String,
    /// What names the item within its listing page and keeps naming it while the shop shows it.
    pub key: RowKey,
}

/// What names a row's item: an attribute of the row element itself, such as a site builder's
/// `id="cc-m-product-123"`, or the text of the first element inside the row a selector matches,
/// such as its item number or title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub enum RowKey {
    Attribute { name: String },
    Text { selector: String },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ListingRowsError {
    #[error("invalid listing row selector `{selector}`: {reason}")]
    InvalidSelector { selector: String, reason: String },
    #[error("the listing row key attribute is blank")]
    BlankAttribute,
}

/// One row of a listing page: its key and the row alone as an HTML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingRow {
    pub key: String,
    pub document: String,
}

/// What a listing page shows of the row an item URL names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowLookup {
    /// The row, as an HTML document of its own.
    Found(String),
    /// The page shows rows, but none with the key: the item is gone from the page.
    Gone,
    /// The page shows no row at all, such as a page whose template changed or an error page, which
    /// says nothing about the item.
    NoRows,
}

impl ListingRows {
    /// Refuses a rule whose selectors do not parse or whose key attribute is blank.
    pub fn validate(&self) -> Result<(), ListingRowsError> {
        self.selectors().map(|_| ())
    }

    /// The rows of the listing page `html` with a key, in document order. Rows that share a key
    /// are left out, since no item URL could tell them apart.
    pub fn rows(&self, html: &str) -> Result<Vec<ListingRow>, ListingRowsError> {
        let (row, key) = self.selectors()?;
        let document = Html::parse_document(html);
        let keyed: Vec<(String, ElementRef<'_>)> = document
            .select(&row)
            .filter_map(|element| self.key_of(element, key.as_ref()).map(|key| (key, element)))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (key, _) in &keyed {
            *counts.entry(key.as_str()).or_default() += 1;
        }
        Ok(keyed
            .iter()
            .filter(|(key, _)| counts.get(key.as_str()) == Some(&1))
            .map(|(key, element)| ListingRow {
                key: key.clone(),
                document: row_document(*element),
            })
            .collect())
    }

    /// The row of the listing page `html` that `key` names.
    pub fn row(&self, html: &str, key: &str) -> Result<RowLookup, ListingRowsError> {
        let rows = self.rows(html)?;
        if rows.is_empty() {
            return Ok(RowLookup::NoRows);
        }
        Ok(rows
            .into_iter()
            .find(|row| row.key == key)
            .map_or(RowLookup::Gone, |row| RowLookup::Found(row.document)))
    }

    fn selectors(&self) -> Result<(Selector, Option<Selector>), ListingRowsError> {
        let row = parse(&self.row)?;
        let key = match &self.key {
            RowKey::Attribute { name } if name.trim().is_empty() => {
                return Err(ListingRowsError::BlankAttribute);
            }
            RowKey::Attribute { .. } => None,
            RowKey::Text { selector } => Some(parse(selector)?),
        };
        Ok((row, key))
    }

    fn key_of(&self, row: ElementRef<'_>, key_selector: Option<&Selector>) -> Option<String> {
        let raw = match (&self.key, key_selector) {
            (RowKey::Attribute { name }, _) => row.attr(name.trim())?.to_owned(),
            (RowKey::Text { .. }, Some(selector)) => {
                row.select(selector).next()?.text().collect::<String>()
            }
            (RowKey::Text { .. }, None) => return None,
        };
        let key = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        (!key.is_empty() && key.chars().count() <= MAX_ROW_KEY_CHARS).then_some(key)
    }
}

fn parse(selector: &str) -> Result<Selector, ListingRowsError> {
    Selector::parse(selector).map_err(|error| ListingRowsError::InvalidSelector {
        selector: selector.to_owned(),
        reason: format!("{error:?}"),
    })
}

/// The row alone as an HTML document, which the product schemas are applied to as to a page.
fn row_document(row: ElementRef<'_>) -> String {
    format!(
        "<!DOCTYPE html><html><head></head><body>{}</body></html>",
        row.html()
    )
}

/// Finds the listing-row rule of the ListingSource crawled on a host, so an item URL can be
/// fetched as its row wherever the crawler fetches pages.
#[async_trait::async_trait]
#[mockall::automock]
pub trait ListingRowRules: Send + Sync {
    /// The rule of the matched URL pattern of the ListingSource crawled on `host`, `None` when it
    /// has none.
    async fn listing_rows_on(
        &self,
        host: &str,
    ) -> Result<Option<ListingRows>, application::error::BoxError>;
}

/// Decodes a stored listing-row rule, `None` for a column without one; a value that is no rule
/// fails, so invalid persisted state is never read as no rule.
pub fn listing_rows_from_persisted(
    value: Option<serde_json::Value>,
) -> Result<Option<ListingRows>, serde_json::Error> {
    value.map(serde_json::from_value).transpose()
}

/// The item URL of the row `key` on the listing page `page`.
pub fn item_url(page: &Url, key: &str) -> Url {
    let mut url = listing_page_url(page);
    url.query_pairs_mut().append_pair(ROW_PARAMETER, key);
    url
}

/// The row key `url` names, `None` for a URL that is no item URL.
pub fn row_key(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == ROW_PARAMETER)
        .map(|(_, key)| key.into_owned())
}

/// The listing page `url` names: `url` without its row key.
pub fn listing_page_url(url: &Url) -> Url {
    let mut page = url.clone();
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(name, _)| name != ROW_PARAMETER)
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    if kept.len() == url.query_pairs().count() {
        return page;
    }
    if kept.is_empty() {
        page.set_query(None);
    } else {
        page.query_pairs_mut().clear().extend_pairs(kept);
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Jimdo store page as maisondora.de serves it: each item a block with its id, title,
    /// price and image, and no page of its own.
    const JIMDO_STORE: &str = r#"<html><body><h1>Gemälde</h1>
        <div id="cc-m-product-14610285823" class="j-product"><h4 class="fn">Landschaft 1942</h4>
          <img class="cc-shop-product-main-image" src="/a.jpg"><div class="cc-shop-product-price-current">180,00 €</div></div>
        <div id="cc-m-product-14610285023" class="j-product"><h4 class="fn">Stillleben</h4>
          <div class="cc-shop-product-price-current">95,00 €</div></div>
        </body></html>"#;

    fn jimdo_rows() -> ListingRows {
        ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
    }

    #[test]
    fn should_read_each_row_with_its_key_as_a_document_of_its_own() {
        let rows = jimdo_rows().rows(JIMDO_STORE).unwrap_or_default();

        assert_eq!(
            rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            ["cc-m-product-14610285823", "cc-m-product-14610285023"]
        );
        assert!(rows[0].document.contains("Landschaft 1942"));
        assert!(!rows[0].document.contains("Stillleben"));
    }

    /// Galerie Maurus Cathomas: each rug's detail block names its item number in a paragraph.
    #[test]
    fn should_key_a_row_by_the_text_a_selector_reads_in_it() {
        let rows = ListingRows {
            row: "div.detail".to_owned(),
            key: RowKey::Text {
                selector: "p.nr".to_owned(),
            },
        };
        let html = r#"<div class="detail"><h1>Jajim Old</h1><p class="nr">Artikel-Nr:
            10073926</p></div><div class="detail"><h1>No number</h1></div>"#;

        assert_eq!(
            rows.rows(html)
                .unwrap_or_default()
                .into_iter()
                .map(|row| row.key)
                .collect::<Vec<_>>(),
            ["Artikel-Nr: 10073926"],
            "a row without a key is no item"
        );
    }

    #[test]
    fn should_leave_out_rows_that_share_a_key() {
        let rows = ListingRows {
            row: "li".to_owned(),
            key: RowKey::Text {
                selector: "b".to_owned(),
            },
        };

        let keys: Vec<String> = rows
            .rows("<ul><li><b>Chair</b></li><li><b>Chair</b></li><li><b>Lamp</b></li></ul>")
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.key)
            .collect();

        assert_eq!(keys, ["Lamp"]);
    }

    #[test]
    fn should_tell_a_gone_row_from_a_page_without_rows() {
        let rows = jimdo_rows();

        assert!(matches!(
            rows.row(JIMDO_STORE, "cc-m-product-14610285023"),
            Ok(RowLookup::Found(document)) if document.contains("Stillleben")
        ));
        assert_eq!(rows.row(JIMDO_STORE, "cc-m-product-1"), Ok(RowLookup::Gone));
        assert_eq!(
            rows.row(
                "<html><body>Wartungsarbeiten</body></html>",
                "cc-m-product-1"
            ),
            Ok(RowLookup::NoRows)
        );
    }

    #[test]
    fn should_refuse_a_rule_whose_selector_does_not_parse() {
        let rows = ListingRows {
            row: "div[".to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        };

        assert!(matches!(
            rows.validate(),
            Err(ListingRowsError::InvalidSelector { .. })
        ));
    }

    #[test]
    fn should_round_trip_an_item_url_through_its_listing_page() {
        let page = Url::parse("https://maisondora.de/shop/gemaelde/?page=2").unwrap();

        let item = item_url(&page, "cc-m-product-14610285823 b");

        assert_eq!(
            item.as_str(),
            "https://maisondora.de/shop/gemaelde/?page=2&aura-row=cc-m-product-14610285823+b"
        );
        assert_eq!(
            row_key(&item).as_deref(),
            Some("cc-m-product-14610285823 b")
        );
        assert_eq!(listing_page_url(&item), page);
        assert_eq!(row_key(&page), None);
        assert_eq!(
            listing_page_url(&item_url(
                &Url::parse("https://x.example/shop/").unwrap(),
                "a"
            ))
            .as_str(),
            "https://x.example/shop/"
        );
    }
}
