//! The CSS selector that tells a shop's product pages from the other pages its URL pattern takes,
//! for a shop whose product, category and information pages share one URL shape and whose product
//! pages carry no product markup, such as a WordPress site whose items are posts
//! (`docs/crawler/extraction-and-review.md#product-page-selector`).

use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The longest selector a pattern stores.
const MAX_SELECTOR_CHARS: usize = 200;

/// A CSS selector that matches one element on each of a shop's product pages and on none of its
/// other pages, such as a template's class on the body element (`body.single-post`,
/// `body.catalog-product-view`). The element it selects names a class, an id or an attribute,
/// since a bare element such as `body` or `article` is on most pages of any shop; it is one
/// selector, without a pseudo-class, since a negation such as `body:not(.home)` matches every page
/// but one, and without an escape or a comment, which would hide one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProductPageSelector(String);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProductPageSelectorError {
    #[error("the product page selector is blank")]
    Blank,
    #[error("the product page selector is longer than {MAX_SELECTOR_CHARS} characters")]
    TooLong,
    /// Names the selector and why it does not parse, in one string to keep the error small.
    #[error("invalid product page selector {0}")]
    Invalid(String),
    /// A selector whose selected element is bare is on most pages of any shop.
    #[error(
        "the product page selector `{0}` names no class, id or attribute on the element it selects, so it matches most pages"
    )]
    Unspecific(String),
    /// A pseudo-class such as `:not(.home)` matches pages by what they lack, a group of two
    /// selectors can match two elements of one page, and an escape or a comment hides either from
    /// the check.
    #[error(
        "the product page selector `{0}` uses a pseudo-class, a group, an escape or a comment; give one selector of elements, classes, ids and attributes the product pages carry"
    )]
    Unsupported(String),
}

impl ProductPageSelector {
    pub fn new(selector: impl Into<String>) -> Result<Self, ProductPageSelectorError> {
        let selector = selector.into().trim().to_owned();
        if selector.is_empty() {
            return Err(ProductPageSelectorError::Blank);
        }
        if selector.chars().count() > MAX_SELECTOR_CHARS {
            return Err(ProductPageSelectorError::TooLong);
        }
        parse(&selector)?;
        if selector.contains('\\') || selector.contains("/*") {
            return Err(ProductPageSelectorError::Unsupported(selector));
        }
        let structure = outside_attributes(&selector);
        if structure.contains([':', ',']) {
            return Err(ProductPageSelectorError::Unsupported(selector));
        }
        let subject = structure
            .rsplit(|character: char| character.is_whitespace() || ">+~".contains(character))
            .next()
            .unwrap_or_default();
        if !subject.contains(['.', '#', '[']) {
            return Err(ProductPageSelectorError::Unspecific(selector));
        }
        Ok(Self(selector))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the page `html` has exactly one element the selector matches: a page that shows
    /// the element several times, such as an archive that shows a post's card per item, lists
    /// items rather than being one.
    pub fn matches_once(&self, html: &str) -> bool {
        self.matched_elements(html) == 1
    }

    /// How many elements of the page `html` the selector matches, counted up to two: 0, 1, or 2
    /// for two or more.
    pub fn matched_elements(&self, html: &str) -> usize {
        parse(&self.0).map_or(0, |selector| {
            Html::parse_document(html).select(&selector).take(2).count()
        })
    }
}

/// `selector` with the inside of its attribute selectors, quoted values included, left out, so a
/// `:`, `,` or space in an attribute's value is not read as a pseudo-class, a group or a
/// combinator; each `[...]` stays as `[`. The selector holds no escape, which
/// [`ProductPageSelector::new`] refuses first.
fn outside_attributes(selector: &str) -> String {
    let mut structure = String::with_capacity(selector.len());
    let mut in_attribute = false;
    let mut quote = None;
    for character in selector.chars() {
        match (in_attribute, quote, character) {
            (true, Some(open), _) if character == open => quote = None,
            (true, Some(_), _) => {}
            (true, None, '"' | '\'') => quote = Some(character),
            (true, None, ']') => in_attribute = false,
            (true, None, _) => {}
            (false, _, '[') => {
                in_attribute = true;
                structure.push('[');
            }
            (false, _, _) => structure.push(character),
        }
    }
    structure
}

fn parse(selector: &str) -> Result<Selector, ProductPageSelectorError> {
    Selector::parse(selector)
        .map_err(|error| ProductPageSelectorError::Invalid(format!("`{selector}`: {error:?}")))
}

impl TryFrom<String> for ProductPageSelector {
    type Error = ProductPageSelectorError;

    fn try_from(selector: String) -> Result<Self, Self::Error> {
        Self::new(selector)
    }
}

impl From<ProductPageSelector> for String {
    fn from(selector: ProductPageSelector) -> Self {
        selector.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POST: &str = r#"<html><body class="post-template-default single single-post postid-7">
        <h1>Biedermeier-Kommode</h1></body></html>"#;
    const PAGE: &str = r#"<html><body class="page-template-default page page-id-2">
        <h1>Über uns</h1></body></html>"#;

    #[test]
    fn should_match_the_pages_that_carry_the_selected_element_only() {
        let selector = ProductPageSelector::new(" body.single-post ")
            .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(selector.as_str(), "body.single-post");
        assert!(selector.matches_once(POST));
        assert!(!selector.matches_once(PAGE));
    }

    /// An archive shows a post's card once per item, so a selector of the card matches it more
    /// than once and keeps it no product page, as a category whose markup lists several products
    /// is none.
    #[test]
    fn should_not_match_a_page_that_shows_the_selected_element_more_than_once() {
        let selector =
            ProductPageSelector::new("article.post").unwrap_or_else(|error| panic!("{error}"));
        let archive = r#"<html><body class="archive category">
            <article class="post">Kommode</article><article class="post">Vase</article>
            </body></html>"#;
        let single = r#"<html><body class="single"><article class="post">Kommode</article>
            </body></html>"#;

        assert!(!selector.matches_once(archive));
        assert!(selector.matches_once(single));
    }

    /// A negation matches every page but the one it names, a group of two selectors can match
    /// two elements of one product page, an escape hides a pseudo-class from the check, and a
    /// class on an ancestor leaves the selected element itself bare.
    #[test]
    fn should_refuse_a_pseudo_class_a_group_an_escape_a_comment_and_a_bare_subject() {
        for unsupported in [
            "body:not(.home)",
            "body.single:not(.page)",
            "div.product:has(form)",
            "body.single-post:first-child",
            "body.single-post, body.single-product",
            r#".zz\[, body:not(.home)"#,
            r#"[data-x="a\"b"], body:not(.home)"#,
            r#"body.md\:single"#,
            "/*[*/body:not(.home)/*]*/",
            "/*[*/ body.a, body:not(.home) /*]*/",
            "body /*.x*/span",
            "span/*.x*/",
            "html /*[*/ body",
        ] {
            assert!(
                matches!(
                    ProductPageSelector::new(unsupported),
                    Err(ProductPageSelectorError::Unsupported(_))
                ),
                "{unsupported}"
            );
        }
        for bare in [
            "[lang] body",
            "html[lang] > body",
            "div.product span",
            "#main article",
        ] {
            assert!(
                matches!(
                    ProductPageSelector::new(bare),
                    Err(ProductPageSelectorError::Unspecific(_))
                ),
                "{bare}"
            );
        }
        for accepted in [
            "body.single-post",
            "html[lang] body.single-post",
            "main > div.product-detail",
            r#"body[data-template="product:single,full"]"#,
        ] {
            assert!(ProductPageSelector::new(accepted).is_ok(), "{accepted}");
        }
    }

    #[test]
    fn should_count_the_selected_elements_up_to_two() {
        let selector =
            ProductPageSelector::new("article.post").unwrap_or_else(|error| panic!("{error}"));
        let page = |cards: usize| {
            format!(
                "<html><body>{}</body></html>",
                "<article class=\"post\">Kommode</article>".repeat(cards)
            )
        };

        assert_eq!(selector.matched_elements(&page(0)), 0);
        assert_eq!(selector.matched_elements(&page(1)), 1);
        assert_eq!(selector.matched_elements(&page(5)), 2);
    }

    #[test]
    fn should_decode_through_the_constructor() {
        assert!(serde_json::from_value::<ProductPageSelector>(serde_json::json!("body")).is_err());
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<ProductPageSelector>(serde_json::json!(
                    "body.single-post"
                ))
                .unwrap_or_else(|error| panic!("{error}"))
            )
            .unwrap_or_else(|error| panic!("{error}")),
            serde_json::json!("body.single-post")
        );
    }
}
