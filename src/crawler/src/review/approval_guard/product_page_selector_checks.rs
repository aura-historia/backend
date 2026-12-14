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

/// The most information pages of the sample the console reads a selector on.
const MAX_INFORMATION_PAGES: usize = 3;

/// Words that name a page about the shop rather than an item, such as its contact, legal notice,
/// privacy, terms or shipping page, in the languages of the shops the crawler reads, and that no
/// item's name holds: a URL's last path segment of at most [`MAX_INFORMATION_PAGE_WORDS`] words
/// holding one of them names such a page. Words an item's name may hold, such as `contact` (a
/// contact print), `privacy` (a privacy screen) or `legal`, name one only as the whole segment
/// ([`INFORMATION_PAGES`]).
const INFORMATION_WORDS: [&str; 24] = [
    "agb",
    "cgu",
    "cgv",
    "confidentialite",
    "contactez",
    "contacto",
    "contato",
    "contatti",
    "contatto",
    "datenschutz",
    "datenschutzerklaerung",
    "datenschutzerklarung",
    "impressum",
    "kontakt",
    "kontaktformular",
    "legales",
    "legali",
    "livraison",
    "privacidad",
    "spedizioni",
    "versandkosten",
    "widerruf",
    "widerrufsbelehrung",
    "widerrufsrecht",
];

/// Last path segments that name a page about the shop as a whole, words joined by `-`.
const INFORMATION_PAGES: [&str; 31] = [
    "a-propos",
    "about",
    "about-us",
    "chi-siamo",
    "conditions-de-vente",
    "conditions-generales-de-vente",
    "contact",
    "contact-us",
    "contacts",
    "cookie-policy",
    "faq",
    "faqs",
    "legal",
    "legal-notice",
    "mentions-legales",
    "over-ons",
    "privacy",
    "privacy-notice",
    "privacy-policy",
    "quienes-somos",
    "qui-sommes-nous",
    "shipping",
    "terms",
    "terms-and-conditions",
    "terms-and-conditions-of-use",
    "terms-of-service",
    "uber-uns",
    "ueber-uns",
    "versand",
    "wir-uber-uns",
    "wir-ueber-uns",
];

/// The most words, besides numbers, the last path segment of an information page holds: an
/// item's slug is mostly longer.
const MAX_INFORMATION_PAGE_WORDS: usize = 4;

/// The most digits of a number that ends an information page's last path segment, as a CMS adds
/// to a second page of one name (`contact-2`); a longer one, such as a year, ends an item's slug.
const MAX_TRAILING_NUMBER_DIGITS: usize = 2;

/// The sample's homepage on the crawl host `domain`: the root without a query. The console reads
/// a candidate's selector on it, since a selector that matches the homepage matches the shop's
/// chrome rather than its product pages.
pub(super) fn sample_homepage(domain: &str, sample: &[String]) -> Option<Url> {
    sample
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .find(|url| url_on_crawl_host(url, domain) && url.path() == "/" && url.query().is_none())
}

/// Up to [`MAX_INFORMATION_PAGES`] of the sample's information pages on the crawl host `domain`,
/// the shallowest first and spread over the sample by a hash of the URL at each depth, one per last
/// path segment: pages whose last path segment names a page about the shop
/// ([`INFORMATION_WORDS`], [`INFORMATION_PAGES`]), such as `/kontakt/`,
/// `/fr/mentions-legales.htm` or `/dove-siamo-contatti/`, which are no product pages whatever URL
/// shape they share with them.
/// The console reads a candidate's selector on them as on the homepage, whether the pattern takes
/// them or not, since a selector a contact form or the pages' common layout satisfies matches
/// every such page of the shape the pattern does take.
pub(super) fn sample_information_pages(domain: &str, sample: &[String]) -> Vec<Url> {
    let mut pages: Vec<Url> = sample
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .filter(|url| url_on_crawl_host(url, domain) && names_an_information_page(url))
        .collect();
    // A shop links its own information pages from every page, near the root; a relative link a
    // crawl resolved under each category, such as `/category/<name>/contact`, names none.
    pages.sort_by_cached_key(|url| {
        use sha2::{Digest, Sha256};
        let depth = url.path_segments().map_or(0, |segments| {
            segments.filter(|segment| !segment.is_empty()).count()
        });
        (depth, Sha256::digest(url.as_str().as_bytes()))
    });
    // One page per last segment: a relative link a crawl resolved under each category repeats
    // its segment, and one page may be stored under several spellings.
    let mut segments = std::collections::HashSet::new();
    pages.retain(|page| segments.insert(last_path_segment(page).map(str::to_ascii_lowercase)));
    pages.truncate(MAX_INFORMATION_PAGES);
    pages
}

fn names_an_information_page(url: &Url) -> bool {
    let Some(segment) = last_path_segment(url) else {
        return false;
    };
    let segment = segment.to_ascii_lowercase();
    let name = segment
        .rsplit_once('.')
        .map_or(segment.as_str(), |(name, _)| name);
    let mut words: Vec<&str> = name
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .collect();
    let is_number = |word: &&str| word.bytes().all(|byte| byte.is_ascii_digit());
    // A CMS page id may lead the segment (`227-politique_de_confidentialite`), a short number may
    // end it (`contact-2`); any other number, such as a year, belongs to an item's slug.
    if words.first().is_some_and(is_number) {
        words.remove(0);
    }
    if words
        .last()
        .is_some_and(|word| is_number(word) && word.len() <= MAX_TRAILING_NUMBER_DIGITS)
    {
        words.pop();
    }
    !words.is_empty()
        && words.len() <= MAX_INFORMATION_PAGE_WORDS
        && !words.iter().any(is_number)
        && (INFORMATION_PAGES.contains(&words.join("-").as_str())
            || words.iter().any(|word| INFORMATION_WORDS.contains(word)))
}

fn last_path_segment(url: &Url) -> Option<&str> {
    url.path_segments()?.rfind(|segment| !segment.is_empty())
}

/// The pages a product page selector is read on to show it leaves out pages that are no product:
/// the sample's homepage and its information pages.
pub(super) struct PagesLeftOut<'a> {
    pub homepage: Option<&'a Url>,
    pub information_pages: &'a [Url],
}

/// The checks the product page `selector` fails on what the console read on the fetched
/// `probe_urls` and on the pages it must leave out in `redirects`, none when the selector matched
/// exactly one element, as the scraper keeps a page, of [`MIN_PROBES_SHOWN`] probe pages, or of
/// every one on a sample with fewer, and no element of the homepage or of an information page. A
/// selector not yet read on a probe page or the homepage fails closed, and so does a sample
/// without a homepage or one whose homepage led off the crawl host, since nothing then shows the
/// selector leaves out a page of the shop that is no product; an information page whose fetch
/// failed is no evidence either way. The console fetches the information pages before the
/// homepage, so a homepage read means they were tried.
pub(super) fn product_page_selector_checks(
    selector: &ProductPageSelector,
    probe_urls: &[Url],
    left_out: PagesLeftOut<'_>,
    redirects: &[SampleRedirect],
) -> Vec<FailedApprovalCheck> {
    let Some(homepage) = left_out.homepage else {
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
            .and_then(|redirect| {
                redirect
                    .selector_match
                    .as_ref()
                    .filter(|reading| reading.selector == *selector)
                    .map(|reading| (&redirect.final_url, reading.elements))
            })
    };
    let probes_read: Vec<(&Url, usize)> = probe_urls.iter().filter_map(read).collect();
    let Some((_, homepage_elements)) = read(homepage) else {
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
        .filter(|(_, elements)| *elements == 1)
        .map(|(page, _)| page.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    if shown < MIN_PROBES_SHOWN.min(probe_urls.len()) {
        failed.push(FailedApprovalCheck::ProductPageSelectorNotShown {
            shown,
            read: probes_read.len(),
            probe_urls: probe_urls.len(),
        });
    }
    if homepage_elements > 0 {
        failed.push(FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
            homepage: homepage.to_string(),
        });
    }
    let information_pages_shown: Vec<String> = left_out
        .information_pages
        .iter()
        .filter(|page| read(page).is_some_and(|(_, elements)| elements > 0))
        .map(Url::to_string)
        .collect();
    if !information_pages_shown.is_empty() {
        failed.push(
            FailedApprovalCheck::ProductPageSelectorMatchesInformationPages {
                pages: information_pages_shown,
            },
        );
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selector() -> ProductPageSelector {
        ProductPageSelector::new("body.single-post").unwrap()
    }

    fn homepage_only(homepage: &Url) -> PagesLeftOut<'_> {
        PagesLeftOut {
            homepage: Some(homepage),
            information_pages: &[],
        }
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
    fn should_pass_a_selector_that_matches_two_probe_pages_and_not_the_homepage() {
        let redirects = [
            read("/", selector(), false),
            read("/vase", selector(), true),
            read("/chair", selector(), true),
            read("/about", selector(), false),
        ];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/chair"), url("/about")],
            homepage_only(&url("/")),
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
            homepage_only(&url("/")),
            &redirects,
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown {
                shown: 1,
                read: 3,
                probe_urls: 3
            }]
        );
    }

    #[test]
    fn should_refuse_a_selector_that_matches_the_homepage() {
        let redirects = [read("/", selector(), true), read("/vase", selector(), true)];

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase")],
            homepage_only(&url("/")),
            &redirects,
        );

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
            homepage_only(&url("/")),
            &redirects,
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown {
                shown: 0,
                read: 2,
                probe_urls: 2
            }]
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
                homepage_only(&url("/")),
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
            homepage_only(&url("/")),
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
            homepage_only(&url("/")),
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
            homepage_only(&url("/")),
            &[counted("/", 0), counted("/category", 2)],
        );
        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown {
                shown: 0,
                read: 1,
                probe_urls: 1
            }]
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
                homepage_only(&url("/")),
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
                serde_json::json!({"selector": "body.single-post", "matched": true})
            )
            .is_err()
        );
    }

    #[test]
    fn should_refuse_a_selector_when_the_sample_has_no_homepage() {
        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase")],
            PagesLeftOut {
                homepage: None,
                information_pages: &[],
            },
            &[read("/vase", selector(), true)],
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage]
        );
    }

    /// A contact form plugin's form shows once on every page that offers it: an item page's
    /// enquiry and the shop's contact page alike.
    #[test]
    fn should_refuse_a_selector_that_matches_an_information_page() {
        let contact_form = ProductPageSelector::new("form.wpcf7-form").unwrap();
        let redirects = [
            read("/", contact_form.clone(), false),
            read("/vase", contact_form.clone(), true),
            read("/chair", contact_form.clone(), true),
            read("/kontakt/", contact_form.clone(), true),
            read("/impressum/", contact_form.clone(), false),
        ];

        let failed = product_page_selector_checks(
            &contact_form,
            &[url("/vase"), url("/chair")],
            PagesLeftOut {
                homepage: Some(&url("/")),
                information_pages: &[url("/kontakt/"), url("/impressum/"), url("/agb/")],
            },
            &redirects,
        );

        assert_eq!(
            failed,
            vec![
                FailedApprovalCheck::ProductPageSelectorMatchesInformationPages {
                    pages: vec!["https://shop.example/kontakt/".to_owned()]
                }
            ]
        );
    }

    /// Two sample URLs that led to one page, such as an old slug redirected to the item's new
    /// one, show the selector on one page.
    #[test]
    fn should_count_probe_pages_that_led_to_one_page_once() {
        let redirected = SampleRedirect {
            final_url: url("/vase"),
            ..read("/vase-old", selector(), true)
        };

        let failed = product_page_selector_checks(
            &selector(),
            &[url("/vase"), url("/vase-old"), url("/about")],
            homepage_only(&url("/")),
            &[
                read("/", selector(), false),
                read("/vase", selector(), true),
                redirected,
                read("/about", selector(), false),
            ],
        );

        assert_eq!(
            failed,
            vec![FailedApprovalCheck::ProductPageSelectorNotShown {
                shown: 1,
                read: 3,
                probe_urls: 3
            }]
        );
    }

    #[test]
    fn should_take_the_samples_information_pages_by_their_last_path_segment() {
        let information_pages = [
            "https://shop.example/kontakt/",
            "https://shop.example/fr/227-politique_de_confidentialite",
            "https://shop.example/fr/mentions-legales.htm",
            "https://shop.example/dove-siamo-contatti/",
            "https://shop.example/pages/contact",
            "https://www.shop.example/ueber-uns.html",
            "https://shop.example/a-propos/",
            "https://shop.example/en/contact-2/",
            "https://shop.example/privacy-policy/",
            "https://shop.example/faq/",
            "https://shop.example/conditions-generales-de-vente",
        ];
        let others = [
            "https://shop.example/",
            "https://shop.example/tirage-contact-albumine-paysage-1870-signe/",
            "https://shop.example/cookie-jar-wedgwood/",
            "https://shop.example/legal-tender-coin-1900/",
            "https://shop.example/spiegel-ueber-kamin/",
            "https://shop.example/privacy-screen-1900/",
            "https://shop.example/paravent-privacy/",
            "https://shop.example/faq-vase/",
            "https://shop.example/mentions-1900/",
            "https://shop.example/contact-print-man-ray/",
            "https://shop.example/kontakt-1900/",
            "https://other.example/impressum/",
        ];
        let sample: Vec<String> = information_pages
            .iter()
            .chain(others.iter())
            .map(|url| (*url).to_owned())
            .collect();

        let pages = sample_information_pages("shop.example", &sample);

        assert_eq!(pages.len(), MAX_INFORMATION_PAGES);
        for page in &pages {
            assert!(
                information_pages.contains(&page.as_str()),
                "{page} is no information page"
            );
        }
        for page in information_pages {
            assert_eq!(
                sample_information_pages("shop.example", &[page.to_owned()]),
                vec![Url::parse(page).unwrap()],
                "{page}"
            );
        }
        for page in others {
            assert_eq!(
                sample_information_pages("shop.example", &[page.to_owned()]),
                Vec::new(),
                "{page}"
            );
        }
    }

    /// A relative `contact` link a crawl resolved under each category names no page of the shop;
    /// its own information pages sit near the root.
    #[test]
    fn should_prefer_the_samples_shallowest_information_pages() {
        let sample: Vec<String> = [
            "https://shop.example/category/marbre/contact",
            "https://shop.example/category/bronze/contact",
            "https://shop.example/category/luminaire/contact",
            "https://shop.example/category/argent/contact",
            "https://shop.example/fr/contact/",
            "https://shop.example/mentions-legales/",
        ]
        .map(str::to_owned)
        .to_vec();

        let pages = sample_information_pages("shop.example", &sample);

        assert_eq!(pages[..2], [url("/mentions-legales/"), url("/fr/contact/")]);
    }

    /// A relative link a crawl resolved under each category repeats one last segment, and one
    /// page has several spellings; each names one information page at most.
    #[test]
    fn should_take_one_information_page_per_last_path_segment() {
        let sample: Vec<String> = [
            "https://shop.example/kontakt/",
            "http://www.shop.example/kontakt/",
            "https://shop.example/moebel/kontakt",
            "https://shop.example/impressum/",
            "https://shop.example/datenschutz/",
        ]
        .map(str::to_owned)
        .to_vec();

        let pages = sample_information_pages("shop.example", &sample);

        let mut segments: Vec<&str> = pages
            .iter()
            .filter_map(|page| page.path_segments()?.rfind(|segment| !segment.is_empty()))
            .collect();
        segments.sort_unstable();
        assert_eq!(
            segments,
            ["datenschutz", "impressum", "kontakt"],
            "{pages:?}"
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
