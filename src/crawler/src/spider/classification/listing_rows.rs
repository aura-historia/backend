//! Listing rows: a shop that shows its items only as rows of listing pages, each without a page of
//! its own (#3272). The ListingSource's URL pattern takes the listing pages and its
//! [`ListingRows`] rule reads the rows; each row is an item with its own [item URL](item_url), the
//! listing page's URL with the row's key in the [`ROW_PARAMETER`] query parameter, which the
//! crawler fetches as the row alone (`docs/crawler/extraction-and-review.md#listing-rows`).

use schemars::JsonSchema;
use scraper::{ElementRef, Html, Node, Selector};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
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

/// What a rule reads on one listing page, the evidence on which the approval guard judges a rule
/// an agent wrote (`docs/crawler/extraction-and-review.md#listing-rows`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowSurvey {
    /// The elements the row selector selects, those without a key included.
    pub rows: usize,
    /// The key of every row that has one, in document order, keys several rows share included;
    /// the first [`MAX_SURVEYED_KEYS`] of them.
    pub keys: Vec<String>,
    /// How many selected rows have a key, beyond the [`MAX_SURVEYED_KEYS`] `keys` keeps too;
    /// `None` in a survey recorded before it was counted, which `keys` then counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyed_rows: Option<usize>,
    /// Whether a selected row holds another selected row, as a selector of any `div` does.
    pub nested: bool,
    /// The largest share of the page body's text one row holds, in percent, as a row that is the
    /// page's main column does.
    pub largest_row_text_percent: u8,
    /// The selected rows with a key that show at least [`MIN_ROW_TEXT_CHARS`] characters of
    /// visible text: an item's row shows its title or price, while a row that is only a picture,
    /// such as a gallery's lightbox link, shows none.
    pub rows_with_text: usize,
}

impl RowSurvey {
    /// How many selected rows have a key.
    pub fn keyed(&self) -> usize {
        self.keyed_rows.unwrap_or(self.keys.len())
    }
}

/// The most row keys a [`RowSurvey`] keeps.
pub const MAX_SURVEYED_KEYS: usize = 1_000;
/// The fewest characters of visible text, whitespace aside, a row must show to count as showing
/// text.
pub const MIN_ROW_TEXT_CHARS: usize = 3;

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
    /// The page shows the key on more than one row, so no row is the item's, while the item may
    /// still be there.
    Ambiguous,
}

impl ListingRows {
    /// Refuses a rule whose selectors do not parse or whose key attribute is blank.
    pub fn validate(&self) -> Result<(), ListingRowsError> {
        self.selectors().map(|_| ())
    }

    /// The rows of the listing page `html` with a key, in document order. Rows that share a key
    /// are left out, since no item URL could tell them apart.
    pub fn rows(&self, html: &str) -> Result<Vec<ListingRow>, ListingRowsError> {
        let keyed = self.keyed_rows(html)?;
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for row in &keyed {
            *counts.entry(row.key.as_str()).or_default() += 1;
        }
        let unique: Vec<bool> = keyed
            .iter()
            .map(|row| counts.get(row.key.as_str()) == Some(&1))
            .collect();
        Ok(keyed
            .into_iter()
            .zip(unique)
            .filter_map(|(row, unique)| unique.then_some(row))
            .collect())
    }

    /// The row of the listing page `html` that `key` names.
    pub fn row(&self, html: &str, key: &str) -> Result<RowLookup, ListingRowsError> {
        let keyed = self.keyed_rows(html)?;
        if keyed.is_empty() {
            return Ok(RowLookup::NoRows);
        }
        let mut named = keyed.into_iter().filter(|row| row.key == key);
        Ok(match (named.next(), named.next()) {
            (None, _) => RowLookup::Gone,
            (Some(row), None) => RowLookup::Found(row.document),
            (Some(_), Some(_)) => RowLookup::Ambiguous,
        })
    }

    /// What the rule reads on the listing page `html`.
    pub fn survey(&self, html: &str) -> Result<RowSurvey, ListingRowsError> {
        let (row, key) = self.selectors()?;
        let document = Html::parse_document(html);
        let selected: Vec<ElementRef<'_>> = document.select(&row).collect();
        let ids: HashSet<_> = selected.iter().map(|element| element.id()).collect();
        let nested = selected.iter().any(|element| {
            element
                .ancestors()
                .any(|ancestor| ids.contains(&ancestor.id()))
        });
        let body_chars = Selector::parse("body")
            .ok()
            .and_then(|body| document.select(&body).next())
            .map_or(0, |body| text_chars(body));
        let row_chars: Vec<usize> = selected
            .iter()
            .map(|element| text_chars(*element))
            .collect();
        let largest_row_chars = row_chars.iter().copied().max().unwrap_or(0);
        let keys: Vec<Option<String>> = selected
            .iter()
            .map(|element| self.key_of(*element, key.as_ref()))
            .collect();
        Ok(RowSurvey {
            rows: selected.len(),
            rows_with_text: keys
                .iter()
                .zip(&row_chars)
                .filter(|(key, chars)| key.is_some() && **chars >= MIN_ROW_TEXT_CHARS)
                .count(),
            keyed_rows: Some(keys.iter().flatten().count()),
            keys: keys.into_iter().flatten().take(MAX_SURVEYED_KEYS).collect(),
            nested,
            largest_row_text_percent: u8::try_from(
                (largest_row_chars * 100)
                    .checked_div(body_chars)
                    .unwrap_or(0)
                    .min(100),
            )
            .unwrap_or(100),
        })
    }

    /// Every row of `html` with a key, those that share one included.
    fn keyed_rows(&self, html: &str) -> Result<Vec<ListingRow>, ListingRowsError> {
        let (row, key) = self.selectors()?;
        let document = Html::parse_document(html);
        let head = base_element(&document);
        Ok(document
            .select(&row)
            .filter_map(|element| {
                self.key_of(element, key.as_ref()).map(|key| ListingRow {
                    key,
                    document: row_document(&head, element),
                })
            })
            .collect())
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

/// Elements whose subtree a browser never renders as text, such as a lazy-loading gallery's
/// `<noscript>` image fallback.
const NON_TEXT_ELEMENTS: [&str; 4] = ["style", "script", "template", "noscript"];
/// Classes the common themes and CSS frameworks give text only screen readers announce, such as
/// a gallery link's `Open image` label.
const VISUALLY_HIDDEN_CLASSES: [&str; 4] = [
    "screen-reader-text",
    "sr-only",
    "visually-hidden",
    "visuallyhidden",
];

/// The characters of `element`'s visible text other than whitespace: the text of its
/// descendants outside [`NON_TEXT_ELEMENTS`] and [`VISUALLY_HIDDEN_CLASSES`], as the product
/// schemas' text rules read it (`scraper::css_selector::rule`).
fn text_chars(element: ElementRef<'_>) -> usize {
    element
        .children()
        .map(|child| match child.value() {
            Node::Text(text) => text
                .chars()
                .filter(|character| !character.is_whitespace())
                .count(),
            Node::Element(descendant)
                if NON_TEXT_ELEMENTS.contains(&descendant.name())
                    || descendant
                        .classes()
                        .any(|class| VISUALLY_HIDDEN_CLASSES.contains(&class)) =>
            {
                0
            }
            Node::Element(_) => ElementRef::wrap(child).map_or(0, text_chars),
            _ => 0,
        })
        .sum()
}

fn parse(selector: &str) -> Result<Selector, ListingRowsError> {
    Selector::parse(selector).map_err(|error| ListingRowsError::InvalidSelector {
        selector: selector.to_owned(),
        reason: format!("{error:?}"),
    })
}

/// The listing page's `<base>` element, which the row's relative image and link URLs resolve
/// against; empty when it has none. The rest of the head, such as its canonical link, names the
/// listing page rather than the item, so it is left out.
fn base_element(document: &Html) -> String {
    Selector::parse("head base[href]")
        .ok()
        .and_then(|selector| document.select(&selector).next().map(|base| base.html()))
        .unwrap_or_default()
}

/// The row alone as an HTML document, which the product schemas are applied to as to a page.
fn row_document(head: &str, row: ElementRef<'_>) -> String {
    format!(
        "<!DOCTYPE html><html><head>{head}</head><body>{}</body></html>",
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
    url.set_fragment(None);
    url.query_pairs_mut().append_pair(ROW_PARAMETER, key);
    url
}

/// The row key `url` names, `None` for a URL that is no item URL.
pub fn row_key(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == ROW_PARAMETER)
        .map(|(_, key)| key.into_owned())
}

/// The listing page `url` names: `url` without its row key. The rest of the query keeps its
/// spelling byte for byte, as the crawler stores URLs (`docs/crawler/networking.md#stored-urls`).
pub fn listing_page_url(url: &Url) -> Url {
    let Some(query) = url.query() else {
        return url.clone();
    };
    let is_row_key = |pair: &&str| {
        let name = pair.split('=').next().unwrap_or_default();
        url::form_urlencoded::parse(name.as_bytes())
            .next()
            .is_some_and(|(name, _)| name == ROW_PARAMETER)
    };
    if !query.split('&').any(|pair| is_row_key(&pair)) {
        return url.clone();
    }
    let kept: Vec<&str> = query.split('&').filter(|pair| !is_row_key(pair)).collect();
    let mut page = url.clone();
    page.set_query((!kept.is_empty()).then(|| kept.join("&")).as_deref());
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
    fn should_survey_every_selected_row_and_the_keys_they_carry() {
        let survey = ListingRows {
            row: "li".to_owned(),
            key: RowKey::Text {
                selector: "b".to_owned(),
            },
        }
        .survey("<body><h1>Stock</h1><ul><li><b>Chair</b> oak</li><li><b>Chair</b></li><li>no key</li></ul></body>")
        .unwrap_or_else(|error| panic!("the rule is valid: {error}"));

        assert_eq!(
            survey,
            RowSurvey {
                rows: 3,
                keys: vec!["Chair".to_owned(), "Chair".to_owned()],
                keyed_rows: Some(2),
                nested: false,
                largest_row_text_percent: 34,
                rows_with_text: 2,
            }
        );
    }

    #[test]
    fn should_survey_rows_that_are_only_a_picture_as_rows_without_text() {
        let survey = ListingRows {
            row: "a.lightbox".to_owned(),
            key: RowKey::Attribute {
                name: "href".to_owned(),
            },
        }
        .survey(
            r#"<body><h1>Tapis</h1><a class="lightbox" href="/1.jpg"><img alt="Tapis persan" src="/1.jpg"></a>
            <a class="lightbox" href="/2.jpg"> <img src="/2.jpg"> </a><a class="lightbox" href="/3.jpg">Kilim</a></body>"#,
        )
        .unwrap_or_else(|error| panic!("the rule is valid: {error}"));

        assert_eq!((survey.rows, survey.rows_with_text), (3, 1));
    }

    /// Only text a visitor sees counts: a lazy-loading gallery's `<noscript>` fallback, inline
    /// scripts and styles and screen-reader-only labels are no text of the row, and a row's text
    /// counts from [`MIN_ROW_TEXT_CHARS`] characters on, whitespace aside.
    #[test]
    fn should_count_only_visible_text_of_at_least_three_characters_as_row_text() {
        let survey = ListingRows {
            row: "a.tile".to_owned(),
            key: RowKey::Attribute {
                name: "href".to_owned(),
            },
        }
        .survey(
            r#"<body>
            <a class="tile" href="/a"><img data-src="/a.jpg"><noscript><img src="/a.jpg"></noscript></a>
            <a class="tile" href="/b"><img src="/b.jpg"><script>var x=1;</script><style>.x{}</style></a>
            <a class="tile" href="/c"><img src="/c.jpg"><span class="screen-reader-text">Open image</span></a>
            <a class="tile" href="/d"><img src="/d.jpg"><template><p>Hidden</p></template></a>
            <a class="tile" href="/e">5 €</a>
            <a class="tile" href="/f">5 0 €</a>
            <a class="tile" href="/g"><span><b>Tisch</b></span></a>
            </body>"#,
        )
        .unwrap_or_else(|error| panic!("the rule is valid: {error}"));

        assert_eq!((survey.rows, survey.rows_with_text), (7, 2));
    }

    /// The rows the guard weighs are the items: a row without a key shows text for none.
    #[test]
    fn should_count_text_only_of_rows_with_a_key() {
        let survey = ListingRows {
            row: "div.tile".to_owned(),
            key: RowKey::Attribute {
                name: "data-id".to_owned(),
            },
        }
        .survey(
            r#"<body><div class="tile" data-id="a"><img src="/a.jpg"></div>
            <div class="tile" data-id="b"><img src="/b.jpg"></div>
            <div class="tile"><h2>Teppiche</h2></div><div class="tile"><h2>Leuchten</h2></div></body>"#,
        )
        .unwrap_or_else(|error| panic!("the rule is valid: {error}"));

        assert_eq!(
            (survey.rows, survey.keys.len(), survey.rows_with_text),
            (4, 2, 0)
        );
    }

    #[test]
    fn should_survey_rows_that_hold_rows_as_nested() {
        let survey = ListingRows {
            row: "div".to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
        .survey(
            r#"<body><div id="page"><div id="a">Chair</div><div id="b">Lamp</div></div></body>"#,
        )
        .unwrap_or_else(|error| panic!("the rule is valid: {error}"));

        assert!(survey.nested);
        assert_eq!(survey.largest_row_text_percent, 100);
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

    /// Shops spell their listing pages' queries in every way a server accepts.
    #[rstest::rstest]
    #[case::an_encoded_space("https://x.example/shop/?cat=a%20b")]
    #[case::a_comma("https://x.example/shop/?cat=c1_5,7")]
    #[case::a_slash("https://x.example/shop/?dir=a/b")]
    #[case::a_flag("https://x.example/shop/?Gemaelde")]
    #[case::a_plus("https://x.example/shop/?q=a+b&page=2")]
    fn should_keep_the_listing_page_query_byte_for_byte(#[case] page: &str) {
        let page = Url::parse(page).unwrap();

        assert_eq!(listing_page_url(&item_url(&page, "cc-m-product-1")), page);
    }

    #[test]
    fn should_tell_an_item_shown_twice_from_a_gone_one() {
        let html = r#"<div id="featured" class="p"><b>A</b></div><div class="p"><b>A</b></div>
            <div class="p"><b>B</b></div>"#;
        let rows = ListingRows {
            row: "div.p".to_owned(),
            key: RowKey::Text {
                selector: "b".to_owned(),
            },
        };

        assert_eq!(rows.row(html, "A"), Ok(RowLookup::Ambiguous));
        assert_eq!(rows.row(html, "C"), Ok(RowLookup::Gone));
    }

    #[test]
    fn should_keep_the_listing_page_base_for_the_row_relative_urls() {
        let html = r#"<html><head><base href="https://cdn.example/shop/"><link rel="canonical" href="/shop/"></head>
            <body><div id="cc-m-product-1"><img src="a.jpg"></div></body></html>"#;

        let row = jimdo_rows().row(html, "cc-m-product-1");

        assert!(
            matches!(&row, Ok(RowLookup::Found(document))
                if document.contains(r#"<base href="https://cdn.example/shop/">"#)
                    && !document.contains("canonical")),
            "{row:?}"
        );
    }

    /// A listing page reached by a redirect may keep the `Location`'s fragment, which the crawler
    /// never stores (`docs/crawler/networking.md#stored-urls`): its item URLs end with their key.
    #[test]
    fn should_leave_the_fragment_of_a_redirected_listing_page_out_of_its_item_urls() {
        let page = Url::parse("https://rows.example.com/en/drawings/#gallery").unwrap();

        let item = item_url(&page, "Chat endormi");

        assert_eq!(
            item.as_str(),
            "https://rows.example.com/en/drawings/?aura-row=Chat+endormi"
        );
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
