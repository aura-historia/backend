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
use crate::scraper::same_product::{PageDeclarations, ProductUrlIdentity, same_product_evidence};
use crate::spider::classification::listing_rows::{
    ListingRows, ListingRowsError, item_url, listing_page_url, row_key,
};
use crate::spider::utils::url::CrawledUrl;
use scraper::Html;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

/// The most listing pages a refresh sweeps, each fetched at the shop's pacing next to the review
/// pages.
pub(crate) const MAX_SWEPT_LISTING_PAGES: usize = 3;
/// The most listing pages a refresh fetches for the sweep, so pages of the ListingSource's other
/// items that fail or moved can be passed over for the next.
pub(crate) const MAX_SWEPT_PAGE_FETCHES: usize = 2 * MAX_SWEPT_LISTING_PAGES;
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

/// The listing pages a refresh fetches for the sweep.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SweepPlan {
    /// Those of the review's rows, at most [`MAX_SWEPT_LISTING_PAGES`]: the rows the review judges
    /// come from them, so a refresh that cannot read one fails.
    pub review_pages: Vec<Url>,
    /// Those of the ListingSource's other items, to fill the sweep up to
    /// [`MAX_SWEPT_LISTING_PAGES`] in order, so a review whose rows all come from one page is still
    /// judged across pages. A page that fails or moved is passed over: it registers no rows the
    /// review judges.
    pub other_pages: Vec<Url>,
}

/// The listing pages of the review's item URLs among `review_page_urls`, then those of the
/// ListingSource's other item URLs `source_item_urls`, each once, together at most
/// [`MAX_SWEPT_PAGE_FETCHES`]. None on a ListingSource whose review pages are no rows.
pub(crate) fn listing_pages_to_sweep<'a>(
    review_page_urls: impl Iterator<Item = &'a Url>,
    source_item_urls: impl Iterator<Item = &'a Url>,
) -> SweepPlan {
    let mut review_pages: Vec<Url> = Vec::new();
    for page in review_page_urls
        .filter(|url| row_key(url).is_some())
        .map(listing_page_url)
    {
        if review_pages.len() < MAX_SWEPT_LISTING_PAGES && !is_planned(&review_pages, &page) {
            review_pages.push(page);
        }
    }
    if review_pages.is_empty() {
        return SweepPlan::default();
    }
    let mut other_pages: Vec<Url> = Vec::new();
    for page in source_item_urls
        .filter(|url| row_key(url).is_some())
        .map(listing_page_url)
    {
        if review_pages.len() + other_pages.len() == MAX_SWEPT_PAGE_FETCHES {
            break;
        }
        if !is_planned(&review_pages, &page) && !is_planned(&other_pages, &page) {
            other_pages.push(page);
        }
    }
    SweepPlan {
        review_pages,
        other_pages,
    }
}

/// Whether `pages` hold `page`, whatever its trailing slash.
fn is_planned(pages: &[Url], page: &Url) -> bool {
    let page = CrawledUrl::new(page.clone());
    pages
        .iter()
        .any(|planned| CrawledUrl::new(planned.clone()).is_same_page(&page))
}

/// A row an identity was derived from.
struct DerivedRow {
    url: Url,
    title: Option<String>,
}

impl DerivedRow {
    /// The row as the same-product rule compares it: an item never captured, so with no captured
    /// identity, under the title the candidate reads.
    fn as_compared(&self) -> ProductUrlIdentity<'_> {
        ProductUrlIdentity {
            url: &self.url,
            captured_identity: None,
            title: self.title.as_deref(),
        }
    }
}

/// The identities `schemas` derive, as runtime selection picks a schema, from rows of `pages`
/// under `rule` that the scraper would not read as one item ([`show_one_item`]). A row the schemas
/// derive no identity from is captured under the hash of its own URL and shares none.
pub(crate) fn shared_row_identities(
    rule: &ListingRows,
    schemas: &[ProductCssSelectorSchema],
    pages: &[SweptListingPage],
) -> Result<Vec<SharedRowIdentity>, ListingRowsError> {
    let rows_per_page = MAX_SWEPT_ROWS / pages.len().max(1);
    let mut by_identity: BTreeMap<String, Vec<DerivedRow>> = BTreeMap::new();
    for page in pages {
        for row in rule.rows(&page.html)?.into_iter().take(rows_per_page) {
            let html = Html::parse_document(&row.document);
            let Some(raw) = selected_extraction(schemas, &row.document, &html) else {
                continue;
            };
            let Some(identity) = capturable_identity(&raw.source_listing_id) else {
                continue;
            };
            by_identity.entry(identity).or_default().push(DerivedRow {
                url: item_url(&page.url, &row.key),
                title: raw.title().map(|title| title.trim().to_owned()),
            });
        }
    }
    Ok(by_identity
        .into_iter()
        .filter(|(identity, rows)| !show_one_item(identity, rows))
        .map(|(identity, rows)| SharedRowIdentity {
            identity,
            rows: rows
                .into_iter()
                .take(MAX_NAMED)
                .map(|derived| SweptRow {
                    url: derived.url.to_string(),
                    title: derived.title,
                })
                .collect(),
        })
        .collect())
}

/// Whether `rows` sharing `identity` show one item as the scraper's
/// [same-product rule](same_product_evidence) reads a page and the listing already captured under
/// its identity: every two rows are the same row under another spelling of its listing page, such
/// as a language parameter, or in another language directory, or show the same title on no
/// numbered list page. Every pair is compared, since the scraper may capture any of them first and
/// the evidence is not transitive. A row item carries no captured identity and no head of its
/// own, so neither declares the other. Anything else parks or retires all but one of them at
/// runtime.
fn show_one_item(identity: &str, rows: &[DerivedRow]) -> bool {
    rows.iter().enumerate().all(|(index, row)| {
        rows[..index].iter().all(|earlier| {
            same_product_evidence(
                row.as_compared(),
                identity,
                &PageDeclarations::default(),
                earlier.as_compared(),
            )
            .is_some()
        })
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

    /// The scraper reads rows sharing an identity as one item when they are one row swept under
    /// two language spellings of its page, whatever their titles, or show one title on no numbered
    /// list page, whether on two pages or one.
    #[rstest::rstest]
    #[case::one_row_under_a_language_parameter(&[("/silber/?lang=de", "a1", "Teedose"), ("/silber/?lang=en", "a1", "Tea caddy")])]
    #[case::one_title_on_two_pages(&[("/silber/", "a1", "Teller"), ("/porzellan/", "b1", "Teller")])]
    #[case::one_title_twice_on_a_page(&[("/silber/", "a1", "Teller"), ("/silber/", "a2", "Teller")])]
    fn should_pass_an_identity_the_scraper_reads_as_one_item(#[case] rows: &[(&str, &str, &str)]) {
        assert_eq!(
            shared_row_identities(&rule(), &[schema("span.nr")], &pages_of(rows)).expect("rule"),
            Vec::new()
        );
    }

    #[rstest::rstest]
    #[case::titles_that_differ(&[("/silber/", "a1", "Teedose"), ("/uhren/", "b1", "Stockuhr")])]
    #[case::rows_without_a_title(&[("/silber/", "a1", ""), ("/neu/", "b1", "")])]
    #[case::a_numbered_list_page(&[("/silber/", "a1", "Teedose"), ("/silber/page/2/", "b1", "Teedose")])]
    #[case::one_key_on_two_pager_pages(&[("/silber/?page=1", "a1", "Teedose"), ("/silber/?page=2", "a1", "Stockuhr")])]
    #[case::rows_agreeing_only_through_the_first(&[
        ("/silber/?lang=de", "a1", "Teedose"),
        ("/silber/?lang=en", "a1", "Tea caddy"),
        ("/neu/", "b1", "Teedose"),
    ])]
    fn should_report_an_identity_the_scraper_would_not_read_as_one_item(
        #[case] rows: &[(&str, &str, &str)],
    ) {
        let pages = pages_of(rows);

        let shared = shared_row_identities(&rule(), &[schema("span.nr")], &pages).expect("rule");

        assert_eq!(
            shared
                .iter()
                .map(|shared| shared.identity.as_str())
                .collect::<Vec<_>>(),
            vec!["4711"]
        );
    }

    /// Listing pages of `rows`, each `(path, key, title)` a row numbered `4711` on the page at
    /// `path`, those of one path on one page.
    fn pages_of(rows: &[(&str, &str, &str)]) -> Vec<SweptListingPage> {
        rows.iter()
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
            .collect()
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
            "https://antique-shop.example/silber?aura-row=7",
            "https://antique-shop.example/uhren/?aura-row=3",
            "https://antique-shop.example/moebel/?aura-row=4",
            "https://antique-shop.example/glas/?aura-row=5",
            "https://antique-shop.example/uhren/?aura-row=8",
            "https://antique-shop.example/bilder/?aura-row=6",
            "https://antique-shop.example/teppiche/?aura-row=9",
            "https://antique-shop.example/lampen/?aura-row=10",
        ]);
        let page =
            |path: &str| Url::parse(&format!("https://antique-shop.example{path}")).expect("url");

        assert_eq!(
            listing_pages_to_sweep(review.iter(), source.iter()),
            SweepPlan {
                review_pages: vec![page("/silber/")],
                other_pages: ["/uhren/", "/moebel/", "/glas/", "/bilder/", "/teppiche/"]
                    .into_iter()
                    .map(page)
                    .collect(),
            }
        );
        assert_eq!(
            listing_pages_to_sweep(review[2..].iter(), source.iter()),
            SweepPlan::default(),
            "a review without rows sweeps nothing"
        );
    }
}
