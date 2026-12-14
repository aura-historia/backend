//! The regexes a ListingSource's product URLs are recognised by.

use super::listing_rows::{ListingRows, ListingRowsError, listing_page_url};
use super::product_page_selector::{ProductPageSelector, ProductPageSelectorError};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use strum::IntoEnumIterator;
use thiserror::Error;

/// What a product URL pattern is matched against, as `listing_sources.url_pattern_matching`
/// stores it with the pattern. The contract is in `docs/crawler/extraction-and-review.md`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, strum::EnumIter,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UrlPatternMatching {
    /// The pattern and its exclusion match anywhere in the whole URL.
    #[default]
    FullUrlSearch,
    /// The pattern matches the whole of the URL's path and `?query`, without scheme, host, port
    /// or fragment; its exclusion matches anywhere in that path and query.
    PathAndQueryFullMatch,
}

impl UrlPatternMatching {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullUrlSearch => "FULL_URL_SEARCH",
            Self::PathAndQueryFullMatch => "PATH_AND_QUERY_FULL_MATCH",
        }
    }

    /// Decodes the persisted value, refusing one this crawler does not know.
    pub fn from_persisted(value: &str) -> Result<Self, ProductUrlPatternError> {
        Self::iter()
            .find(|matching| matching.as_str() == value)
            .ok_or_else(|| ProductUrlPatternError::UnknownMatching(value.to_owned()))
    }

    /// Decodes the persisted value of a column that is `NULL` without a pattern.
    pub fn from_persisted_column(
        value: Option<&str>,
    ) -> Result<Option<Self>, ProductUrlPatternError> {
        value.map(Self::from_persisted).transpose()
    }

    pub fn is_full_url_search(&self) -> bool {
        *self == Self::FullUrlSearch
    }

    /// The text of `spelling`, a URL, that a pattern of this scope is matched against: the
    /// whole URL, or its path and `?query` (the path `/` for an empty one). `None` for a
    /// path-and-query scope and a spelling that is no URL, which no pattern takes.
    fn target(self, spelling: &str) -> Option<Cow<'_, str>> {
        match self {
            Self::FullUrlSearch => Some(Cow::Borrowed(spelling)),
            Self::PathAndQueryFullMatch => url::Url::parse(spelling)
                .ok()
                .map(|url| Cow::Owned(path_and_query(&url))),
        }
    }
}

/// `url`'s path and `?query`, without scheme, host, port or fragment: what a
/// [`UrlPatternMatching::PathAndQueryFullMatch`] pattern is matched against. An empty path reads
/// as `/` and an empty query is left out.
pub fn path_and_query(url: &url::Url) -> String {
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    match url.query().filter(|query| !query.is_empty()) {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    }
}

/// A ListingSource's product URL pattern. A URL on the crawl host is a product URL when its
/// page matches `include` and does not match `exclude`, the regex for the few non-items that
/// share the product URL shape (gift cards, vouchers, services). Under
/// [`UrlPatternMatching::FullUrlSearch`] both match anywhere in the URL; under
/// [`UrlPatternMatching::PathAndQueryFullMatch`] `include` matches the whole path and query and
/// `exclude` anywhere in it. A pattern that [requires product
/// markup](Self::requires_product_markup) takes a page's URL the same way, and the scraper then
/// keeps only the pages whose own structured data describes one product. The contract is in
/// `docs/crawler/extraction-and-review.md`.
#[derive(Debug, Clone)]
pub struct ProductUrlPattern {
    include: Regex,
    matching: UrlPatternMatching,
    /// `include` anchored to the whole text it is matched against, under a full-match scope.
    anchored: Option<Regex>,
    exclude: Option<Regex>,
    pages: PageReading,
}

/// Which of the pages a [`ProductUrlPattern`] takes the scraper keeps as product pages, and how:
/// each one whole, only those whose own structured data describes one product, only those its
/// product page selector matches, or the rows of each as the items of a listing page. A pattern
/// reads its pages one way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum PageReading {
    #[default]
    Whole,
    ProductMarkup,
    ProductPageSelector(Box<ProductPageSelector>),
    /// Boxed, so the patterns errors carry stay small.
    ListingRows(Box<ListingRows>),
}

#[derive(Debug, Error)]
pub enum ProductUrlPatternError {
    #[error("invalid URL pattern: {0}")]
    InvalidRegex(#[from] regex::Error),
    /// A blank regex matches every URL, so a blank exclusion would take every product away.
    #[error("the URL pattern's exclusion is blank")]
    BlankExclude,
    /// A path-and-query regex that names a scheme or a host matches no URL's path and query.
    #[error("a path-and-query URL pattern must not name a scheme or host: {0}")]
    NamesSchemeOrHost(String),
    #[error("unknown URL pattern matching: {0}")]
    UnknownMatching(String),
    /// A stored pattern always has its matching.
    #[error("the stored URL pattern has no matching")]
    MissingMatching,
    #[error(transparent)]
    InvalidListingRows(#[from] ListingRowsError),
    /// A row is no page with markup of its own, so a pattern that requires product markup would
    /// rule every item no product page.
    #[error("a URL pattern with a listing-row rule cannot require product markup")]
    ListingRowsWithProductMarkup,
    #[error(transparent)]
    InvalidProductPageSelector(#[from] ProductPageSelectorError),
    /// A pattern tells its product pages apart one way: by their markup, by a selector, or as
    /// the rows of its listing pages.
    #[error(
        "a URL pattern with a product page selector can neither require product markup nor have a listing-row rule"
    )]
    ProductPageSelectorWithOtherReading,
}

impl ProductUrlPattern {
    /// A pattern matched anywhere in the whole URL.
    pub fn new(include: Regex) -> Self {
        Self {
            include,
            matching: UrlPatternMatching::FullUrlSearch,
            anchored: None,
            exclude: None,
            pages: PageReading::Whole,
        }
    }

    /// Decodes a pattern without an exclusion, matched anywhere in the whole URL, from the regex
    /// source the database or a review decision holds.
    pub fn parse(include: &str) -> Result<Self, ProductUrlPatternError> {
        Self::parse_matching(include, UrlPatternMatching::FullUrlSearch)
    }

    /// Decodes a pattern without an exclusion, matched as `matching` says. A path-and-query
    /// pattern is matched anchored, so one that anchors itself with `^…$` matches the same.
    pub fn parse_matching(
        include: &str,
        matching: UrlPatternMatching,
    ) -> Result<Self, ProductUrlPatternError> {
        let pattern = Self::new(Regex::new(include)?);
        match matching {
            UrlPatternMatching::FullUrlSearch => Ok(pattern),
            UrlPatternMatching::PathAndQueryFullMatch => {
                refuse_scheme_or_host(include)?;
                Ok(Self {
                    matching,
                    anchored: Some(Regex::new(&format!("^(?:{include})$"))?),
                    ..pattern
                })
            }
        }
    }

    /// The pattern a ListingSource row stores: `None` without a pattern. An exclusion, a
    /// matching or a markup requirement without a pattern is no row the schema allows and takes
    /// nothing; a pattern without its matching is refused.
    pub fn from_stored(
        include: Option<&str>,
        exclude: Option<&str>,
        matching: Option<UrlPatternMatching>,
        requires_product_markup: bool,
        listing_rows: Option<ListingRows>,
        product_page_selector: Option<&str>,
    ) -> Result<Option<Self>, ProductUrlPatternError> {
        include
            .map(|include| {
                let matching = matching.ok_or(ProductUrlPatternError::MissingMatching)?;
                let selector = product_page_selector
                    .map(ProductPageSelector::new)
                    .transpose()?;
                Self::parse_matching(include, matching)?
                    .with_exclude(exclude)?
                    .requiring_product_markup(requires_product_markup)?
                    .with_listing_rows(listing_rows)?
                    .with_product_page_selector(selector)
            })
            .transpose()
    }

    /// This pattern with the product page selector `selector`, or without one for `None`. A
    /// selector of a pattern that requires product markup or has a listing-row rule is refused.
    pub fn with_product_page_selector(
        self,
        selector: Option<ProductPageSelector>,
    ) -> Result<Self, ProductUrlPatternError> {
        let pages = match (selector, self.pages) {
            (Some(selector), PageReading::Whole | PageReading::ProductPageSelector(_)) => {
                PageReading::ProductPageSelector(Box::new(selector))
            }
            (Some(_), PageReading::ProductMarkup | PageReading::ListingRows(_)) => {
                return Err(ProductUrlPatternError::ProductPageSelectorWithOtherReading);
            }
            (None, PageReading::ProductPageSelector(_)) => PageReading::Whole,
            (None, pages) => pages,
        };
        Ok(Self { pages, ..self })
    }

    /// The selector that tells the product pages from the other pages the pattern takes, for a
    /// shop whose pages share one URL shape and whose product pages carry no product markup: only
    /// the pages it matches are product pages. Like a markup requirement, it changes no URL's
    /// classification (`docs/crawler/extraction-and-review.md#product-page-selector`).
    pub fn product_page_selector(&self) -> Option<&ProductPageSelector> {
        match &self.pages {
            PageReading::ProductPageSelector(selector) => Some(selector.as_ref()),
            _ => None,
        }
    }

    /// This pattern with the listing-row rule `listing_rows`, or without one for `None`. A rule
    /// whose selectors do not parse, or one under a product markup requirement, is refused.
    pub fn with_listing_rows(
        self,
        listing_rows: Option<ListingRows>,
    ) -> Result<Self, ProductUrlPatternError> {
        let pages = match (listing_rows, self.pages) {
            (Some(_), PageReading::ProductMarkup) => {
                return Err(ProductUrlPatternError::ListingRowsWithProductMarkup);
            }
            (Some(_), PageReading::ProductPageSelector(_)) => {
                return Err(ProductUrlPatternError::ProductPageSelectorWithOtherReading);
            }
            (Some(rows), _) => {
                rows.validate()?;
                PageReading::ListingRows(Box::new(rows))
            }
            (None, PageReading::ListingRows(_)) => PageReading::Whole,
            (None, pages) => pages,
        };
        Ok(Self { pages, ..self })
    }

    /// The rule that reads the items of the listing pages the pattern takes, for a shop whose
    /// items have no page of their own
    /// (`docs/crawler/extraction-and-review.md#listing-rows`). With one, the pattern takes a
    /// listing page and every item URL of its rows.
    pub fn listing_rows(&self) -> Option<&ListingRows> {
        match &self.pages {
            PageReading::ListingRows(rows) => Some(rows),
            PageReading::Whole
            | PageReading::ProductMarkup
            | PageReading::ProductPageSelector(_) => None,
        }
    }

    /// This pattern, requiring product markup of the pages it takes or not. A requirement of a
    /// pattern with a listing-row rule is refused.
    pub fn requiring_product_markup(
        self,
        requires_product_markup: bool,
    ) -> Result<Self, ProductUrlPatternError> {
        let pages = match (requires_product_markup, self.pages) {
            (true, PageReading::ListingRows(_)) => {
                return Err(ProductUrlPatternError::ListingRowsWithProductMarkup);
            }
            (true, PageReading::ProductPageSelector(_)) => {
                return Err(ProductUrlPatternError::ProductPageSelectorWithOtherReading);
            }
            (true, _) => PageReading::ProductMarkup,
            (false, PageReading::ProductMarkup) => PageReading::Whole,
            (false, pages) => pages,
        };
        Ok(Self { pages, ..self })
    }

    /// Whether only the pages the pattern takes whose own structured data describes one product,
    /// as [`describes_one_product`](crate::review::product_markup::describes_one_product) reads
    /// it, are product pages: for a shop whose product, category and information pages share one
    /// URL shape. It changes no URL's classification, only which fetched pages the scraper keeps
    /// (`docs/crawler/extraction-and-review.md#product-markup-requirement`).
    pub fn requires_product_markup(&self) -> bool {
        self.pages == PageReading::ProductMarkup
    }

    /// This pattern with the exclusion `exclude`, or without one for `None`.
    pub fn with_exclude(self, exclude: Option<&str>) -> Result<Self, ProductUrlPatternError> {
        let exclude = exclude
            .map(|source| {
                if source.trim().is_empty() {
                    return Err(ProductUrlPatternError::BlankExclude);
                }
                if self.matching == UrlPatternMatching::PathAndQueryFullMatch {
                    refuse_scheme_or_host(source)?;
                }
                Ok(Regex::new(source)?)
            })
            .transpose()?;
        Ok(Self { exclude, ..self })
    }

    /// The regex source of the pattern, as `listing_sources.url_pattern` stores it.
    pub fn include_source(&self) -> &str {
        self.include.as_str()
    }

    /// The regex source of the exclusion, as `listing_sources.url_pattern_exclude` stores it.
    pub fn exclude_source(&self) -> Option<&str> {
        self.exclude.as_ref().map(Regex::as_str)
    }

    /// What the pattern is matched against, as `listing_sources.url_pattern_matching` stores it.
    pub fn matching(&self) -> UrlPatternMatching {
        self.matching
    }

    /// Whether `other` takes the same URLs: the same regex sources for the pattern and the
    /// exclusion, matched the same way, and the same listing-row rule, which takes item URLs;
    /// whatever either requires of the pages' markup or selects of them by a product page
    /// selector, neither of which classifies a URL.
    pub fn same_regexes(&self, other: &Self) -> bool {
        self.include_source() == other.include_source()
            && self.exclude_source() == other.exclude_source()
            && self.matching == other.matching
            && self.listing_rows() == other.listing_rows()
    }

    /// Whether the pattern takes the one page that goes by the URL `spellings`: one of them
    /// matches the pattern and none matches the exclusion, so an exclusion written for one
    /// spelling takes the page in every spelling.
    /// Under a [listing-row rule](Self::listing_rows) an item URL is matched as the listing page
    /// it names.
    pub fn takes_page<'a>(&self, spellings: impl IntoIterator<Item = &'a str> + Clone) -> bool {
        let include = self.anchored.as_ref().unwrap_or(&self.include);
        spellings.clone().into_iter().any(|spelling| {
            self.matching
                .target(&self.listing_page_spelling(spelling))
                .is_some_and(|target| include.is_match(&target))
        }) && !self.excludes_page(spellings)
    }

    /// Whether the exclusion takes the page that goes by the URL `spellings`.
    pub fn excludes_page<'a>(&self, spellings: impl IntoIterator<Item = &'a str>) -> bool {
        self.exclude.as_ref().is_some_and(|exclude| {
            spellings.into_iter().any(|spelling| {
                self.matching
                    .target(&self.listing_page_spelling(spelling))
                    .is_some_and(|target| exclude.is_match(&target))
            })
        })
    }

    /// `spelling` as the pattern matches it: under a listing-row rule an item URL without its row
    /// key, otherwise as it is.
    fn listing_page_spelling<'a>(&self, spelling: &'a str) -> Cow<'a, str> {
        match self.pages {
            PageReading::ListingRows(_) => url::Url::parse(spelling)
                .map_or(Cow::Borrowed(spelling), |url| {
                    Cow::Owned(listing_page_url(&url).to_string())
                }),
            PageReading::Whole
            | PageReading::ProductMarkup
            | PageReading::ProductPageSelector(_) => Cow::Borrowed(spelling),
        }
    }
}

/// Two patterns are equal when they are [the same regexes](ProductUrlPattern::same_regexes) that
/// read their pages the same way.
impl PartialEq for ProductUrlPattern {
    fn eq(&self, other: &Self) -> bool {
        self.same_regexes(other) && self.pages == other.pages
    }
}

impl Eq for ProductUrlPattern {}

/// Refuses a path-and-query regex that names a scheme (`://`) or a host (a leading `//`).
fn refuse_scheme_or_host(source: &str) -> Result<(), ProductUrlPatternError> {
    if source.contains("://") || source.trim_start_matches('^').starts_with("//") {
        return Err(ProductUrlPatternError::NamesSchemeOrHost(source.to_owned()));
    }
    Ok(())
}

impl From<Regex> for ProductUrlPattern {
    fn from(include: Regex) -> Self {
        Self::new(include)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_refuse_a_listing_row_rule_under_a_product_markup_requirement() {
        let rows = crate::spider::classification::listing_rows::ListingRows {
            row: "div.item".to_owned(),
            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                name: "id".to_owned(),
            },
        };

        let markup_first = ProductUrlPattern::parse("/shop/")
            .and_then(|pattern| pattern.requiring_product_markup(true))
            .and_then(|pattern| pattern.with_listing_rows(Some(rows.clone())));
        let rows_first = ProductUrlPattern::parse("/shop/")
            .and_then(|pattern| pattern.with_listing_rows(Some(rows)))
            .and_then(|pattern| pattern.requiring_product_markup(true));

        assert!(matches!(
            markup_first,
            Err(ProductUrlPatternError::ListingRowsWithProductMarkup)
        ));
        assert!(matches!(
            rows_first,
            Err(ProductUrlPatternError::ListingRowsWithProductMarkup)
        ));
    }

    /// A pattern tells its product pages apart one way, whichever it was given first.
    #[test]
    fn should_refuse_a_product_page_selector_beside_markup_or_a_listing_row_rule() {
        let rows = crate::spider::classification::listing_rows::ListingRows {
            row: "div.item".to_owned(),
            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                name: "id".to_owned(),
            },
        };
        let selector = || {
            ProductPageSelector::new("body.single-post").unwrap_or_else(|error| panic!("{error}"))
        };
        let with_selector = || {
            ProductUrlPattern::parse("/shop/")
                .and_then(|pattern| pattern.with_product_page_selector(Some(selector())))
        };

        for refused in [
            with_selector().and_then(|pattern| pattern.requiring_product_markup(true)),
            with_selector().and_then(|pattern| pattern.with_listing_rows(Some(rows.clone()))),
            ProductUrlPattern::parse("/shop/")
                .and_then(|pattern| pattern.requiring_product_markup(true))
                .and_then(|pattern| pattern.with_product_page_selector(Some(selector()))),
            ProductUrlPattern::parse("/shop/")
                .and_then(|pattern| pattern.with_listing_rows(Some(rows.clone())))
                .and_then(|pattern| pattern.with_product_page_selector(Some(selector()))),
        ] {
            assert!(
                matches!(
                    refused,
                    Err(ProductUrlPatternError::ProductPageSelectorWithOtherReading)
                ),
                "{refused:?}"
            );
        }
        let pattern = with_selector().unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(pattern.product_page_selector(), Some(&selector()));
        assert!(!pattern.requires_product_markup() && pattern.listing_rows().is_none());
        assert_ne!(
            pattern,
            ProductUrlPattern::parse("/shop/").unwrap_or_else(|error| panic!("{error}"))
        );
    }

    /// A stored selector decodes through its constructor, so a stored one that no longer
    /// validates keeps the pattern from decoding rather than read every page as a product page.
    #[test]
    fn should_refuse_a_stored_product_page_selector_that_does_not_validate() {
        let stored = |selector| {
            ProductUrlPattern::from_stored(
                Some("/[^/]+/"),
                None,
                Some(UrlPatternMatching::PathAndQueryFullMatch),
                false,
                None,
                Some(selector),
            )
        };

        assert!(stored("body.single-post").is_ok_and(|pattern| {
            pattern
                .and_then(|pattern| pattern.product_page_selector().cloned())
                .is_some()
        }));
        assert!(matches!(
            stored("body"),
            Err(ProductUrlPatternError::InvalidProductPageSelector(_))
        ));
    }

    #[test]
    fn should_take_the_item_urls_of_the_listing_pages_under_a_listing_row_rule() {
        let rows = crate::spider::classification::listing_rows::ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                name: "id".to_owned(),
            },
        };
        let pattern = ProductUrlPattern::parse_matching(
            "/shop/[^/?#]+/",
            UrlPatternMatching::PathAndQueryFullMatch,
        )
        .and_then(|pattern| pattern.with_listing_rows(Some(rows)))
        .unwrap_or_else(|error| panic!("{error}"));
        let takes = |url: &str| pattern.takes_page([url]);

        assert!(takes("https://maisondora.de/shop/gemaelde/"));
        assert!(takes(
            "https://maisondora.de/shop/gemaelde/?aura-row=cc-m-product-14610285823"
        ));
        assert!(!takes("https://maisondora.de/kontakt/?aura-row=x"));
        assert!(
            !ProductUrlPattern::parse_matching(
                "/shop/[^/?#]+/",
                UrlPatternMatching::PathAndQueryFullMatch
            )
            .is_ok_and(
                |plain| plain.takes_page(["https://maisondora.de/shop/gemaelde/?aura-row=x"])
            ),
            "without the rule an item URL is no URL of the pattern"
        );
    }

    fn pattern(include: &str, exclude: &str) -> ProductUrlPattern {
        ProductUrlPattern::parse(include)
            .and_then(|pattern| pattern.with_exclude(Some(exclude)))
            .unwrap_or_else(|error| panic!("{error}"))
    }

    fn path_and_query(include: &str, exclude: Option<&str>) -> ProductUrlPattern {
        ProductUrlPattern::parse_matching(include, UrlPatternMatching::PathAndQueryFullMatch)
            .and_then(|pattern| pattern.with_exclude(exclude))
            .unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn should_take_a_page_that_matches_the_pattern_and_not_the_exclusion() {
        let pattern = pattern("/products/", "gift-card|-service$");

        assert!(pattern.takes_page(["https://shop.example/products/antique-ring"]));
        assert!(
            !pattern.takes_page(["https://shop.example/products/the-antique-ring-shop-gift-card"])
        );
        assert!(!pattern.takes_page(["https://shop.example/products/ring-re-size-service"]));
        assert!(!pattern.takes_page(["https://shop.example/pages/about"]));
    }

    #[test]
    fn should_exclude_a_page_whichever_spelling_the_exclusion_matches() {
        let pattern = pattern("/products/", "voucher/$");

        assert!(!pattern.takes_page([
            "https://shop.example/products/voucher",
            "https://shop.example/products/voucher/",
        ]));
    }

    #[test]
    fn should_refuse_a_blank_or_invalid_exclusion() {
        let take = |exclude| ProductUrlPattern::parse("/p/").and_then(|p| p.with_exclude(exclude));

        assert!(matches!(
            take(Some(" ")),
            Err(ProductUrlPatternError::BlankExclude)
        ));
        assert!(matches!(
            take(Some("(")),
            Err(ProductUrlPatternError::InvalidRegex(_))
        ));
        assert!(take(None).is_ok_and(|pattern| pattern.exclude_source().is_none()));
    }

    /// The paper's f(u): the pattern matches the whole path and query, never scheme, host, port
    /// or fragment, so a pattern anchored by `^…$` or not matches the same, and the exclusion is
    /// a search within the path and query.
    #[test]
    fn should_full_match_the_path_and_query_and_search_the_exclusion_within_it() {
        let pattern = path_and_query(r"/products/[^/?]+(\?variant=\d+)?", Some("gift-card"));
        let anchored = path_and_query(r"^/products/[^/?]+(\?variant=\d+)?$", None);

        for taking in [&pattern, &anchored] {
            assert!(taking.takes_page(["https://shop.example/products/ring"]));
            assert!(taking.takes_page(["https://shop.example:8443/products/ring?variant=7#top"]));
            assert!(!taking.takes_page(["https://shop.example/en/products/ring"]));
            assert!(!taking.takes_page(["https://shop.example/products/ring/reviews"]));
            assert!(!taking.takes_page(["https://shop.example/products/ring?page=2"]));
        }
        assert!(!pattern.takes_page(["https://shop.example/products/gift-card"]));
        assert!(path_and_query("/", None).takes_page(["https://shop.example"]));
        assert!(!path_and_query("shop", None).takes_page(["https://shop.example/"]));
    }

    #[test]
    fn should_match_the_full_url_search_anywhere_in_the_url() {
        let pattern = ProductUrlPattern::parse(r"shop\.example/products/").unwrap();

        assert!(pattern.takes_page(["https://shop.example/products/ring"]));
        assert!(pattern.takes_page(["https://shop.example/en/x?next=shop.example/products/"]));
        assert_eq!(pattern.matching(), UrlPatternMatching::FullUrlSearch);
    }

    #[test]
    fn should_refuse_a_path_and_query_pattern_that_names_a_scheme_or_host() {
        let parse = |include| {
            ProductUrlPattern::parse_matching(include, UrlPatternMatching::PathAndQueryFullMatch)
        };

        for named in [
            r"https://shop\.example/p/.+",
            r"//shop\.example/p/.+",
            r"^//shop/p",
        ] {
            assert!(
                matches!(
                    parse(named),
                    Err(ProductUrlPatternError::NamesSchemeOrHost(_))
                ),
                "{named}"
            );
        }
        assert!(
            parse("/p/.+")
                .and_then(|pattern| pattern.with_exclude(Some("https://")))
                .is_err()
        );
        assert!(ProductUrlPattern::parse(r"https://shop\.example/p/").is_ok());
    }

    #[test]
    fn should_persist_the_matching_in_screaming_snake_case_and_refuse_a_stored_pattern_without_it()
    {
        for matching in UrlPatternMatching::iter() {
            assert_eq!(
                serde_json::to_value(matching).ok(),
                Some(serde_json::json!(matching.as_str()))
            );
            assert_eq!(
                UrlPatternMatching::from_persisted(matching.as_str()).ok(),
                Some(matching)
            );
        }
        assert!(UrlPatternMatching::from_persisted("full_url_search").is_err());
        assert!(matches!(
            ProductUrlPattern::from_stored(Some("/p/"), None, None, false, None, None),
            Err(ProductUrlPatternError::MissingMatching)
        ));
        assert!(
            ProductUrlPattern::from_stored(None, None, None, false, None, None)
                .is_ok_and(|pattern| pattern.is_none())
        );
    }
}
