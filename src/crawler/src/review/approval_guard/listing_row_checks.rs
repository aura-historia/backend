//! The approval guard's checks of a listing-row rule an agent wrote: what the rule reads on the
//! listing pages the console fetched as redirect probes must look like one item per row, each
//! named by a key of its own. The contract is in `docs/crawler/extraction-and-review.md`
//! (listing rows).

use super::{FailedApprovalCheck, RepeatedRowKeys, SampleRedirect};
use crate::scraper::availability_text::resolved_availability;
use crate::scraper::plausibility::is_price_text;
use crate::spider::classification::listing_rows::{ListingRows, RowSurvey, listing_page_url};
use product_listing_core::listing_availability::ListingAvailability;
use regex::regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use url::Url;

/// What a listing-row rule read on a probe page the console fetched, recorded with the rule, so
/// a survey of another rule is no evidence for this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurveyedRows {
    pub rule: ListingRows,
    pub survey: RowSurvey,
}

/// The fewest items with a key of their own a listing page must show: a rule that finds one row
/// reads a page's main block, not its items.
const MIN_KEYED_ROWS: usize = 2;
/// The largest share of a listing page's text one row may hold, in percent.
const MAX_ROW_TEXT_PERCENT: u8 = 50;
/// The fewest keys for which a run 0, 1, 2 … or 1, 2, 3 … reads as positions, not item names.
const MIN_POSITIONAL_KEYS: usize = 3;
/// The fewest keys showing a price that refuse a rule, unless most keys do.
const MIN_PRICED_KEYS: usize = 2;
/// The most repeated or shared keys a refusal names.
const MAX_KEYS_NAMED: usize = 5;

/// The checks the listing-row `rule` fails on the surveys of the fetched `probe_urls` in
/// `redirects`, none when every surveyed page shows items as rows: at least one page was surveyed
/// under this rule; most surveyed pages show [`MIN_KEYED_ROWS`] keyed rows, most rows with a key;
/// no page shows a key on two rows; no page's keys are their positions or show a price or an
/// availability; no row holds another row
/// or most of its page's text; no page's keyed rows mostly lack visible text; and no page shares most of
/// its keys with another listing page, where every item would be captured twice.
pub(super) fn listing_row_checks(
    rule: &ListingRows,
    probe_urls: &[Url],
    redirects: &[SampleRedirect],
) -> Vec<FailedApprovalCheck> {
    let surveyed: Vec<(&SampleRedirect, &RowSurvey)> = probe_urls
        .iter()
        .filter_map(|url| redirects.iter().find(|redirect| redirect.url == *url))
        .filter_map(|redirect| {
            redirect
                .rows
                .as_ref()
                .filter(|rows| rows.rule == *rule)
                .map(|rows| (redirect, &rows.survey))
        })
        .collect();
    if surveyed.is_empty() {
        return if probe_urls.is_empty() {
            Vec::new()
        } else {
            vec![FailedApprovalCheck::ListingRowsNotSurveyed {
                probe_urls: probe_urls.len(),
            }]
        };
    }
    let pages = |failing: &dyn Fn(&RowSurvey) -> bool| -> Vec<String> {
        surveyed
            .iter()
            .filter(|(_, survey)| failing(survey))
            .map(|(redirect, _)| redirect.url.to_string())
            .collect()
    };
    let too_few = pages(&|survey| unique_keys(survey) < MIN_KEYED_ROWS);
    let keys_missing =
        pages(&|survey| survey.rows >= MIN_KEYED_ROWS && survey.keyed() * 2 < survey.rows);
    let positional = pages(&keys_are_positions);
    let nested = pages(&|survey| survey.nested);
    let covering = pages(&|survey| survey.largest_row_text_percent > MAX_ROW_TEXT_PERCENT);
    let textless = pages(&|survey| survey.rows_with_text * 2 < survey.keyed());
    let repeated: Vec<RepeatedRowKeys> = surveyed
        .iter()
        .filter_map(|(redirect, survey)| {
            let keys = repeated_keys(survey);
            (!keys.is_empty()).then(|| RepeatedRowKeys {
                url: redirect.url.to_string(),
                keys,
            })
        })
        .collect();
    let shared = shared_keys(&surveyed);
    let changing = keys_showing_price_or_availability(&surveyed);
    let mut checks = Vec::new();
    if too_few.len() * 2 > surveyed.len() {
        checks.push(FailedApprovalCheck::ListingRowsTooFew {
            surveyed: surveyed.len(),
            pages: too_few,
        });
    }
    if !keys_missing.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowKeysMissing {
            pages: keys_missing,
        });
    }
    if !repeated.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowKeysRepeated { pages: repeated });
    }
    if !positional.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowKeysPositional { pages: positional });
    }
    if !changing.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowKeysShowPriceOrState { keys: changing });
    }
    if !shared.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowKeysShared { keys: shared });
    }
    if !nested.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowsNested { pages: nested });
    }
    if !covering.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowCoversPage { pages: covering });
    }
    if !textless.is_empty() {
        checks.push(FailedApprovalCheck::ListingRowsWithoutText { pages: textless });
    }
    checks
}

fn key_counts(survey: &RowSurvey) -> HashMap<&str, usize> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for key in &survey.keys {
        *counts.entry(key.as_str()).or_default() += 1;
    }
    counts
}

/// The rows of the survey whose key no other row carries: the items the rule captures.
fn unique_keys(survey: &RowSurvey) -> usize {
    key_counts(survey)
        .values()
        .filter(|count| **count == 1)
        .count()
}

/// The first [`MAX_KEYS_NAMED`] keys more than one row of the survey carries, in page order.
fn repeated_keys(survey: &RowSurvey) -> Vec<String> {
    let counts = key_counts(survey);
    let mut named = HashSet::new();
    survey
        .keys
        .iter()
        .filter(|key| counts.get(key.as_str()).is_some_and(|count| *count > 1))
        .filter(|key| named.insert(key.as_str()))
        .take(MAX_KEYS_NAMED)
        .cloned()
        .collect()
}

/// Whether the survey's keys are the numbers 0, 1, 2 … or 1, 2, 3 … in page order, bare or
/// between a text every key shares, such as `row-1`, `row-2`: a row's position names another item
/// as soon as the shop adds or sells one.
fn keys_are_positions(survey: &RowSurvey) -> bool {
    if survey.keys.len() < MIN_POSITIONAL_KEYS {
        return false;
    }
    let (prefix, suffix) = shared_text_around_numbers(&survey.keys);
    let Ok(numbers) = survey
        .keys
        .iter()
        .map(|key| key[prefix..key.len() - suffix].parse::<u64>())
        .collect::<Result<Vec<u64>, _>>()
    else {
        return false;
    };
    numbers[0] <= 1
        && numbers
            .windows(2)
            .all(|pair| pair[1] == pair[0].saturating_add(1))
}

/// The lengths, in bytes, of the text every one of `keys` starts with and ends with, short of
/// any digit, so a number the keys share the first or last digits of stays whole: `item-10`,
/// `item-11` share `item-`, not `item-1`.
fn shared_text_around_numbers(keys: &[String]) -> (usize, usize) {
    let shared = |text: fn(&str) -> Box<dyn Iterator<Item = char> + '_>| {
        let first = &keys[0];
        let mut length = text(first)
            .take_while(|char| !char.is_ascii_digit())
            .map(char::len_utf8)
            .sum::<usize>();
        for key in &keys[1..] {
            length = text(first)
                .zip(text(key))
                .take_while(|(a, b)| a == b && !a.is_ascii_digit())
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>()
                .min(length);
        }
        length
    };
    let prefix = shared(|key| Box::new(key.chars()));
    let suffix = shared(|key| Box::new(key.chars().rev()));
    // A key that is all shared text has no number between: the parse refuses it.
    let shortest = keys.iter().map(String::len).min().unwrap_or(0);
    (
        prefix.min(shortest),
        suffix.min(shortest - prefix.min(shortest)),
    )
}

/// The first [`MAX_KEYS_NAMED`] keys of the surveyed pages that show a price or an availability,
/// such as `Rosebowl, Sheffield 1901; 430,00 € (verkauft)`: the key changes when the shop reprices
/// or sells the item, and with it the item's URL, so the item would be withdrawn and captured
/// again as another. An availability between punctuation is the shop's own marker and refuses on
/// one key; a price refuses only when at least two keys or most of them show one, since one odd
/// title among many, such as a coin's value, can read like one.
fn keys_showing_price_or_availability(surveyed: &[(&SampleRedirect, &RowSurvey)]) -> Vec<String> {
    let keys: Vec<&String> = surveyed
        .iter()
        .flat_map(|(_, survey)| &survey.keys)
        .collect();
    let with_price = keys.iter().filter(|key| shows_price(key)).count();
    let prices_refuse = with_price >= MIN_PRICED_KEYS || with_price * 2 > keys.len();
    let showing = keys
        .iter()
        .copied()
        .filter(|key| shows_availability(key) || (prices_refuse && shows_price(key)));
    let mut named: Vec<String> = Vec::new();
    for key in showing {
        if named.len() == MAX_KEYS_NAMED {
            break;
        }
        if !named.contains(key) {
            named.push(key.clone());
        }
    }
    named
}

/// Whether `key` names an amount with its currency. A coin's denomination, a one- or two-digit
/// number of a unit written out and followed within a few words by its year, such as
/// `2 Euro 2002` or `10 Euro Silber 2005`, is no price; `45 Euro` and `690 Euro` are.
fn shows_price(key: &str) -> bool {
    let denomination = regex!(
        r"(?i)(?:^|[^\d.,])\d{1,2}\s*(?:pounds?|dollars?|euros?)\b[^\d]{0,30}?\b(?:1[5-9]|20)\d{2}\b"
    );
    is_price_text(&denomination.replace_all(key, " "))
}

/// Whether `key` holds a sold, reserved or unavailable status, such as `verkauft` or `Sold`,
/// between punctuation of its own: the shop adds it when the item sells. A title that merely
/// contains such a word, such as `Sold Out Poster` or `Soldatenfigur`, names none. Nor does a word
/// the availability detector reads as on sale or limited, such as `Commander`, `Buy` or
/// `Limited`: titles carry them for other reasons, and a shop that marks its titles shows sold
/// ones among them.
fn shows_availability(key: &str) -> bool {
    key.split(|char: char| !(char.is_alphanumeric() || char.is_whitespace()))
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .any(|segment| {
            matches!(
                resolved_availability(segment),
                Some(
                    ListingAvailability::SoldOut
                        | ListingAvailability::Reserved
                        | ListingAvailability::OutOfStock
                        | ListingAvailability::Unavailable
                )
            )
        })
}

/// The first [`MAX_KEYS_NAMED`] keys of the surveyed pages that share most of their keys with
/// another listing page: a page that shows the items of another, such as an `all items` page
/// beside its categories, captures each item a second time. A key two different items happen to
/// share, such as a common title, is no such overlap.
fn shared_keys(surveyed: &[(&SampleRedirect, &RowSurvey)]) -> Vec<String> {
    let pages: Vec<(Url, HashSet<&str>)> = surveyed
        .iter()
        .map(|(redirect, survey)| {
            (
                listing_page_url(&redirect.final_url),
                survey.keys.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    let mut shared: Vec<String> = Vec::new();
    for (index, (page, keys)) in pages.iter().enumerate() {
        for (other_page, other_keys) in &pages[index + 1..] {
            if page == other_page || keys.is_empty() || other_keys.is_empty() {
                continue;
            }
            let common: Vec<&str> = keys.intersection(other_keys).copied().collect();
            if common.len() * 2 > keys.len().min(other_keys.len()) {
                let mut common: Vec<String> = common.into_iter().map(str::to_owned).collect();
                common.sort();
                for key in common {
                    if !shared.contains(&key) {
                        shared.push(key);
                    }
                }
            }
        }
    }
    shared.truncate(MAX_KEYS_NAMED);
    shared
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::classification::listing_rows::{MAX_SURVEYED_KEYS, RowKey};

    fn rule() -> ListingRows {
        ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
    }

    fn survey(keys: &[&str]) -> RowSurvey {
        RowSurvey {
            rows: keys.len(),
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            keyed_rows: Some(keys.len()),
            nested: false,
            largest_row_text_percent: 10,
            rows_with_text: keys.len(),
        }
    }

    fn page(path: &str, survey: RowSurvey) -> SampleRedirect {
        let url = Url::parse(&format!("https://antique-shop.example{path}"))
            .unwrap_or_else(|error| panic!("valid URL: {error}"));
        SampleRedirect {
            url: url.clone(),
            final_url: url,
            final_url_stored_as_non_product: false,
            describes_one_product: false,
            rows: Some(SurveyedRows {
                rule: rule(),
                survey,
            }),
            selector_match: None,
        }
    }

    fn checks(pages: &[SampleRedirect]) -> Vec<FailedApprovalCheck> {
        let probe_urls: Vec<Url> = pages.iter().map(|page| page.url.clone()).collect();
        listing_row_checks(&rule(), &probe_urls, pages)
    }

    #[test]
    fn should_pass_listing_pages_that_each_show_items_with_keys_of_their_own() {
        assert_eq!(
            checks(&[
                page(
                    "/gemaelde/",
                    survey(&["cc-m-product-11", "cc-m-product-12"])
                ),
                page(
                    "/moebel/",
                    survey(&["cc-m-product-21", "cc-m-product-22", "cc-m-product-11"])
                ),
            ]),
            Vec::new()
        );
    }

    #[test]
    fn should_refuse_a_rule_until_a_page_was_surveyed_under_it() {
        let other_rule = SampleRedirect {
            rows: Some(SurveyedRows {
                rule: ListingRows {
                    row: "li".to_owned(),
                    ..rule()
                },
                survey: survey(&["a", "b"]),
            }),
            ..page("/gemaelde/", survey(&[]))
        };
        let unsurveyed = SampleRedirect {
            rows: None,
            selector_match: None,
            ..page("/moebel/", survey(&[]))
        };

        assert_eq!(
            checks(&[other_rule, unsurveyed]),
            vec![FailedApprovalCheck::ListingRowsNotSurveyed { probe_urls: 2 }]
        );
    }

    #[test]
    fn should_refuse_a_rule_that_finds_one_row_on_most_pages() {
        assert_eq!(
            checks(&[
                page("/gemaelde/", survey(&["main-gemaelde"])),
                page("/moebel/", survey(&["main-moebel"])),
                page("/teppiche/", survey(&["cc-m-product-1", "cc-m-product-2"])),
            ]),
            vec![FailedApprovalCheck::ListingRowsTooFew {
                surveyed: 3,
                pages: vec![
                    "https://antique-shop.example/gemaelde/".to_owned(),
                    "https://antique-shop.example/moebel/".to_owned(),
                ],
            }]
        );
    }

    #[test]
    fn should_refuse_a_key_two_rows_of_a_page_carry() {
        assert_eq!(
            checks(&[page(
                "/gemaelde/",
                survey(&["Stuhl", "Lampe", "Stuhl", "Tisch"])
            )]),
            vec![FailedApprovalCheck::ListingRowKeysRepeated {
                pages: vec![RepeatedRowKeys {
                    url: "https://antique-shop.example/gemaelde/".to_owned(),
                    keys: vec!["Stuhl".to_owned()],
                }],
            }]
        );
    }

    #[rstest::rstest]
    #[case::from_one(&["1", "2", "3"])]
    #[case::from_zero(&["0", "1", "2", "3"])]
    #[case::between_shared_text(&["row-1", "row-2", "row-3"])]
    #[case::with_a_suffix(&["item0-box", "item1-box", "item2-box"])]
    fn should_refuse_keys_that_are_the_rows_positions(#[case] keys: &[&str]) {
        assert_eq!(
            checks(&[page("/gemaelde/", survey(keys))]),
            vec![FailedApprovalCheck::ListingRowKeysPositional {
                pages: vec!["https://antique-shop.example/gemaelde/".to_owned()],
            }]
        );
    }

    #[test]
    fn should_pass_item_numbers_that_merely_count_up() {
        assert_eq!(
            checks(&[page(
                "/gemaelde/",
                survey(&["10073926", "10073927", "10073928"])
            )]),
            Vec::new()
        );
        for keys in [
            ["cc-m-product-101", "cc-m-product-102", "cc-m-product-103"],
            ["item-10", "item-11", "item-12"],
        ] {
            assert_eq!(
                checks(&[page("/gemaelde/", survey(&keys))]),
                Vec::new(),
                "{keys:?}"
            );
        }
    }

    #[test]
    fn should_refuse_pages_that_show_the_same_items() {
        let keys = ["cc-m-product-17", "cc-m-product-42", "cc-m-product-93"];

        assert_eq!(
            checks(&[
                page("/alle/", survey(&keys)),
                page("/neu/", survey(&keys[..2]))
            ]),
            vec![FailedApprovalCheck::ListingRowKeysShared {
                keys: vec!["cc-m-product-17".to_owned(), "cc-m-product-42".to_owned()],
            }]
        );
    }

    #[rstest::rstest]
    #[case::price_and_sold_marker(&[
        "Rosebowl, Sheffield 1901; 430,00 € (verkauft)# 105068",
        "Glaskaraffe mit Silbermontur, ca. 1920; 680,00 €# 105080",
    ])]
    #[case::dash_amount(&[
        "Kommode Jugendstil HxBxT 86x106x51 Euro 690,-",
        "Truhe Eiche HxBxT 76x120x58 Euro 480,-",
        "Spiegel Gründerzeit",
    ])]
    #[case::one_status_between_punctuation(&[
        "Nähtisch Biedermeier -verkauft-",
        "Wand-Tisch Barock",
        "Truhe Eiche",
    ])]
    #[case::amount_in_euros(&[
        "Kommode Jugendstil 690 Euro",
        "Ansichtskarte Rostock 45 Euro",
        "Spiegel Gründerzeit",
    ])]
    fn should_refuse_keys_that_show_a_price_or_an_availability(#[case] keys: &[&str]) {
        let refused = checks(&[page("/moebel/", survey(keys))]);

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::ListingRowKeysShowPriceOrState { keys: named }]
                    if named.first().map(String::as_str) == Some(keys[0])
            ),
            "{refused:?}"
        );
    }

    /// Coins' denominations, a limited edition, a word that a status label spells and a single key
    /// among many that reads like a price leave the keys as stable as any title.
    #[test]
    fn should_pass_keys_whose_numbers_and_words_are_no_price_or_sale_status() {
        assert_eq!(
            checks(&[page(
                "/sammlung/",
                survey(&[
                    "Gedenkmünze 2 Euro 2002",
                    "Gedenkmünze 10 Euro Silber 2005",
                    "Brass Weight 4 Pounds",
                    "Uniform – Commander",
                    "Lithograph, Limited",
                    "Schild (Buy/Sell)",
                ])
            )]),
            Vec::new()
        );
    }

    #[test]
    fn should_pass_keys_whose_words_only_contain_a_status() {
        assert_eq!(
            checks(&[page(
                "/moebel/",
                survey(&[
                    "Sold Out Poster 1968",
                    "Soldatenfigur aus Zinn",
                    "cc-m-8217103481"
                ])
            )]),
            Vec::new()
        );
    }

    /// A gallery's lightbox links are rows with keys of their own, but no row shows the title or
    /// price of an item, so no product schema could read one: the rule selects pictures.
    #[test]
    fn should_refuse_a_rule_whose_rows_show_no_text() {
        let mut pictures = survey(&["/tapis-persan.jpg", "/kilim.jpg", "/tapis-chinois.jpg"]);
        pictures.rows_with_text = 1;
        let mut captioned = survey(&["/aubusson.jpg", "/verdure.jpg"]);
        captioned.rows_with_text = 1;

        assert_eq!(
            checks(&[page("/tapis/", pictures), page("/tapisseries/", captioned)]),
            vec![FailedApprovalCheck::ListingRowsWithoutText {
                pages: vec!["https://antique-shop.example/tapis/".to_owned()]
            }]
        );
    }

    #[test]
    fn should_refuse_rows_without_keys_rows_in_rows_and_a_row_that_is_the_page() {
        let mut keyless = survey(&["a", "b"]);
        keyless.rows = 5;
        keyless.rows_with_text = 5;
        let mut nested = survey(&["c", "d"]);
        nested.nested = true;
        let mut covering = survey(&["e", "f"]);
        covering.largest_row_text_percent = 80;
        let url = |path: &str| format!("https://antique-shop.example{path}");

        assert_eq!(
            checks(&[
                page("/a/", keyless),
                page("/b/", nested),
                page("/c/", covering)
            ]),
            vec![
                FailedApprovalCheck::ListingRowKeysMissing {
                    pages: vec![url("/a/")]
                },
                FailedApprovalCheck::ListingRowsNested {
                    pages: vec![url("/b/")]
                },
                FailedApprovalCheck::ListingRowCoversPage {
                    pages: vec![url("/c/")]
                },
            ]
        );
    }

    /// A page with more keyed rows than a survey keeps keys of is not judged by the kept keys: a
    /// page of 2,500 keyed rows is no page whose rows mostly lack a key.
    #[test]
    fn should_count_every_keyed_row_of_a_page_beyond_the_keys_a_survey_keeps() {
        let names: Vec<String> = (0..MAX_SURVEYED_KEYS)
            .map(|index| format!("cc-m-product-{index}"))
            .collect();
        let mut large = survey(&names.iter().map(String::as_str).collect::<Vec<_>>());
        large.rows = 2_500;
        large.keyed_rows = Some(2_500);
        large.rows_with_text = 2_500;

        assert_eq!(
            checks(&[page("/a/", large.clone()), page("/b/", large)])
                .into_iter()
                .filter(|check| matches!(
                    check,
                    FailedApprovalCheck::ListingRowKeysMissing { .. }
                        | FailedApprovalCheck::ListingRowsWithoutText { .. }
                ))
                .count(),
            0
        );
    }
}
