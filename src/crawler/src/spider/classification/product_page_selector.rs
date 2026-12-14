//! The CSS selector that tells a shop's product pages from the other pages its URL pattern takes,
//! for a shop whose product, category and information pages share one URL shape and whose product
//! pages carry no product markup, such as a WordPress site whose items are posts
//! (`docs/crawler/extraction-and-review.md#product-page-selector`).

use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The longest selector a pattern stores.
const MAX_SELECTOR_CHARS: usize = 200;

/// A CSS selector that matches an element on each of a shop's product pages and on none of its
/// other pages, such as a template's class on the body element (`body.single-post`,
/// `body.catalog-product-view`). It names a class, an id or an attribute, since a bare element
/// such as `body` or `article` is on most pages of any shop.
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
    /// A selector of bare elements is on most pages of any shop.
    #[error(
        "the product page selector `{0}` names no class, id or attribute, so it matches most pages"
    )]
    Unspecific(String),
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
        if !selector.contains(['.', '#', '[']) {
            return Err(ProductPageSelectorError::Unspecific(selector));
        }
        Ok(Self(selector))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the page `html` has an element the selector matches.
    pub fn matches(&self, html: &str) -> bool {
        parse(&self.0).is_ok_and(|selector| {
            Html::parse_document(html)
                .select(&selector)
                .next()
                .is_some()
        })
    }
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
        assert!(selector.matches(POST));
        assert!(!selector.matches(PAGE));
    }

    #[test]
    fn should_refuse_a_blank_invalid_long_or_unspecific_selector() {
        assert_eq!(
            ProductPageSelector::new("  "),
            Err(ProductPageSelectorError::Blank)
        );
        assert!(matches!(
            ProductPageSelector::new("body..post"),
            Err(ProductPageSelectorError::Invalid(_))
        ));
        assert_eq!(
            ProductPageSelector::new(format!(".{}", "a".repeat(MAX_SELECTOR_CHARS))),
            Err(ProductPageSelectorError::TooLong)
        );
        for unspecific in ["body", "main article", "*"] {
            assert!(
                matches!(
                    ProductPageSelector::new(unspecific),
                    Err(ProductPageSelectorError::Unspecific(_))
                ),
                "{unspecific}"
            );
        }
        for specific in [
            "#product",
            "body[data-template=product]",
            "div.product-detail",
        ] {
            assert!(ProductPageSelector::new(specific).is_ok(), "{specific}");
        }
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
