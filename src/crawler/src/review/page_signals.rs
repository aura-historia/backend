//! What a review page shows that a candidate schema should capture: a price, as an amount with its
//! currency or a whole amount with a dash in place of the cents in a price element, or as a price
//! above zero the offers of the page's own JSON-LD item
//! state and its content shows, a block of prose in a description element, and an availability: a
//! status label, a cart or enquiry action, or a text-less sold marker. They are conservative heuristics over the
//! page's own content, so a shop that shows neither never needs the rule; the approval guard
//! (`docs/crawler/extraction-and-review.md`) compares them with the rules of the candidate. Across
//! the review pages they also tell whether the shop shows a product photo at all
//! ([`mark_own_images`]).

use crate::review::field_candidates::class_marks_sold_status;
use crate::review::model::{PageSignals, SchemaPageReference};
use crate::review::product_markup::json_ld_scripts;
use crate::scraper::availability_text::resolved_availability;
use crate::scraper::css_selector::rule::{JsonLdOfferProperty, json_ld_offer_value};
use crate::scraper::plausibility::{PageTitleSlots, is_price_text};
use crate::scraper::scraper_service::image_validation::is_small_image;
use regex::Regex;
use scraper::{ElementRef, Html, Selector, node::Element};
use std::collections::HashSet;
use std::sync::LazyLock;

/// A number as a page writes it, its thousands grouped by an apostrophe, a dot, a comma or a
/// space, or not at all; decimals are a separate match.
static SHOWN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{1,3}(?:[’'., \u{a0}\u{202f}]\d{3})+|\d+")
        .unwrap_or_else(|error| panic!("{error}"))
});

/// The fewest words and characters a description element holds to count as a block of prose, so a
/// label or a heading in a `description` class does not.
const MIN_DESCRIPTION_WORDS: usize = 8;
const MIN_DESCRIPTION_CHARS: usize = 50;

/// Elements outside the page's own content: site chrome, other products' teasers and carts.
const CHROME_TAGS: [&str; 7] = [
    "nav", "header", "footer", "aside", "script", "style", "noscript",
];
const OTHER_CONTENT_WORDS: [&str; 9] = [
    "related",
    "similar",
    "recommend",
    "upsell",
    "cross-sell",
    "carousel",
    "cart",
    "basket",
    "minicart",
];

/// The signals of the parsed page `html`, which the matrix refers to as `page_reference`.
pub(crate) fn page_signals(
    page_reference: SchemaPageReference,
    url: &str,
    html: &Html,
) -> PageSignals {
    let shown = ShownContent::of(html);
    PageSignals {
        page_reference,
        url: url.to_owned(),
        shows_price_text: shown.price_text,
        shows_description_block: shown.description_block,
        shows_availability: shows_availability(html),
        titles: PageTitleSlots::of(html),
        shows_own_image: true,
    }
}

/// An image file a page's markup names anywhere, in an attribute, a lazy-loading `data-*`
/// attribute, a style or a script such as its JSON-LD, by its path without scheme and host.
static IMAGE_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:(?:https?:)?//[a-z0-9.-]+)?([a-z0-9_./%~+-]*\.(?:jpe?g|png|gif|webp|avif))\b",
    )
    .unwrap_or_else(|error| panic!("{error}"))
});

/// The image files `raw_html`, parsed as `html`, names ([`IMAGE_REFERENCE`]), JSON-escaped
/// slashes included, but for an `<img>` whose declared `width` and `height` show an image too small
/// for capture to keep, such as a loading spinner a search form shows on some pages.
pub(crate) fn image_references(raw_html: &str, html: &Html) -> HashSet<String> {
    let mut references = image_paths(&raw_html.replace("\\/", "/"));
    for small in html
        .select(&SIZED_IMAGES)
        .filter(|image| declares_small_size(*image))
        .filter_map(|image| image.value().attr("src"))
        .flat_map(image_paths)
    {
        references.remove(&small);
    }
    references
}

static SIZED_IMAGES: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("img[src][width][height]").unwrap_or_else(|error| panic!("{error}"))
});

fn image_paths(text: &str) -> HashSet<String> {
    IMAGE_REFERENCE
        .captures_iter(text)
        .map(|captures| captures[1].to_owned())
        .collect()
}

fn declares_small_size(image: ElementRef<'_>) -> bool {
    let pixels = |name: &str| image.value().attr(name)?.trim().parse::<usize>().ok();
    matches!((pixels("width"), pixels("height")), (Some(width), Some(height)) if is_small_image(width, height))
}

/// Marks each page that names an image file not every other review page names, by
/// `references`, the [`image_references`] of each page in `signals` order. A shop's logo, icons
/// and the placeholder it shows for a product without photos are named on every page, while a
/// product photo, a lazy-loaded gallery image or another product's teaser differs per page; so
/// when no page names an image of its own, the shop shows no product photo and an `images` rule
/// has nothing to capture. A single page proves nothing and stays marked as showing one.
pub(crate) fn mark_own_images(signals: &mut [PageSignals], references: &[HashSet<String>]) {
    if references.len() < 2 {
        return;
    }
    for (index, page) in signals.iter_mut().enumerate() {
        page.shows_own_image = references[index].iter().any(|reference| {
            references
                .iter()
                .enumerate()
                .any(|(other, names)| other != index && !names.contains(reference))
        });
    }
}

/// Whether a page's own content shows a price and a description block, as [`page_signals`]
/// reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ShownContent {
    pub(crate) price_text: bool,
    pub(crate) description_block: bool,
}

impl ShownContent {
    pub(crate) fn of(html: &Html) -> Self {
        let mut shown = Self::default();
        for element in html
            .root_element()
            .descendants()
            .filter_map(ElementRef::wrap)
        {
            if (shown.price_text && shown.description_block) || !is_page_content(element) {
                continue;
            }
            shown.price_text |= is_price_element(element) && holds_price_text(element);
            shown.description_block |= is_description_element(element) && holds_prose(element);
        }
        shown.price_text = shown.price_text || offers_a_shown_price(html);
        shown
    }
}

/// Lists of other products, whose labels say nothing about this one: a class, id or `itemprop`
/// containing one of these words marks one, as for the price and description signals. Unlike
/// those, a page's own cart form counts: its button is the state of a listing for sale.
const OTHER_PRODUCTS_WORDS: [&str; 8] = [
    "related",
    "similar",
    "recommend",
    "upsell",
    "cross-sell",
    "carousel",
    "minicart",
    "mini-cart",
];

/// Site regions where a shop without `<nav>` links its "Available" and "Sold" sections or
/// explains its markers. A name marks one when its first word is one of these, or follows a
/// [region qualifier](REGION_QUALIFIERS), such as `menu`, `site-footer` or `main-navigation`,
/// but not a listing's own `card-footer` or `product-sidebar`.
const SITE_REGION_WORDS: [&str; 12] = [
    "menu",
    "nav",
    "navbar",
    "navigation",
    "breadcrumb",
    "breadcrumbs",
    "crumbs",
    "legend",
    "footer",
    "sidebar",
    "filter",
    "filters",
];

/// Words that name the site's own region before a [region word](SITE_REGION_WORDS).
const REGION_QUALIFIERS: [&str; 12] = [
    "site",
    "page",
    "main",
    "global",
    "primary",
    "secondary",
    "top",
    "mobile",
    "left",
    "right",
    "header",
    "widget",
];

/// Words of a class, id or `itemprop` that name an element, or one of its nearest ancestors, for
/// the listing's status, the price slot that reads "Sold" in place of an amount, or the action
/// that buys or enquires about it.
const STATUS_OR_ACTION_WORDS: [&str; 15] = [
    "stock", "availab", "status", "sold", "verkauf", "badge", "label", "price", "cart", "basket",
    "buy", "enquir", "inquir", "checkout", "purchase",
];

/// How many ancestors of a label may name it for a status or an action, as a status line's
/// container or a buy block's wrapper does.
const NAMING_ANCESTORS: usize = 3;

/// The most characters a status label or action holds, so a sentence that mentions a status does
/// not count.
const MAX_AVAILABILITY_LABEL_CHARS: usize = 60;

/// Whether an element of the page's own content shows an availability a `state` rule reads: a
/// short text the ProductListing normalization resolves as a whole, such as "Sold", "In stock",
/// "Add to cart" or "Enquire", on an action (a button, a submit input's value or a
/// `role="button"` element) or an element named for a status or an action; or a text-less
/// element whose class names a sold status, such as `div.wert.verkauft`. As conservative as the
/// price and description signals, it ignores a link in a menu, a breadcrumb or a legend that
/// merely reads "Sold", a login or search button, and a sentence.
fn shows_availability(html: &Html) -> bool {
    html.root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|element| is_listing_content(*element))
        .any(|element| match short_text(element) {
            Some(text) if text.is_empty() => {
                submit_value(element).is_some_and(|value| resolved_availability(value).is_some())
                    || class_marks_sold_status(element)
            }
            Some(text) => {
                (is_action(element) || is_named_for_status(element))
                    && resolved_availability(&text).is_some()
            }
            None => false,
        })
}

/// Whether `element` is part of the page's own content: neither it nor an ancestor is a chrome
/// tag, a list of other products or a site region. The `<body>` and `<html>` are left out, since
/// themes put their layout on them, such as `right-sidebar` or `menu-text-align-center`.
fn is_listing_content(element: ElementRef<'_>) -> bool {
    std::iter::once(element)
        .chain(element.ancestors().filter_map(ElementRef::wrap))
        .filter(|candidate| !matches!(candidate.value().name(), "body" | "html"))
        .all(|candidate| {
            let value = candidate.value();
            !CHROME_TAGS.contains(&value.name())
                && !names_of_element(value).any(|name| {
                    OTHER_PRODUCTS_WORDS.iter().any(|word| name.contains(word))
                        || names_site_region(&name)
                })
        })
}

/// Whether a lowercase class, id or `itemprop` names a [site region](SITE_REGION_WORDS).
fn names_site_region(name: &str) -> bool {
    let words: Vec<&str> = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().enumerate().any(|(index, word)| {
        SITE_REGION_WORDS.contains(word)
            && (index == 0 || REGION_QUALIFIERS.contains(&words[index - 1]))
    })
}

/// Whether `element` is an action: a button, a `role="button"` element, or a link styled as one,
/// such as `a.btn`.
fn is_action(element: ElementRef<'_>) -> bool {
    let value = element.value();
    value.name() == "button"
        || value.attr("role") == Some("button")
        || (value.name() == "a"
            && value.classes().any(|class| {
                let class = class.to_lowercase();
                class == "btn" || class == "button"
            }))
}

fn is_named_for_status(element: ElementRef<'_>) -> bool {
    std::iter::once(element)
        .chain(element.ancestors().filter_map(ElementRef::wrap))
        .take(1 + NAMING_ANCESTORS)
        .any(|candidate| {
            names_of_element(candidate.value()).any(|name| {
                STATUS_OR_ACTION_WORDS
                    .iter()
                    .any(|word| name.contains(word))
            })
        })
}

/// The lowercase classes, `id` and `itemprop` of `element`.
fn names_of_element(element: &Element) -> impl Iterator<Item = String> + '_ {
    element
        .classes()
        .chain(attribute_names(element))
        .map(str::to_lowercase)
}

/// The element's text with its whitespace collapsed, `None` once it holds more than a label does.
fn short_text(element: ElementRef<'_>) -> Option<String> {
    let mut text = String::new();
    for part in element.text() {
        for word in part.split_whitespace() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
            if text.chars().count() > MAX_AVAILABILITY_LABEL_CHARS {
                return None;
            }
        }
    }
    Some(text)
}

fn submit_value<'a>(element: ElementRef<'a>) -> Option<&'a str> {
    let value = element.value();
    (value.name() == "input" && value.attr("type") == Some("submit"))
        .then(|| value.attr("value"))
        .flatten()
}

/// Whether the offers of the item a JSON-LD script of the page is about state a price above zero,
/// as a `json_ld_offer` price rule would read it, whose amount the page's own content shows too: a
/// theme that shows the price in no element named for it, such as in a product attribute row,
/// still shows a price. A price only the structured data holds, as a price-on-request shop that
/// hides it from visitors publishes it, is no price the page shows, and offers of other products
/// the page lists are not followed.
fn offers_a_shown_price(html: &Html) -> bool {
    let offered: Vec<String> = json_ld_scripts(html)
        .filter_map(|json| json_ld_offer_value(&json, JsonLdOfferProperty::Price))
        .flat_map(|price| {
            // An `AggregateOffer` range (`1000.00 - 1500.00 EUR`) offers both of its bounds.
            price
                .split(" - ")
                .filter_map(whole_amount)
                .collect::<Vec<_>>()
        })
        .collect();
    !offered.is_empty() && shows_one_of_amounts(html, &offered)
}

fn shows_one_of_amounts(html: &Html, amounts: &[String]) -> bool {
    let shown = content_text(html);
    SHOWN_NUMBER
        .find_iter(&shown)
        .map(|number| digits_of(number.as_str()))
        .any(|number| amounts.contains(&number))
}

/// The whole units of a JSON-LD price, as digits: those before the dot of a schema.org decimal
/// such as `7900`, `5600.00`, `5600.00 CHF` or `12.3450`, or before the dot or comma that one or
/// two decimals follow in a dealer's grouped amount, such as `1,250.00` or `1.250,00`.
fn whole_amount(price: &str) -> Option<String> {
    let number = price.split_whitespace().next()?;
    let is_decimal =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let whole = match number.rsplit_once(['.', ',']) {
        Some((whole, decimals))
            if is_decimal(decimals)
                && (decimals.len() <= 2 || (number.contains('.') && is_decimal(whole))) =>
        {
            whole
        }
        _ => number,
    };
    Some(digits_of(whole)).filter(|digits| !digits.is_empty())
}

fn digits_of(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// The text of the page's own content, without site chrome, carts and lists of other products.
fn content_text(html: &Html) -> String {
    html.root_element()
        .descendants()
        .filter(|node| {
            node.value().is_text()
                && node
                    .parent()
                    .and_then(ElementRef::wrap)
                    .is_some_and(is_page_content)
        })
        .filter_map(|node| node.value().as_text().map(|text| text.to_string()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `element` is part of the page's own content: none of its ancestors, itself included,
/// is site chrome, a cart, or a list of other products.
fn is_page_content(element: ElementRef<'_>) -> bool {
    std::iter::once(element)
        .chain(element.ancestors().filter_map(ElementRef::wrap))
        .all(|candidate| {
            let value = candidate.value();
            !CHROME_TAGS.contains(&value.name()) && !names_other_content(value)
        })
}

/// Whether `element` is a cart, a list of other products or similar content that is not the
/// page's own. A class counts with its BEM modifier, since a modifier may name such content
/// (`products--related`, `grid--upsell`).
fn names_other_content(element: &Element) -> bool {
    element
        .classes()
        .chain(attribute_names(element))
        .any(|name| {
            let name = name.to_lowercase();
            OTHER_CONTENT_WORDS.iter().any(|word| name.contains(word))
        })
}

/// Whether the class, id or `itemprop` of `element` names `word`. A class names the element by its
/// block, without a BEM modifier (`block--modifier`): the modifier tells the block's state or
/// layout, so an Ecwid product's whole details container (`product-details--zero-price`,
/// `product-details--description-side`) is neither a price nor a description element, whose text
/// would show every number and word of the page.
fn is_named(element: ElementRef<'_>, word: &str) -> bool {
    let value = element.value();
    value
        .classes()
        .map(|class| class.split_once("--").map_or(class, |(block, _)| block))
        .chain(attribute_names(value))
        .any(|name| name.to_lowercase().contains(word))
}

/// The `id` and `itemprop` of `element`, which name it as a class does.
fn attribute_names(element: &Element) -> impl Iterator<Item = &str> {
    ["id", "itemprop"]
        .into_iter()
        .filter_map(|name| element.attr(name))
}

fn is_price_element(element: ElementRef<'_>) -> bool {
    is_named(element, "price")
}

fn holds_price_text(element: ElementRef<'_>) -> bool {
    let content = element.value().attr("content").unwrap_or_default();
    [content.to_owned(), collapsed_text(element)]
        .iter()
        .any(|text| is_price_text(text) && !has_only_zero_digits(text))
}

fn has_only_zero_digits(text: &str) -> bool {
    let mut digits = text.chars().filter(char::is_ascii_digit).peekable();
    digits.peek().is_some() && digits.all(|digit| digit == '0')
}

fn is_description_element(element: ElementRef<'_>) -> bool {
    is_named(element, "description")
}

fn holds_prose(element: ElementRef<'_>) -> bool {
    let text = collapsed_text(element);
    text.chars().count() >= MIN_DESCRIPTION_CHARS
        && text.split_whitespace().count() >= MIN_DESCRIPTION_WORDS
}

fn collapsed_text(element: ElementRef<'_>) -> String {
    element
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals_of(body: &str) -> (bool, bool) {
        let html = Html::parse_document(&format!("<html><body>{body}</body></html>"));
        let signals = page_signals(
            SchemaPageReference::Input { page_index: 0 },
            "https://shop.example/item",
            &html,
        );
        (signals.shows_price_text, signals.shows_description_block)
    }

    #[rstest::rstest]
    #[case("7900", Some("7900"))]
    #[case("5600.00 CHF", Some("5600"))]
    #[case("12.3450", Some("12"))]
    #[case("1,250.00 USD", Some("1250"))]
    #[case("1.250,00 EUR", Some("1250"))]
    #[case("1,250", Some("1250"))]
    #[case("1.250.000", Some("1250000"))]
    #[case("CHF", None)]
    fn should_read_the_whole_units_of_a_json_ld_price(
        #[case] price: &str,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(whole_amount(price).as_deref(), expected, "{price}");
    }

    #[test]
    fn should_name_each_image_file_by_its_path_but_a_small_declared_image() {
        let raw_html = r#"<img src="https://shop.example/a/logo.png"><img data-src="/a/photo-1.JPG?v=2"><script>{"image":"https:\/\/cdn.example\/b\/photo-2.webp"}</script><div style="background:url(//cdn.example/c.gif)"></div><a href="/page.html">x</a><img src="/skin/images/loading.gif" width="20" height="20"><img src="/a/photo-3.jpg" width="800" height="600">"#;
        let references = image_references(raw_html, &Html::parse_document(raw_html));

        assert_eq!(
            references,
            HashSet::from(
                [
                    "/a/logo.png",
                    "/a/photo-1.JPG",
                    "/b/photo-2.webp",
                    "/c.gif",
                    "/a/photo-3.jpg"
                ]
                .map(str::to_owned)
            )
        );
    }

    #[rstest::rstest]
    #[case::only_shared_images(
        vec![vec!["/logo.png", "/placeholder.jpg"], vec!["/logo.png", "/placeholder.jpg"]],
        &[false, false]
    )]
    #[case::one_page_with_a_photo(
        vec![vec!["/logo.png", "/chair.jpg"], vec!["/logo.png"]],
        &[true, false]
    )]
    #[case::a_single_page(vec![vec!["/logo.png"]], &[true])]
    fn should_mark_a_page_that_names_an_image_of_its_own(
        #[case] pages: Vec<Vec<&str>>,
        #[case] expected: &[bool],
    ) {
        let references: Vec<HashSet<String>> = pages
            .iter()
            .map(|names| names.iter().map(|name| (*name).to_owned()).collect())
            .collect();
        let mut signals: Vec<PageSignals> = (0..pages.len())
            .map(|page_index| {
                page_signals(
                    SchemaPageReference::Input { page_index },
                    "https://shop.example/item",
                    &Html::parse_document("<html></html>"),
                )
            })
            .collect();

        mark_own_images(&mut signals, &references);

        assert_eq!(
            signals
                .iter()
                .map(|page| page.shows_own_image)
                .collect::<Vec<_>>(),
            expected
        );
    }

    const PROSE: &str = "A Georgian oak chest of drawers with original brass handles, restored in 2019 and in very good condition.";

    #[test]
    fn should_see_a_price_and_a_description_in_the_pages_own_content() {
        assert_eq!(
            signals_of(&format!(
                "<h1>Chest</h1><span class=\"product-price\">Price £113</span><div class=\"product-description\"><p>{PROSE}</p></div>"
            )),
            (true, true)
        );
        assert_eq!(
            signals_of(&format!(
                "<span itemprop=\"price\" content=\"EUR 75\"></span><div itemprop=\"description\">{PROSE}</div>"
            )),
            (true, true)
        );
    }

    /// A status label beside the amount keeps a `state` value from being price text, but a price
    /// element that says "Sold for £500" still shows a price the candidate should capture.
    #[test]
    fn should_see_a_price_beside_a_status_label() {
        assert_eq!(
            signals_of("<span class=\"price\">Sold for £500</span>"),
            (true, false)
        );
    }

    /// A whole amount with a dash in place of the cents shows a price without a currency marker,
    /// as the shops that print it show it; a zero amount does not.
    #[rstest::rstest]
    #[case("195,-", true)]
    #[case("1.250,– EUR", true)]
    #[case("0,-", false)]
    fn should_see_a_whole_amount_with_a_dash_in_place_of_the_cents(
        #[case] amount: &str,
        #[case] shows_price: bool,
    ) {
        assert_eq!(
            signals_of(&format!("<span class=\"price\">{amount}</span>")),
            (shows_price, false),
            "{amount}"
        );
    }

    /// A theme that shows the price in no element named for it, as a Divi poster shop does in a
    /// product attribute row, still shows a price when its own JSON-LD item offers one above zero
    /// and its content shows the amount, in whatever grouping; a zero price, as templates publish
    /// for sold or price-on-request items, and another product's offer in a list do not.
    #[test]
    fn should_see_a_price_the_page_s_own_json_ld_offers_and_shows() {
        let shown = |json: &str, content: &str| {
            format!(r#"<h1>Poster</h1>{content}<script type="application/ld+json">{json}</script>"#)
        };
        let row = "<table><tr><td>Angebotspreis</td><td><p>7900</p></td></tr></table>";

        assert_eq!(
            signals_of(&shown(
                r#"{"@type":"Product","offers":{"@type":"Offer","price":7900,"priceCurrency":"CHF"}}"#,
                row
            )),
            (true, false)
        );
        assert_eq!(
            signals_of(&shown(
                r#"{"@graph":[{"@type":"WebPage"},{"@type":"Product","offers":[{"price":"5600.00"}]}]}"#,
                "<p>Preis: 5.600,00 €</p>"
            )),
            (true, false)
        );
        assert_eq!(
            signals_of(&shown(
                r#"{"@type":"Product","offers":{"price":"7900"}}"#,
                "<p>CHF 7'900.–</p>"
            )),
            (true, false)
        );
        assert_eq!(
            signals_of(&shown(
                r#"{"@type":"Product","offers":{"price":"0","priceCurrency":"CHF"}}"#,
                row
            )),
            (false, false)
        );
        assert_eq!(
            signals_of(&shown(
                r#"{"@type":"ItemList","itemListElement":[{"@type":"Product","offers":{"price":7900}}]}"#,
                row
            )),
            (false, false)
        );
        assert_eq!(signals_of(&shown("not json", row)), (false, false));
    }

    /// An Ecwid product page (antiquites-deauville.fr, #3220), trimmed: the details container's
    /// modifiers name a price and a description, and its text holds the page's every number.
    fn ecwid_product(price_row_modifier: &str, shown_price: &str, description: &str) -> String {
        format!(
            r#"<div class="product-details product-details--layout-sidebar-right product-details--description-side product-details--small-images product-details--{price_row_modifier}"><div class="details-gallery__picture-counter">+3 +2</div><h1 class="product-details__product-title ec-header-h3">Bureau en chêne</h1><div class="product-details-module product-details__product-price-row product-details__product-price-row--{price_row_modifier}"><div class="product-details-module__content" itemprop="offers" itemscope=""><div class="product-details__product-price ec-price-item" itemprop="price" content="0"><meta itemprop="priceCurrency" content="EUR"><span class="details-product-price__value ec-price-item notranslate">{shown_price}</span></div></div></div><div class="product-details-module__title">Détails du produit</div>{description}<div class="product-details__product-sku">Dimensions : 120 x 65 cm, vers 1900</div></div><script type="application/ld+json">{{"@type":"Product","offers":{{"@type":"Offer","priceCurrency":"EUR","price":"0.0","availability":"http://schema.org/InStock"}}}}</script>"#
        )
    }

    /// The shop shows the placeholder `€0.00` on every product: neither its details container nor
    /// its price row shows a price, and the container's layout modifier is no description.
    #[test]
    fn should_see_no_price_when_an_ecwid_page_shows_the_zero_placeholder() {
        assert_eq!(
            signals_of(&ecwid_product("zero-price", "&euro;0.00", "")),
            (false, false)
        );
    }

    /// The same theme still shows a real price in its price row, and a description in its own
    /// element: one page with a price among placeholder pages keeps the price check there.
    #[test]
    fn should_see_a_price_and_a_description_when_an_ecwid_page_shows_them() {
        let description = format!(
            r#"<div class="product-details__product-description" itemprop="description">{PROSE}</div>"#
        );

        assert_eq!(
            signals_of(&ecwid_product("on-sale", "&euro;4,500.00", &description)),
            (true, true)
        );
    }

    /// A modifier on a block that is itself a price element, as `price--sale`, still names one.
    #[test]
    fn should_see_a_price_in_a_modified_price_block() {
        assert_eq!(
            signals_of("<span class=\"price price--sale\">€ 450</span>"),
            (true, false)
        );
    }

    #[test]
    fn should_see_a_price_range_when_a_price_element_or_the_json_ld_offers_one() {
        assert_eq!(
            signals_of("<span class=\"price\">€ 1.000 – 1.500</span>"),
            (true, false)
        );
        assert_eq!(
            signals_of("<span class=\"price\">1.000 bis 1.500 €</span>"),
            (true, false)
        );
        assert_eq!(
            signals_of(
                r#"<h1>Mirror</h1><p>ab 1.500 €</p><script type="application/ld+json">{"@type":"Product","offers":{"@type":"AggregateOffer","lowPrice":"1000.00","highPrice":"1500.00","priceCurrency":"EUR"}}</script>"#
            ),
            (true, false)
        );
    }

    /// A price-on-request shop that publishes the price in its JSON-LD but shows visitors none, or
    /// shows the amount only in site chrome, shows no price the candidate must capture.
    #[test]
    fn should_not_see_a_price_only_the_structured_data_holds() {
        let page = |content: &str| {
            format!(
                r#"<h1>Dragon andirons</h1>{content}<script type="application/ld+json">{{"@type":"Product","offers":{{"price":"850"}}}}</script>"#
            )
        };

        assert_eq!(
            signals_of(&page(
                "<p>Precio a consultar en el telefono: 952 802 162</p>"
            )),
            (false, false)
        );
        assert_eq!(
            signals_of(&page("<footer>Free shipping above 850 EUR</footer>")),
            (false, false)
        );
    }

    #[test]
    fn should_see_neither_on_a_page_that_shows_neither() {
        assert_eq!(
            signals_of(
                "<h1>Chest</h1><span class=\"price\">Price on application</span><div class=\"description\">Sold</div>"
            ),
            (false, false)
        );
        assert_eq!(
            signals_of("<span class=\"price\">£0.00</span>"),
            (false, false)
        );
    }

    /// A modifier may name other products' content, as `products--related` does.
    #[test]
    fn should_ignore_other_products_named_by_a_modifier() {
        assert_eq!(
            signals_of(&format!(
                "<section class=\"products products--related\"><span class=\"price\">£20</span>\
                 <div class=\"description\">{PROSE}</div></section>"
            )),
            (false, false)
        );
    }

    #[test]
    fn should_ignore_chrome_carts_and_other_products() {
        assert_eq!(
            signals_of(&format!(
                "<header><span class=\"price\">£5</span></header>\
                 <div class=\"mini-cart\"><span class=\"price\">£10</span></div>\
                 <div class=\"related-products\"><span class=\"price\">£20</span>\
                 <div class=\"description\">{PROSE}</div></div>\
                 <footer><div class=\"description\">{PROSE}</div></footer>"
            )),
            (false, false)
        );
    }

    fn shows_availability_in(body: &str) -> bool {
        let html = Html::parse_document(&format!("<html><body>{body}</body></html>"));
        page_signals(
            SchemaPageReference::Input { page_index: 0 },
            "https://shop.example/item",
            &html,
        )
        .shows_availability
    }

    /// An enquiry or cart action, a status label, a submit button's value and a text-less sold
    /// marker each show an availability, the page's own cart form included.
    #[rstest::rstest]
    #[case(r#"<div class="enquire"><div class="button"><a href="javascript:void(0)" role="button">Enquire</a></div></div>"#)]
    #[case(r#"<form class="cart"><button type="submit">Add to cart</button></form>"#)]
    #[case(r#"<p class="stock">1 in stock</p>"#)]
    #[case(r#"<input type="submit" value="In den Warenkorb">"#)]
    #[case(r#"<div class="wert verkauft"></div>"#)]
    #[case(r#"<body class="right-sidebar"><form class="cart"><button class="single_add_to_cart_button">Add to cart</button></form></body>"#)]
    #[case(
        r#"<body class="ast-right-sidebar"><p class="stock out-of-stock">Out of stock</p></body>"#
    )]
    #[case(r#"<body class="fusion-body menu-text-align-center"><p class="stock">Out of stock</p></body>"#)]
    #[case(r#"<div class="card-footer"><button>Add to cart</button></div>"#)]
    #[case(r#"<div class="product-sidebar"><div class="product-buybox"><button>Add to cart</button></div></div>"#)]
    #[case(r#"<div class="price">SOLD</div>"#)]
    #[case(r#"<span class="label label-danger">Sold</span>"#)]
    #[case(r#"<a class="btn btn-primary" href="/contact?item=12">Enquire</a>"#)]
    fn should_see_an_availability_the_listing_shows(#[case] body: &str) {
        assert!(shows_availability_in(body), "{body}");
    }

    /// Login, search and contact buttons, a sentence that mentions a status, and labels in site
    /// chrome or on other products show none.
    #[rstest::rstest]
    #[case(r#"<input type="submit" name="Submit" value="Anmelden"><button>Search</button><a>Contact us</a>"#)]
    #[case(r#"<p>This chair was sold to a private collection in Paris in 1923, and returned to the market later.</p>"#)]
    #[case(r#"<header><a>Sold</a></header><nav><button>Add to cart</button></nav>"#)]
    #[case(r#"<div class="related-products"><span>Sold</span></div><div class="mini-cart"><button>Buy now</button></div>"#)]
    #[case(
        r#"<div class="menu"><a href="/available">Available</a> | <a href="/sold">Sold</a></div>"#
    )]
    #[case(r#"<div class="breadcrumbs"><a href="/">Home</a> › <a href="/sold">Sold</a></div>"#)]
    #[case(r#"<div class="site-footer"><button>Bestellen</button></div>"#)]
    #[case(r#"<img src="/static/image-unavailable.png">"#)]
    #[case(r#"<ul class="legend"><li>Sold</li><li>Reserved</li></ul>"#)]
    #[case(r#"<div><span>Sold</span></div>"#)]
    #[case(r#"<div class="main-menu"><a class="btn" href="/sold">Sold</a></div>"#)]
    #[case(r#"<div id="sidebar"><span class="status">Sold</span></div>"#)]
    fn should_not_see_an_availability_the_listing_does_not_show(#[case] body: &str) {
        assert!(!shows_availability_in(body), "{body}");
    }
}
