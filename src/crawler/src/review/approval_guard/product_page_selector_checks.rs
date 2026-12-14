//! The approval guard's checks of a product page selector an agent wrote: the selector must show
//! on a page the pattern takes and must not show on the shop's homepage, as the console read it
//! on the pages it fetched as redirect probes. The contract is in
//! `docs/crawler/extraction-and-review.md` (product page selector).

use super::{FailedApprovalCheck, SampleRedirect, is_same_logical_host, url_on_crawl_host};
use crate::spider::classification::product_page_selector::ProductPageSelector;
use serde::{Deserialize, Serialize};
use url::Url;

/// How many elements of a page the console fetched a product page selector matched, counted up
/// to two (2 for two or more), recorded with the selector, so a reading of another selector is no
/// evidence for this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectorMatch {
    pub selector: ProductPageSelector,
    pub elements: usize,
}

/// A reading as `crawler_review_urls.product_page_selector_survey` stores it.
#[derive(Deserialize)]
struct StoredSelectorMatch {
    selector: String,
    elements: usize,
}

/// The stored `reading`; `None` when its selector is one today's validation refuses, so the page
/// is read again under the candidate's selector. A reading of another shape fails.
pub fn selector_reading_from_persisted(
    reading: serde_json::Value,
) -> Result<Option<SelectorMatch>, serde_json::Error> {
    let StoredSelectorMatch { selector, elements } = serde_json::from_value(reading)?;
    Ok(ProductPageSelector::new(selector)
        .ok()
        .map(|selector| SelectorMatch { selector, elements }))
}

/// The fewest probe pages a selector must match exactly one element of, unless the sample offers
/// fewer: a class one page carries, such as a post's own id, matches a single page, while a
/// product template's matches the products among the probes.
const MIN_PROBES_SHOWN: usize = 2;

/// The sample's homepage on the crawl host `domain`: the root without a query. The console reads
/// a candidate's selector on it, since a selector that matches the homepage matches the shop's
/// chrome rather than its product pages.
pub(super) fn sample_homepage(domain: &str, sample: &[String]) -> Option<Url> {
    sample
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .find(|url| url_on_crawl_host(url, domain) && url.path() == "/" && url.query().is_none())
}

/// The checks the product page `selector` fails on what the console read on the fetched
/// `probe_urls` and the sample's `homepage` in `redirects`, none when the selector matched exactly
/// one element, as the scraper keeps a page, of [`MIN_PROBES_SHOWN`] probe pages, or of every one
/// on a sample with fewer, and no element of the homepage. A selector not yet read on a probe page or the
/// homepage fails closed, and so does a sample without a homepage or one whose homepage led off
/// the crawl host, since nothing then shows the selector leaves out a page of the shop that is no
/// product.
pub(super) fn product_page_selector_checks(
    selector: &ProductPageSelector,
    probe_urls: &[Url],
    homepage: Option<&Url>,
    redirects: &[SampleRedirect],
) -> Vec<FailedApprovalCheck> {
    let Some(homepage) = homepage else {
        return vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage];
    };
    let homepage_left_the_host = redirects
        .iter()
        .find(|redirect| redirect.url == *homepage)
        .is_some_and(|redirect| !is_same_logical_host(&redirect.url, &redirect.final_url));
    if homepage_left_the_host {
        return vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage];
    }
    let read = |url: &Url| {
        redirects
            .iter()
            .find(|redirect| redirect.url == *url)
            .and_then(|redirect| redirect.selector_match.as_ref())
            .filter(|reading| reading.selector == *selector)
            .map(|reading| reading.elements)
    };
    let probes_read: Vec<usize> = probe_urls.iter().filter_map(read).collect();
    let Some(homepage_elements) = read(homepage) else {
        return vec![FailedApprovalCheck::ProductPageSelectorNotRead {
            probe_urls: probe_urls.len(),
        }];
    };
    if probes_read.is_empty() {
        return vec![FailedApprovalCheck::ProductPageSelectorNotRead {
            probe_urls: probe_urls.len(),
        }];
    }
    let mut failed = Vec::new();
    let shown = probes_read
        .iter()
        .filter(|elements| **elements == 1)
        .count();
    if shown < MIN_PROBES_SHOWN.min(probe_urls.len()) {
        failed.push(FailedApprovalCheck::ProductPageSelectorNotShown {
            read: probes_read.len(),
        });
    }
    if homepage_elements > 0 {
        failed.push(FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
            homepage: homepage.to_string(),
        });
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selector() -> ProductPageSelector {
        ProductPageSelector::new("body.single-post").unwrap()
    }

    fn url(path: &str) -> Url {
        Url::parse(&format!("https://shop.example{path}")).unwrap()
    }

    fn read(path: &str, selector: ProductPageSelector, matched: bool) -> SampleRedirect {
        SampleRedirect {
            url: url(path),
            final_url: url(path),
            final_url_stored_as_non_product: false,
            describes_one_product: false,
            rows: None,
            selector_match: Some(SelectorMatch {
                selector,
                elements: usize::from(matched),
            }),
        }
    }

    #[test]
    fn should_pass_a_selector_that_matches_a_probe_page_and_not_the_homepage() {
        let redirects = [
            read("/", selector(), false),
            read("/vase", selector(), true),
            read("/chair", selector(), true),
            read("/about", selector(), false),
        ];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/chair"), url("/about")],
            Some(&url("/")),
            &redirects,
        );

        assert_eq!(failed, Vec::new());
    }

    /// A class one page carries, such as the id of a single post, matches one probe page only;
    /// a product template's matches the products among the probes.
    #[test]
    fn should_refuse_a_selector_that_matches_a_single_probe_page_of_several() {
        let redirects = [
            read("/", selector(), false),
            read("/vase", selector(), true),
            read("/chair", selector(), false),
            read("/about", selector(), false),
        ];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/chair"), url("/about")],
            Some(&url("/")),
            &redirects,
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown { read: 3 }]
        );
    }

    #[test]
    fn should_refuse_a_selector_that_matches_the_homepage() {
        let redirects = [read("/", selector(), true), read("/vase", selector(), true)];

        let failed =
            product_page_selector_checks(&selector(), &[url("/vase")], Some(&url("/")), &redirects);

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
                homepage: "https://shop.example/".to_owned()
            }]
        );
    }

    #[test]
    fn should_refuse_a_selector_that_matches_no_fetched_probe_page() {
        let redirects = [
            read("/", selector(), false),
            read("/vase", selector(), false),
            read("/chair", selector(), false),
        ];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/chair")],
            Some(&url("/")),
            &redirects,
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown { read: 2 }]
        );
    }

    #[test]
    fn should_fail_closed_while_the_selector_was_read_on_no_probe_page_or_not_on_the_homepage() {
        let other = ProductPageSelector::new("body.product").unwrap();
        let cases = [
            ("homepage unread", vec![read("/vase", selector(), true)]),
            ("probe unread", vec![read("/", selector(), false)]),
            (
                "read under another selector",
                vec![read("/", other.clone(), false), read("/vase", other, true)],
            ),
        ];

        for (case, redirects) in cases {
            let failed = product_page_selector_checks(
                &selector(),
                &[url("/vase")],
                Some(&url("/")),
                &redirects,
            );

            assert_eq!(
                failed,
                vec![FailedApprovalCheck::ProductPageSelectorNotRead { probe_urls: 1 }],
                "{case}"
            );
        }
    }

    /// A homepage that leads to another site, such as a parked brand domain, shows nothing of the
    /// shop's own layout.
    #[test]
    fn should_refuse_a_selector_whose_homepage_led_off_the_crawl_host() {
        let homepage = SampleRedirect {
            final_url: Url::parse("https://brand.example/").unwrap(),
            ..read("/", selector(), false)
        };

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase")],
            Some(&url("/")),
            &[homepage, read("/vase", selector(), true)],
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage]
        );
    }

    /// A homepage that shows the selected element at all, such as a blog roll that repeats a
    /// post's card, shows the selector reads the shop's layout; a probe page shows one product
    /// only when the selector matches one element of it.
    #[test]
    fn should_refuse_a_selector_the_homepage_shows_and_count_only_a_probe_it_matches_once() {
        let counted = |path: &str, elements| SampleRedirect {
            selector_match: Some(SelectorMatch {
                selector: selector(),
                elements,
            }),
            ..read(path, selector(), false)
        };

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/chair"), url("/category")],
            Some(&url("/")),
            &[
                counted("/", 2),
                counted("/vase", 1),
                counted("/chair", 1),
                counted("/category", 2),
            ],
        );
        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
                homepage: "https://shop.example/".to_owned()
            }]
        );

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/category")],
            Some(&url("/")),
            &[counted("/", 0), counted("/category", 2)],
        );
        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown { read: 1 }]
        );
    }

    /// A redirect to the same shop's other spelling or language path is the shop's homepage.
    #[test]
    fn should_read_a_homepage_that_redirected_on_the_crawl_host() {
        for target in [
            "https://www.shop.example/",
            "http://shop.example/",
            "https://shop.example/de/",
        ] {
            let homepage = SampleRedirect {
                final_url: Url::parse(target).unwrap(),
                ..read("/", selector(), true)
            };

            let failed = product_page_selector_checks(
                &selector(),
                &[url("/vase")],
                Some(&url("/")),
                &[homepage, read("/vase", selector(), true)],
            );

            assert_eq!(
                failed,
                vec![FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
                    homepage: "https://shop.example/".to_owned()
                }],
                "{target}"
            );
        }
    }

    #[test]
    fn should_read_a_stored_reading_whose_selector_is_refused_now_as_none_and_fail_on_a_malformed_one()
     {
        assert_eq!(
            selector_reading_from_persisted(
                serde_json::json!({"selector": "body.single-post", "elements": 1})
            )
            .unwrap(),
            Some(SelectorMatch {
                selector: selector(),
                elements: 1
            })
        );
        assert_eq!(
            selector_reading_from_persisted(
                serde_json::json!({"selector": "body:not(.home)", "elements": 0})
            )
            .unwrap(),
            None
        );
        assert!(
            selector_reading_from_persisted(
                serde_json::json!({"selector": "body.single-post", "matched": "yes"})
            )
            .is_err()
        );
    }

    #[test]
    fn should_refuse_a_selector_when_the_sample_has_no_homepage() {
        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase")],
            None,
            &[read("/vase", selector(), true)],
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage]
        );
    }

    #[test]
    fn should_take_the_samples_root_without_a_query_on_the_crawl_host_as_its_homepage() {
        let sample = [
            "https://other.example/".to_owned(),
            "https://shop.example/?lang=en".to_owned(),
            "https://shop.example/vase".to_owned(),
            "https://shop.example/".to_owned(),
        ];

        assert_eq!(sample_homepage("shop.example", &sample), Some(url("/")));
        assert_eq!(sample_homepage("shop.example", &sample[..3]), None);
    }
}
