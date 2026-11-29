//! What a page shows in the places a product's name goes, kept only as far as a letterless
//! `title` needs it. A title without a letter is usually a catalogue number or a date that a
//! selector read instead of the name (#2880), but some products are named by digits alone: an
//! artwork called `1973`, a book called `1991`, a comic called `1602 #6` (#3159). The page tells
//! them apart: it repeats a real name in more than one of these places, which it does not do with
//! a catalogue number beside the name.

use regex::regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Most texts kept per place, so a page with hundreds of letterless image alts stays small.
const MAX_TEXTS_PER_SLOT: usize = 16;

/// Longest document `<title>` kept, in characters.
const MAX_DOCUMENT_TITLE_CHARS: usize = 300;

/// Fewest different places that must show a letterless title for it to be the product's name.
const MIN_CORROBORATING_SLOTS: usize = 2;

static HEADINGS: LazyLock<Selector> = LazyLock::new(|| selector("h1, h2"));
static META_TITLES: LazyLock<Selector> =
    LazyLock::new(|| selector(r#"meta[property="og:title"], meta[name="twitter:title"]"#));
static DOCUMENT_TITLE: LazyLock<Selector> = LazyLock::new(|| selector("head title"));
static IMAGE_ALTS: LazyLock<Selector> = LazyLock::new(|| selector("img[alt]"));

fn selector(css: &str) -> Selector {
    Selector::parse(css).unwrap_or_else(|error| panic!("static selector `{css}`: {error}"))
}

/// The letterless names a page shows in its headings (`h1`, `h2`), its `og:title` and
/// `twitter:title`, and its image alt texts, and its document `<title>`, each with whitespace
/// collapsed. Empty for a page that shows none, and for a stored page evaluated before it was kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageTitleSlots {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    meta_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    image_alts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    document_title: Option<String>,
}

impl PageTitleSlots {
    pub fn of(html: &Html) -> Self {
        let texts = |selector: &Selector, read: fn(ElementRef<'_>) -> Option<String>| {
            let mut kept = Vec::new();
            for text in html.select(selector).filter_map(read) {
                let text = collapse_whitespace(&text);
                if is_letterless_name(&text) && !kept.contains(&text) {
                    kept.push(text);
                }
                if kept.len() == MAX_TEXTS_PER_SLOT {
                    break;
                }
            }
            kept
        };
        Self {
            headings: texts(&HEADINGS, |element| Some(element.text().collect())),
            meta_titles: texts(&META_TITLES, |element| {
                element.value().attr("content").map(str::to_owned)
            }),
            image_alts: texts(&IMAGE_ALTS, |element| {
                element.value().attr("alt").map(str::to_owned)
            }),
            document_title: html
                .select(&DOCUMENT_TITLE)
                .next()
                .map(|element| collapse_whitespace(&element.text().collect::<String>()))
                .filter(|title| !title.is_empty())
                .map(|title| title.chars().take(MAX_DOCUMENT_TITLE_CHARS).collect()),
        }
    }

    /// Whether the page names its product `title`, a letterless name with a digit: at least two
    /// of its headings, its `og:title` or `twitter:title`, its image alt texts and its document
    /// `<title>` show it. The document title may add the shop's name or the author after a
    /// separator (`1991 | Antiquariat`, `11/01/2001.- Chomsky.`). The place the title rule reads
    /// counts as one, so the page must repeat the name in another. A title of symbols alone, such
    /// as `✅`, names no product.
    pub fn name_the_product(&self, title: &str) -> bool {
        let title = collapse_whitespace(title);
        if !is_letterless_name(&title) {
            return false;
        }
        let shows = |texts: &[String]| texts.contains(&title);
        let corroborating = [
            shows(&self.headings),
            shows(&self.meta_titles),
            shows(&self.image_alts),
            self.document_title
                .as_deref()
                .is_some_and(|document_title| document_title_shows(document_title, &title)),
        ]
        .into_iter()
        .filter(|shown| *shown)
        .count();
        corroborating >= MIN_CORROBORATING_SLOTS
    }
}

/// A name without a letter in any script and with a digit: what a letterless product name is.
fn is_letterless_name(text: &str) -> bool {
    text.chars().any(|character| character.is_ascii_digit())
        && !text.chars().any(char::is_alphabetic)
}

/// Whether a document title is `name`, or starts or ends with it beside a separator rather than
/// inside a longer number (`1991 | Shop`, `Shop – 1991`, but not `19910 | Shop`).
fn document_title_shows(document_title: &str, name: &str) -> bool {
    let separated = |rest: &str, at_start: bool| {
        let next = if at_start {
            rest.chars().next()
        } else {
            rest.chars().next_back()
        };
        next.is_none_or(|character| !character.is_alphanumeric() && !"#/.,".contains(character))
            || (at_start && regex!(r"^[.,]\s*-").is_match(rest))
    };
    document_title
        .strip_prefix(name)
        .is_some_and(|rest| separated(rest, true))
        || document_title
            .strip_suffix(name)
            .is_some_and(|rest| separated(rest, false))
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(body: &str) -> PageTitleSlots {
        PageTitleSlots::of(&Html::parse_document(body))
    }

    /// The pages of #3159: each repeats its letterless name in a second place.
    #[rstest::rstest]
    #[case::heading_and_image_alt("<h1>1973</h1><img src='/a.jpg' alt='1973'>", "1973")]
    #[case::second_level_heading_alt_and_document_title(
        "<head><title>1991 | Antiquariat</title></head><h2>1991</h2><img alt='1991'>",
        "1991"
    )]
    #[case::heading_og_title_and_alt(
        "<head><meta property='og:title' content='# 16'></head><h1> #  16 </h1><img alt='# 16'>",
        "# 16"
    )]
    #[case::series_number(
        "<head><meta name='twitter:title' content='1602 #6'></head><h1>1602 #6</h1>",
        "1602 #6"
    )]
    #[case::document_title_with_author(
        "<head><title>11/01/2001.- Chomsky, Noam.</title></head><h1>11/01/2001</h1>",
        "11/01/2001"
    )]
    #[case::document_title_after_the_shop(
        "<head><title>La Clandestina – 300</title></head><h1>300</h1>",
        "300"
    )]
    fn should_take_a_letterless_name_the_page_repeats_for_the_product(
        #[case] body: &str,
        #[case] title: &str,
    ) {
        assert!(slots(body).name_the_product(title), "{body}");
    }

    /// The #2880 pages read a catalogue number or a date beside the name; a single place, a
    /// longer number in the document title or a title of symbols alone proves nothing.
    #[rstest::rstest]
    #[case::catalogue_number_beside_the_name(
        "<head><title>Biedermeier Kommode | Galerie</title></head><h1>Biedermeier Kommode</h1><span class='sku'>10-7820</span>",
        "10-7820"
    )]
    #[case::one_place_only("<h1>2023/11</h1><img alt='Kommode'>", "2023/11")]
    #[case::longer_number_in_the_document_title(
        "<head><title>19910 | Shop</title></head><h1>1991</h1>",
        "1991"
    )]
    #[case::number_inside_the_document_title(
        "<head><title>Catalogue 1991/2 | Shop</title></head><h1>1991</h1>",
        "1991"
    )]
    #[case::symbols_alone("<h1>✅</h1><img alt='✅'>", "✅")]
    #[case::a_title_with_letters("<h1>Chair 1830</h1><img alt='Chair 1830'>", "Chair 1830")]
    fn should_not_take_an_uncorroborated_letterless_title_for_the_product(
        #[case] body: &str,
        #[case] title: &str,
    ) {
        assert!(!slots(body).name_the_product(title), "{body}");
    }

    #[test]
    fn should_keep_only_letterless_names_and_read_a_stored_page_without_them() {
        let kept = slots(
            "<head><title>Shop</title></head><h1>Chair</h1><h2>1830</h2><img alt='Chair'><img alt='1830'>",
        );

        assert_eq!(
            serde_json::to_value(&kept).unwrap(),
            serde_json::json!({
                "headings": ["1830"],
                "image_alts": ["1830"],
                "document_title": "Shop"
            })
        );
        assert_eq!(
            serde_json::from_value::<PageTitleSlots>(serde_json::json!({})).unwrap(),
            PageTitleSlots::default()
        );
    }
}
