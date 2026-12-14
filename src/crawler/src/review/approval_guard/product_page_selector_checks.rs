//! The approval guard's checks of a product page selector an agent wrote: the selector must show
//! on a page the pattern takes and must not show on the shop's homepage, as the console read it
//! on the pages it fetched as redirect probes. The contract is in
//! `docs/crawler/extraction-and-review.md` (product page selector).

use super::{FailedApprovalCheck, SampleRedirect, is_same_logical_host, url_on_crawl_host};
use crate::spider::classification::product_page_selector::ProductPageSelector;
use serde::{Deserialize, Serialize};
use url::Url;

/// Whether a product page selector matched a page the console fetched, recorded with the
/// selector, so a reading of another selector is no evidence for this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectorMatch {
    pub selector: ProductPageSelector,
    pub matched: bool,
}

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
/// `probe_urls` and the sample's `homepage` in `redirects`, none when the selector matched at
/// least one probe page and not the homepage. A selector not yet read on a probe page or the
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
            .map(|reading| reading.matched)
    };
    let probes_read: Vec<bool> = probe_urls.iter().filter_map(read).collect();
    let Some(homepage_matched) = read(homepage) else {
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
    if !probes_read.iter().any(|matched| *matched) {
        failed.push(FailedApprovalCheck::ProductPageSelectorNotShown {
            read: probes_read.len(),
        });
    }
    if homepage_matched {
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
            selector_match: Some(SelectorMatch { selector, matched }),
        }
    }

    #[test]
    fn should_pass_a_selector_that_matches_a_probe_page_and_not_the_homepage() {
        let redirects = [
            read("/", selector(), false),
            read("/vase", selector(), true),
            read("/about", selector(), false),
        ];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/about")],
            Some(&url("/")),
            &redirects,
        );

        assert_eq!(failed, Vec::new());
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
