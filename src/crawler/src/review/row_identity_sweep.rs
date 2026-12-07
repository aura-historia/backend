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
use crate::scraper::same_product::{is_list_page, titles_agree};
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
/// The most rows the sweep evaluates over all its pages, shared evenly between them so a long
/// first page leaves the others their first rows.
const MAX_SWEPT_ROWS: usize = 400;
/// The most rows a finding names per identity, and the most identities the guard names.
pub(crate) const MAX_NAMED: usize = 5;

/// A listing page the sweep fetched live, named by the URL the fetch ended at, as the scraper
/// names the items it registers from it.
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

/// The listing pages to sweep: those of the review's item URLs among `review_page_urls` first,
/// then those of the ListingSource's other item URLs `source_item_urls`, in order and each once,
/// at most [`MAX_SWEPT_LISTING_PAGES`], so a review whose rows all come from one page is still
/// judged across pages. None on a ListingSource whose review pages are no rows.
pub(crate) fn listing_pages_to_sweep<'a>(
    review_page_urls: impl Iterator<Item = &'a Url>,
    source_item_urls: impl Iterator<Item = &'a Url>,
) -> Vec<Url> {
    let review_pages: Vec<Url> = review_page_urls
        .filter(|url| row_key(url).is_some())
        .map(listing_page_url)
        .collect();
    if review_pages.is_empty() {
        return Vec::new();
    }
    let others = source_item_urls
        .filter(|url| row_key(url).is_some())
        .map(listing_page_url);
    let mut pages: Vec<Url> = Vec::new();
    for page in review_pages.into_iter().chain(others) {
        if pages.len() == MAX_SWEPT_LISTING_PAGES {
            break;
        }
        if !pages.contains(&page) {
            pages.push(page);
        }
    }
    pages
}

/// A row an identity was derived from, with what decides whether rows sharing it show one item.
struct DerivedRow {
    row: SweptRow,
    page: usize,
    list_page: bool,
    prints_identity: bool,
}

/// The identities `schemas` derive, as runtime selection picks a schema, from rows of `pages`
/// under `rule` that show different items ([`show_one_item`]). A row the schemas derive no
/// identity from is captured under the hash of its own URL and shares none.
pub(crate) fn shared_row_identities(
    rule: &ListingRows,
    schemas: &[ProductCssSelectorSchema],
    pages: &[SweptListingPage],
) -> Result<Vec<SharedRowIdentity>, ListingRowsError> {
    let rows_per_page = MAX_SWEPT_ROWS / pages.len().max(1);
    let mut by_identity: BTreeMap<String, Vec<DerivedRow>> = BTreeMap::new();
    for (page_index, page) in pages.iter().enumerate() {
        for row in rule.rows(&page.html)?.into_iter().take(rows_per_page) {
            let html = Html::parse_document(&row.document);
            let Some(raw) = selected_extraction(schemas, &row.document, &html) else {
                continue;
            };
            let Some(identity) = capturable_identity(&raw.source_listing_id) else {
                continue;
            };
            let url = item_url(&page.url, &row.key);
            let prints_identity = html
                .root_element()
                .text()
                .collect::<String>()
                .contains(identity.as_str());
            by_identity.entry(identity).or_default().push(DerivedRow {
                list_page: is_list_page(&url),
                row: SweptRow {
                    url: url.to_string(),
                    title: raw.title().map(|title| title.trim().to_owned()),
                },
                page: page_index,
                prints_identity,
            });
        }
    }
    Ok(by_identity
        .into_iter()
        .filter(|(_, rows)| rows.len() > 1 && !show_one_item(rows))
        .map(|(identity, rows)| SharedRowIdentity {
            identity,
            rows: rows
                .into_iter()
                .take(MAX_NAMED)
                .map(|derived| derived.row)
                .collect(),
        })
        .collect())
}

/// Whether `rows` sharing an identity show one item, as one listed on several listing pages: each
/// is on a page of its own, since a page's rows are different items, each prints the identity
/// as visible text, so it names the item rather than an element of the page's template, and their
/// titles agree as the scraper's same-product rule compares them ([`titles_agree`]), on no
/// numbered list page. Anything else parks or retires all but one of them at runtime.
fn show_one_item(rows: &[DerivedRow]) -> bool {
    let first = &rows[0];
    rows.iter().enumerate().all(|(index, row)| {
        row.prints_identity
            && !row.list_page
            && rows[..index].iter().all(|earlier| earlier.page != row.page)
            && titles_agree(first.row.title.as_deref(), row.row.title.as_deref())
    })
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

    /// An attribute identity the row does not print, such as a page builder's element id, names
    /// no item even where two pages' rows share a title: two plates titled `Teller` may be two
    /// plates, and the scraper would retire one as the other's duplicate.
    #[test]
    fn should_report_an_unprinted_identity_rows_with_one_title_share() {
        let attribute_schema = ProductCssSelectorSchema {
            source_listing_id: Some(ExtractionRule {
                selector: CssSelector::from("div.produkt".to_owned()),
                additional_selectors: Vec::new(),
                extract: ExtractionKind::Attribute {
                    name: "data-id".into(),
                },
                cardinality: ExtractionCardinality::First,
            }),
            ..schema("span.nr")
        };
        let pages = [
            page(
                "/silber/",
                &[("99b73cf", "Teller", "4711"), ("a2", "Dose", "4712")],
            ),
            page(
                "/porzellan/",
                &[("99b73cf", "Teller", "4801"), ("b2", "Vase", "4802")],
            ),
        ];
        let without_template_text: Vec<SweptListingPage> = pages
            .into_iter()
            .map(|page| SweptListingPage {
                html: page.html.replace(r#"<span class="tpl">99b73cf</span>"#, ""),
                ..page
            })
            .collect();

        let shared = shared_row_identities(&rule(), &[attribute_schema], &without_template_text)
            .expect("rule");

        assert_eq!(
            shared
                .iter()
                .map(|shared| shared.identity.as_str())
                .collect::<Vec<_>>(),
            vec!["99b73cf"]
        );
    }

    #[rstest::rstest]
    #[case::rows_of_one_page(&[("/silber/", "a1", "Teedose"), ("/silber/", "a2", "Teedose")])]
    #[case::rows_without_a_title(&[("/silber/", "a1", ""), ("/neu/", "b1", "")])]
    #[case::a_numbered_list_page(&[("/silber/", "a1", "Teedose"), ("/silber/page/2/", "b1", "Teedose")])]
    fn should_report_a_printed_identity_the_scraper_would_not_read_as_one_item(
        #[case] rows: &[(&str, &str, &str)],
    ) {
        let pages: Vec<SweptListingPage> = rows
            .iter()
            .fold(
                Vec::<(String, Vec<(&str, &str, &str)>)>::new(),
                |mut pages, (path, key, title)| {
                    match pages.iter_mut().find(|(page, _)| page == path) {
                        Some((_, page_rows)) => page_rows.push((key, title, "4711")),
                        None => pages.push(((*path).to_owned(), vec![(key, title, "4711")])),
                    }
                    pages
                },
            )
            .iter()
            .map(|(path, page_rows)| page(path, page_rows))
            .collect();

        let shared = shared_row_identities(&rule(), &[schema("span.nr")], &pages).expect("rule");

        assert_eq!(
            shared
                .iter()
                .map(|shared| shared.identity.as_str())
                .collect::<Vec<_>>(),
            vec!["4711"]
        );
    }

    #[test]
    fn should_sweep_the_review_rows_listing_pages_then_the_sources_others_each_once() {
        let urls = |urls: &[&str]| -> Vec<Url> {
            urls.iter()
                .map(|url| Url::parse(url).expect("url"))
                .collect()
        };
        let review = urls(&[
            "https://antique-shop.example/silber/?aura-row=1",
            "https://antique-shop.example/silber/?aura-row=2",
            "https://antique-shop.example/produkt/teedose",
        ]);
        let source = urls(&[
            "https://antique-shop.example/silber/?aura-row=7",
            "https://antique-shop.example/uhren/?aura-row=3",
            "https://antique-shop.example/moebel/?aura-row=4",
            "https://antique-shop.example/glas/?aura-row=5",
        ]);

        assert_eq!(
            listing_pages_to_sweep(review.iter(), source.iter())
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            vec![
                "https://antique-shop.example/silber/",
                "https://antique-shop.example/uhren/",
                "https://antique-shop.example/moebel/"
            ]
        );
        assert_eq!(
            listing_pages_to_sweep(review[2..].iter(), source.iter()),
            Vec::<Url>::new(),
            "a review without rows sweeps nothing"
        );
    }
}
