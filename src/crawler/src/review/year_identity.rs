//! Whether a candidate's identity rule reads a year instead of the product's own number, which the
//! approval guard refuses (`docs/crawler/extraction-and-review.md`, approval guard). A shop's
//! products share a year (a book's publication year, a poster's date), so such a rule gives many
//! products one `source_listing_id`: the first is captured and every other one is parked in an
//! identity conflict and never captured
//! (`docs/crawler/scheduling-and-retries.md#identity-conflicts`). The review pages rarely share a
//! year, so the cross-page check that refuses an identity repeated across pages does not see it.

use crate::review::model::schema_matrix::SchemaMatrix;
use regex::regex;
use serde::Serialize;
use url::Url;

/// A review page whose identity, as a candidate schema derives it, is a year while its URL names
/// another number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct YearIdentityPage {
    pub url: String,
    pub identity: String,
}

/// A candidate schema that derives a year as the identity of every review page it extracts one
/// from, at least two, while each page's URL names another number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct YearIdentityRule {
    pub schema_index: usize,
    pub pages: Vec<YearIdentityPage>,
}

/// The candidate schemas of `matrix` whose identity rule reads a year: on every review page a
/// schema applies to and derives an identity from, at least two, the identity is a year (four
/// digits from 1400 to 2099) and the last number of three or more digits in the page URL is
/// another one, the shop's own number for the product. A shop numbering its products from 1400
/// to 2099 names that number in the URL, so its pages pass; a page that derives no identity shows
/// nothing either way.
pub(crate) fn year_identity_rules(matrix: &SchemaMatrix) -> Vec<YearIdentityRule> {
    matrix
        .candidates
        .iter()
        .filter_map(|candidate| {
            let identified: Vec<(&str, &str)> = candidate
                .pages
                .iter()
                .filter(|page| page.apply_ok)
                .filter_map(|page| {
                    let identity = page.extracted.as_ref()?.source_listing_id.trim();
                    (!identity.is_empty()).then_some((page.url.as_str(), identity))
                })
                .collect();
            let reads_years = identified.len() >= 2
                && identified
                    .iter()
                    .all(|(url, identity)| is_year_beside_another_number(url, identity));
            reads_years.then(|| YearIdentityRule {
                schema_index: candidate.schema_index,
                pages: identified
                    .into_iter()
                    .map(|(url, identity)| YearIdentityPage {
                        url: url.to_owned(),
                        identity: identity.to_owned(),
                    })
                    .collect(),
            })
        })
        .collect()
}

/// Whether `identity` is a year and the last number of three or more digits in `url` is another
/// number (`/carta-esferica-…-1788-39236` and `1788`), while `identity` is not where shops put
/// their own number: the number the page name starts with (PrestaShop's
/// `/1585-affiche-pascarel-1980.html`) or a whole query value (`detail.php?id=1788`).
fn is_year_beside_another_number(url: &str, identity: &str) -> bool {
    let is_year = regex!(r"^(?:1[4-9]|20)[0-9]{2}$").is_match(identity);
    let last_number = regex!(r"[0-9]{3,}")
        .find_iter(url)
        .last()
        .map(|number| number.as_str());
    is_year
        && last_number.is_some_and(|number| number != identity)
        && !is_the_shops_number(url, identity)
}

/// Whether `identity` is the number `url`'s page name starts with, or a whole query value of it.
fn is_the_shops_number(url: &str, identity: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let page_name = url
        .path_segments()
        .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
        .unwrap_or_default();
    let leading_number = regex!(r"^[0-9]+")
        .find(page_name)
        .map(|number| number.as_str());
    leading_number == Some(identity) || url.query_pairs().any(|(_, value)| value == identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::schema_candidate_evaluation::SchemaCandidateEvaluation;
    use crate::review::model::schema_page_evaluation::{SchemaPageEvaluation, SchemaPageReference};
    use crate::scraper::css_selector::product_schema::RawExtractedProduct;

    const LIBRERIA: &str = "https://libreria.example/es/libro";

    /// A review page the candidate applies to, deriving `identity`.
    fn page(url: String, identity: Option<&str>) -> SchemaPageEvaluation {
        SchemaPageEvaluation {
            page_reference: SchemaPageReference::Input { page_index: 0 },
            url,
            role: "product".to_owned(),
            apply_ok: true,
            extracted: identity.map(|identity| RawExtractedProduct {
                source_listing_id: identity.to_owned(),
                title: Some("Carta esférica".to_owned()),
                description: Vec::new(),
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: None,
                images: Vec::new(),
                raw_attributes: Default::default(),
            }),
            error: None,
            plausibility_findings: Default::default(),
            cross_page_findings: Default::default(),
            identity_agreement_findings: Default::default(),
            fields: Vec::new(),
        }
    }

    fn matrix(pages: Vec<SchemaPageEvaluation>) -> SchemaMatrix {
        SchemaMatrix {
            review_id: None,
            listing_source_name: None,
            candidates: vec![SchemaCandidateEvaluation {
                schema_index: 0,
                pages,
            }],
            removed_page_matches: Vec::new(),
            page_signals: Vec::new(),
            live_evaluation: None,
        }
    }

    /// libreriacompraventa.com's approved rule read each book's publication year, also on a
    /// page whose slug holds the year, and never the book number that ends its URL.
    #[test]
    fn should_find_a_rule_that_reads_a_year_beside_the_product_number() {
        let pages = vec![
            page(
                format!("{LIBRERIA}/carta-esferica-del-oceano-39236"),
                Some("1788"),
            ),
            page(
                format!("{LIBRERIA}/leccion-inaugural-curso-academico-1998-22418"),
                Some(" 1998 "),
            ),
            page(format!("{LIBRERIA}/sin-identidad-30001"), None),
        ];

        assert_eq!(
            year_identity_rules(&matrix(pages)),
            vec![YearIdentityRule {
                schema_index: 0,
                pages: vec![
                    YearIdentityPage {
                        url: format!("{LIBRERIA}/carta-esferica-del-oceano-39236"),
                        identity: "1788".to_owned(),
                    },
                    YearIdentityPage {
                        url: format!("{LIBRERIA}/leccion-inaugural-curso-academico-1998-22418"),
                        identity: "1998".to_owned(),
                    },
                ],
            }]
        );
    }

    /// A shop that numbers its products between 1400 and 2099 names the number in its URLs
    /// (brocantedeco.com's `/1396-service-a-cafe…`). Its URLs may name no number, one page may
    /// derive a number that is no year, and a single page shows nothing about a rule. A year that
    /// ends the URL is taken for the shop's number, which this check leaves to the reviewer.
    #[rstest::rstest]
    #[case::number_in_the_url(vec![
        ("https://brocante.example/1396-service-a-cafe.html", Some("1396")),
        ("https://brocante.example/1431-plats-et-sauciere.html", Some("1431")),
    ])]
    #[case::no_number_in_the_url(vec![
        ("https://artifiche.example/product/chexbres-le-balcon/", Some("1910")),
        ("https://artifiche.example/product/ascona-lac-majeur/", Some("1925")),
    ])]
    #[case::one_identity_no_year(vec![
        ("https://libreria.example/es/libro/carta-esferica-39236", Some("1788")),
        ("https://libreria.example/es/libro/plantae-novae-9482", Some("9482-B")),
    ])]
    #[case::year_as_the_last_number(vec![
        ("https://elbe.example/fr/affiches/1585-pascarel-1980.html", Some("1980")),
        ("https://elbe.example/fr/affiches/3443-matisse-1970.html", Some("1970")),
    ])]
    #[case::shop_number_leading_the_page_name(vec![
        ("https://elbe.example/fr/affiches/1585-pascarel-1980.html", Some("1585")),
        ("https://elbe.example/fr/affiches/1621-cassandre-1932.html", Some("1621")),
    ])]
    #[case::shop_number_as_a_query_value(vec![
        ("https://shop.example/detail.php?id=1788&ref=20345", Some("1788")),
        ("https://shop.example/detail.php?id=1802&ref=20346", Some("1802")),
    ])]
    #[case::one_page(vec![
        ("https://libreria.example/es/libro/carta-esferica-39236", Some("1788")),
    ])]
    fn should_find_no_year_rule_without_another_number_on_every_page(
        #[case] pages: Vec<(&str, Option<&str>)>,
    ) {
        let pages = pages
            .into_iter()
            .map(|(url, identity)| page(url.to_owned(), identity))
            .collect();

        assert_eq!(year_identity_rules(&matrix(pages)), vec![]);
    }
}
