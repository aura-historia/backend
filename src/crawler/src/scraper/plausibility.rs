//! Plausibility checks on raw extracted values. They inspect the strings a schema
//! extracted, from one page here, across the review pages in `cross_page` and across the
//! schemas of one page in `identity_agreement`, and never
//! convert them into typed values: price parsing, currency, availability and language
//! belong to the ProductListing normalization worker, which reports what it cannot
//! normalize.

use crate::scraper::availability_text::{is_recognised_availability, resolved_availability};
use crate::scraper::css_selector::product_schema::RawExtractedProduct;
use crate::scraper::css_selector::raw_attribute_registry::is_registered_key;
use crate::scraper::css_selector::rule::split_image_candidate_group;
use product_listing_core::listing_availability::ListingAvailability;
use product_listing_core::source_listing_id::SourceListingId;
use regex::regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use std::fmt;
use std::sync::LazyLock;

mod cross_page;
mod identity_agreement;
mod page_title_slots;

pub use cross_page::{CrossPageCheck, CrossPageFinding, CrossPageFindings, PageExtraction};
pub(crate) use identity_agreement::capturable_identity;
pub use identity_agreement::{
    IdentityAgreementCheck, IdentityAgreementFinding, IdentityAgreementFindings,
};
pub use page_title_slots::PageTitleSlots;

/// Longest plausible `state`, price or estimate, in characters after collapsing
/// whitespace runs. These fields hold labels such as "In stock", "£1,250" or
/// "POA – please contact us"; a longer value is a selector that captured a container.
const MAX_LABEL_CHARS: usize = 100;

/// Fewest words of a `source_listing_id` that lists names rather than identifying the
/// product; a label and its code, such as "Ref A12", stay below it.
const MIN_WORD_LIST_WORDS: usize = 3;

/// Fewest pages whose `state` reads price text before the live schema audit takes that for how a
/// schema reads its `state` rather than an odd page, as long as they are also more than half of
/// the pages it applied to ([`price_text_on_most_states`]): one odd page in a small sample reopens
/// no source. An approval judges the review's pages with a floor of one page instead.
pub(crate) const MIN_PRICE_TEXT_STATE_PAGES: usize = 2;

/// A raw extracted field, named as in the product schema.
///
/// A stored name reads back through [`PlausibilityField::from_stored`]: a core field name or a
/// registered raw attribute key, and anything else is rejected rather than taken for a raw
/// attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlausibilityField {
    SourceListingId,
    Title,
    Description,
    Price,
    PriceEstimateMin,
    PriceEstimateMax,
    State,
    Images,
    /// A raw attribute, named by its registered key as the schema matrix names its rule, such
    /// as `rawMaterial`. Registered keys are camelCase `raw` names, so a stored finding never
    /// reads back as one of the snake_case fields above.
    RawAttribute(String),
}

impl PlausibilityField {
    pub fn as_str(&self) -> &str {
        match self {
            Self::SourceListingId => "source_listing_id",
            Self::Title => "title",
            Self::Description => "description",
            Self::Price => "price",
            Self::PriceEstimateMin => "price_estimate_min",
            Self::PriceEstimateMax => "price_estimate_max",
            Self::State => "state",
            Self::Images => "images",
            Self::RawAttribute(key) => key,
        }
    }

    /// The field a stored name denotes: a core field or a registered raw attribute key.
    pub fn from_stored(name: &str) -> Result<Self, UnknownPlausibilityField> {
        Ok(match name {
            "source_listing_id" => Self::SourceListingId,
            "title" => Self::Title,
            "description" => Self::Description,
            "price" => Self::Price,
            "price_estimate_min" => Self::PriceEstimateMin,
            "price_estimate_max" => Self::PriceEstimateMax,
            "state" => Self::State,
            "images" => Self::Images,
            key if is_registered_key(key) => Self::RawAttribute(key.to_owned()),
            _ => return Err(UnknownPlausibilityField(name.to_owned())),
        })
    }
}

/// A stored plausibility field name that is neither a core field nor a registered raw
/// attribute key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is neither a plausibility field nor a registered raw attribute key")]
pub struct UnknownPlausibilityField(String);

impl Serialize for PlausibilityField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PlausibilityField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_stored(&name).map_err(serde::de::Error::custom)
    }
}

/// The check a raw extracted value failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlausibilityCheck {
    /// Present but empty after trimming; for a `description` or raw attribute, each of its
    /// values. For `source_listing_id` the capture falls back to the URL hash, so the
    /// identity changes once a later extraction succeeds.
    Blank,
    /// Longer than a label.
    TooLong,
    /// Has digits and every one is zero, as a sold page rendering `£0.00`.
    AllZeroDigits,
    /// Carries CSS rules or script source.
    MarkupTokens,
    /// The same value appears more than once.
    DuplicateValues,
    /// Cannot be captured as a source listing id.
    InvalidIdentifier,
    /// A list of names, such as a class attribute or a phrase, rather than one identifier; or,
    /// for a `state`, a whole class attribute rather than a label ([`class_list_check`]).
    WordList,
    /// An amount with a currency, where a label of availability or a cart or enquiry action is
    /// expected: a `state` rule that reads a price element.
    PriceText,
    /// A status that the item is sold, reserved, out of stock or unavailable, with no amount,
    /// where a price is expected: a price rule that reads the label a sold page shows in the
    /// price's place, such as "Sold".
    AvailabilityText,
    /// No letter in any script: a catalogue number, a date or punctuation where a `title` is
    /// expected, or punctuation and symbols alone, without a digit either, where a `state` is.
    NoLetter,
    /// An absolute or relative URL, a file path or a `javascript:` link where a `state` label is
    /// expected, as a rule that reads a cart image's `src` or a link's `href`; or where a
    /// `source_listing_id` is, as a rule that reads the page URL, its canonical link or
    /// `og:url`, which changes when the shop moves the product and adds nothing to the URL-hash
    /// fallback.
    LinkOrPath,
}

impl PlausibilityCheck {
    /// Every check, so tests can pin how the review console names each code.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 11] = [
        Self::Blank,
        Self::TooLong,
        Self::AllZeroDigits,
        Self::MarkupTokens,
        Self::DuplicateValues,
        Self::InvalidIdentifier,
        Self::WordList,
        Self::PriceText,
        Self::AvailabilityText,
        Self::NoLetter,
        Self::LinkOrPath,
    ];

    /// How the reason of a rejection and the review console describe the check.
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Blank => "is blank",
            Self::TooLong => "is longer than a label",
            Self::AllZeroDigits => "has only zero digits",
            Self::MarkupTokens => "contains CSS or script tokens",
            Self::DuplicateValues => "repeats a value",
            Self::InvalidIdentifier => "is not a valid source listing id",
            Self::WordList => "is a list of words or class names, not one value",
            Self::PriceText => "is a price, not an availability label",
            Self::AvailabilityText => "is an availability label, not a price",
            Self::NoLetter => "has no letter",
            Self::LinkOrPath => "is a link or file path",
        }
    }
}

/// What a finding does to a cached schema candidate at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlausibilityImpact {
    /// The candidate is not used for the page.
    RejectsCandidate,
    /// The candidate ranks below every candidate with fewer such findings.
    LowersRank,
    /// The candidate is unaffected; the finding is reported to the reviewer.
    ReportOnly,
}

/// One failed check on one field of a page's raw extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlausibilityFinding {
    pub field: PlausibilityField,
    pub check: PlausibilityCheck,
}

impl PlausibilityFinding {
    const fn new(field: PlausibilityField, check: PlausibilityCheck) -> Self {
        Self { field, check }
    }

    pub fn impact(&self) -> PlausibilityImpact {
        use PlausibilityCheck::{InvalidIdentifier, MarkupTokens};
        use PlausibilityField::{
            Description, Images, Price, PriceEstimateMax, PriceEstimateMin, RawAttribute,
            SourceListingId, State, Title,
        };
        match (&self.field, self.check) {
            // Live schemas that read a price element keep capturing; the matrix shows the finding
            // and `blocks_approval` keeps such a candidate out of approval. Where it is on most
            // of a schema's pages (`price_text_on_most_states`) the live schema audit reopens the
            // source for repair, but a page never rejects the candidate.
            (State, PlausibilityCheck::PriceText) => PlausibilityImpact::ReportOnly,
            // Every field is optional: a page that leaves its title or state empty is captured
            // without it, as without the element.
            (Title | State, PlausibilityCheck::Blank) => PlausibilityImpact::ReportOnly,
            (_, MarkupTokens) | (Title | State, _) | (SourceListingId, InvalidIdentifier) => {
                PlausibilityImpact::RejectsCandidate
            }
            (Price | PriceEstimateMin | PriceEstimateMax | Images, _) => {
                PlausibilityImpact::LowersRank
            }
            // Every identity finding but an uncapturable one is report-only: listings already
            // captured under a URL identity keep updating, while `blocks_approval` keeps new
            // schemas from introducing one.
            (SourceListingId | Description | RawAttribute(_), _) => PlausibilityImpact::ReportOnly,
        }
    }

    /// Whether the finding is price text in a `state`, which a review agent's approval accepts on
    /// a status slot (see `PriceTextOnState`).
    pub fn is_price_text_on_state(&self) -> bool {
        matches!(
            (&self.field, self.check),
            (PlausibilityField::State, PlausibilityCheck::PriceText)
        )
    }

    /// Whether the finding is an identity that is a URL or path, which a review agent's approval
    /// accepts where the listings were captured under such identities (see `LinkIdentity`).
    pub fn is_link_or_path_identity(&self) -> bool {
        matches!(
            (&self.field, self.check),
            (
                PlausibilityField::SourceListingId,
                PlausibilityCheck::LinkOrPath
            )
        )
    }

    /// Whether the finding keeps a schema out of approval, deterministic and a review agent's.
    /// A repeated image does not: capture keeps each image URL once, so a gallery that repeats
    /// its featured photo loses nothing, and no selector can tell that repeat from a gallery
    /// image. It still lowers the candidate's rank and shows in the schema matrix. Neither does
    /// a blank identity, title or state: a page may leave any field out, and a blank identity
    /// is captured under the hash of the page's URL.
    pub fn blocks_approval(&self) -> bool {
        !matches!(
            (&self.field, self.check),
            (
                PlausibilityField::Images,
                PlausibilityCheck::DuplicateValues
            ) | (
                PlausibilityField::SourceListingId
                    | PlausibilityField::Title
                    | PlausibilityField::State,
                PlausibilityCheck::Blank
            )
        )
    }
}

impl fmt::Display for PlausibilityFinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{}` {}",
            self.field.as_str(),
            self.check.description()
        )
    }
}

/// The failed checks of one page's raw extraction, in schema field order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlausibilityFindings(Vec<PlausibilityFinding>);

impl PlausibilityFindings {
    /// Checks every field of `raw` on its own, without comparing it to other pages. `titles` is
    /// what the extracted page shows where a product's name goes, which decides whether a
    /// letterless `title` is the product's name ([`PageTitleSlots::name_the_product`]).
    pub fn of(raw: &RawExtractedProduct, titles: &PageTitleSlots) -> Self {
        let mut findings = Vec::new();
        let mut report = |field: PlausibilityField, checks: Vec<PlausibilityCheck>| {
            findings.extend(
                checks
                    .into_iter()
                    .map(|check| PlausibilityFinding::new(field.clone(), check)),
            );
        };
        report(
            PlausibilityField::SourceListingId,
            identity_checks(&raw.source_listing_id),
        );
        report(
            PlausibilityField::Title,
            raw.title
                .as_deref()
                .map(|title| title_checks(title, titles))
                .unwrap_or_default(),
        );
        report(
            PlausibilityField::Description,
            description_checks(&raw.description),
        );
        for (field, price) in [
            (PlausibilityField::Price, &raw.price),
            (PlausibilityField::PriceEstimateMin, &raw.price_estimate_min),
            (PlausibilityField::PriceEstimateMax, &raw.price_estimate_max),
        ] {
            report(
                field,
                price.as_deref().map(price_checks).unwrap_or_default(),
            );
        }
        report(
            PlausibilityField::State,
            raw.state.as_deref().map(state_checks).unwrap_or_default(),
        );
        report(PlausibilityField::Images, image_checks(&raw.images));
        for (key, values) in &raw.raw_attributes {
            report(
                PlausibilityField::RawAttribute(key.clone()),
                raw_attribute_checks(values),
            );
        }
        Self(findings)
    }

    pub fn as_slice(&self) -> &[PlausibilityFinding] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn rejects_candidate(&self) -> bool {
        self.with_impact(PlausibilityImpact::RejectsCandidate)
            .next()
            .is_some()
    }

    /// Whether a finding keeps the schema out of approval, as
    /// [`PlausibilityFinding::blocks_approval`] decides.
    pub fn blocks_approval(&self) -> bool {
        self.0.iter().any(|finding| finding.blocks_approval())
    }

    /// The findings that satisfy `keep`, in their order.
    pub fn retaining(&self, keep: impl Fn(&PlausibilityFinding) -> bool) -> Self {
        Self(
            self.0
                .iter()
                .filter(|finding| keep(finding))
                .cloned()
                .collect(),
        )
    }

    /// The number of findings that lower a candidate's rank.
    pub fn rank_penalty(&self) -> usize {
        self.with_impact(PlausibilityImpact::LowersRank).count()
    }

    /// Why the page's extraction is rejected, or `None` when it is not.
    pub fn rejection_reason(&self) -> Option<String> {
        let reasons = self
            .with_impact(PlausibilityImpact::RejectsCandidate)
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        (!reasons.is_empty()).then(|| format!("implausible extraction: {}", reasons.join("; ")))
    }

    fn with_impact(
        &self,
        impact: PlausibilityImpact,
    ) -> impl Iterator<Item = &PlausibilityFinding> + '_ {
        self.0
            .iter()
            .filter(move |finding| finding.impact() == impact)
    }
}

impl fmt::Display for PlausibilityFindings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, finding) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{finding}")?;
        }
        Ok(())
    }
}

/// Whether price text in `state` is how a schema reads its `state` rather than an odd page: of
/// the `applied_pages`, the findings of each page the schema applied to (the review's callers
/// leave out the pages whose `state` shows the item sold), more than half and at least
/// `min_pages` report it. Such a schema leaves most listings for sale without an availability,
/// so neither an approval nor the live schema audit accepts it, not even on a status slot; a
/// smaller share is a page variant, such as an enquiry-only page whose fallback reads the price
/// block.
pub fn price_text_on_most_states<'a>(
    applied_pages: impl IntoIterator<Item = &'a PlausibilityFindings>,
    min_pages: usize,
) -> bool {
    let (pages, price_text_pages) = applied_pages.into_iter().fold(
        (0_usize, 0_usize),
        |(pages, price_text_pages), findings| {
            let price_text = findings
                .as_slice()
                .iter()
                .any(PlausibilityFinding::is_price_text_on_state);
            (pages + 1, price_text_pages + usize::from(price_text))
        },
    );
    price_text_pages >= min_pages && price_text_pages * 2 > pages
}

/// Runs on the extracted identity, before the URL-hash fallback replaces a blank one.
fn identity_checks(source_listing_id: &str) -> Vec<PlausibilityCheck> {
    if source_listing_id.trim().is_empty() {
        vec![PlausibilityCheck::Blank]
    } else if SourceListingId::try_from(source_listing_id).is_err() {
        vec![PlausibilityCheck::InvalidIdentifier]
    } else if is_word_list(source_listing_id) {
        vec![PlausibilityCheck::WordList]
    } else {
        is_link_or_path_identity(source_listing_id)
            .then_some(PlausibilityCheck::LinkOrPath)
            .into_iter()
            .collect()
    }
}

/// Whether an identity is one URL or path, as a rule on the page URL, its canonical link or an
/// image `src` reads it ([`is_link_or_path`] with [`LinkReading::Identity`]).
pub(crate) fn is_link_or_path_identity(identity: &str) -> bool {
    is_link_or_path(identity, LinkReading::Identity)
}

/// Whether `value` is a list of names rather than one identifier: at least
/// [`MIN_WORD_LIST_WORDS`] whitespace-separated words, each shaped like a CSS class name.
/// A whole class attribute reads like this, as Vauclair's `<body class>`
/// ("portfolio-template-default single single-portfolio postid-13892 …") does: it holds
/// the post id but changes with the page template and the product's tags. So does a
/// phrase such as "Price on application". An identifier is one code or number, and
/// a label in front of it brings punctuation or a number ("Stock Number: 38088",
/// "Ref. 12432", "SKU #42/Blue"), so it never reads as such a list.
fn is_word_list(value: &str) -> bool {
    let words: Vec<&str> = value.split_whitespace().collect();
    words.len() >= MIN_WORD_LIST_WORDS && words.iter().all(|word| is_class_name_like(word))
}

/// An ASCII name as themes and plugins write CSS classes: a letter or `_`, optionally
/// after one `-`, then letters, digits, `-`, `_` and inner dots (`astra-4.13.3`).
fn is_class_name_like(word: &str) -> bool {
    let name = word.strip_prefix('-').unwrap_or(word);
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && !name.ends_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A letterless `title` that the page names its product by passes ([`PageTitleSlots`]); any
/// other letterless `title` is a catalogue number, a date or punctuation the rule read instead.
fn title_checks(title: &str, titles: &PageTitleSlots) -> Vec<PlausibilityCheck> {
    if title.trim().is_empty() {
        return vec![PlausibilityCheck::Blank];
    }
    let no_letter = no_letter_check(title).filter(|_| !titles.name_the_product(title));
    [markup_check(title), no_letter]
        .into_iter()
        .flatten()
        .collect()
}

fn description_checks(fragments: &[String]) -> Vec<PlausibilityCheck> {
    if is_blank_list(fragments) {
        return vec![PlausibilityCheck::Blank];
    }
    fragments
        .iter()
        .find_map(|fragment| markup_check(fragment))
        .into_iter()
        .collect()
}

fn raw_attribute_checks(values: &[String]) -> Vec<PlausibilityCheck> {
    if is_blank_list(values) {
        vec![PlausibilityCheck::Blank]
    } else {
        Vec::new()
    }
}

/// Whether a list field is present and each of its values blank, as a `first` attribute
/// rule yields it when every element it matched is blank. Extraction drops a blank item of
/// an `all` rule, so a list never mixes blank and other values.
fn is_blank_list(values: &[String]) -> bool {
    !values.is_empty() && values.iter().all(|value| value.trim().is_empty())
}

fn price_checks(price: &str) -> Vec<PlausibilityCheck> {
    if price.trim().is_empty() {
        return vec![PlausibilityCheck::Blank];
    }
    [
        length_check(price),
        markup_check(price),
        has_only_zero_digits(price).then_some(PlausibilityCheck::AllZeroDigits),
        availability_text_check(price),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A price that holds no digit and that the ProductListing normalization resolves to an item
/// that is gone: sold out, out of stock, reserved or unavailable. A price on application, such as
/// "POA", resolves to none of them and stays plausible.
fn availability_text_check(price: &str) -> Option<PlausibilityCheck> {
    if price.chars().any(|character| character.is_ascii_digit()) {
        return None;
    }
    let gone = matches!(
        resolved_availability(price),
        Some(
            ListingAvailability::SoldOut
                | ListingAvailability::OutOfStock
                | ListingAvailability::Reserved
                | ListingAvailability::Unavailable
        )
    );
    gone.then_some(PlausibilityCheck::AvailabilityText)
}

fn state_checks(state: &str) -> Vec<PlausibilityCheck> {
    if state.trim().is_empty() {
        return vec![PlausibilityCheck::Blank];
    }
    let mut checks: Vec<PlausibilityCheck> = [
        length_check(state),
        markup_check(state),
        price_text_check(state),
    ]
    .into_iter()
    .flatten()
    .collect();
    // What the normalization recognises, or a schema.org availability it may not resolve, is an
    // availability value whatever its shape.
    if !is_availability_value(state) {
        checks.extend(
            [
                symbols_only_state_check(state),
                link_or_path_check(state),
                class_list_check(state),
            ]
            .into_iter()
            .flatten(),
        );
    }
    checks
}

/// A value without a letter in any script, so CJK, Cyrillic or Greek text passes while `!`,
/// `10-7820`, `2023/11` or `.` do not.
fn no_letter_check(value: &str) -> Option<PlausibilityCheck> {
    (!value.chars().any(char::is_alphabetic)).then_some(PlausibilityCheck::NoLetter)
}

/// A `state` of punctuation or symbols alone, such as `.`, `—`, `✓` or an icon-font glyph. A
/// letterless `state` with a digit stays plausible: a status slot shows a bare amount such as
/// `450` on a live page, and a stock count reads `0` or `1`.
fn symbols_only_state_check(state: &str) -> Option<PlausibilityCheck> {
    (!state.chars().any(char::is_alphanumeric)).then_some(PlausibilityCheck::NoLetter)
}

/// Whether `state` is an availability value: one the ProductListing normalization recognises,
/// whether it resolves it or reads it as no assertion, or a schema.org availability URL in any
/// spelling (`http://schema.org/OnlineOnly`, `https://schema.org/instock`,
/// `https://schema.org/SoldOut/`), as a JSON-LD offer carries it.
fn is_availability_value(state: &str) -> bool {
    let schema_org_availability = regex!(r"(?i)^https?://(?:www\.)?schema\.org/[a-z]+/?$");
    schema_org_availability.is_match(state.trim()) || is_recognised_availability(state)
}

/// The `state` finding of a value that is one URL, path or link ([`is_link_or_path`] with
/// [`LinkReading::State`]). A `state` caller exempts availability values such as
/// `https://schema.org/InStock`.
fn link_or_path_check(value: &str) -> Option<PlausibilityCheck> {
    is_link_or_path(value, LinkReading::State).then_some(PlausibilityCheck::LinkOrPath)
}

/// The `state` finding of a whole class attribute, such as `product-slide mt-6 sold`: a list of
/// names ([`is_word_list`]) with a name no label word reads like, one with a doubled `-` or `_`
/// (`node--promoted`, `ProductCard_sold__x9`); in a lowercase list also a hyphenated or
/// underscored name with a digit (`mt-6`) or two such names (`record-layout-standard
/// image_gallery_has_caption`); or a hyphenated or underscored name beside a word that names a
/// sold or unavailable status (`badge bg-danger sold`). A label such as "Out of stock", "Make an
/// offer" or "Pre-order this item" passes, while a rare lowercase label with two hyphenated words
/// or a hyphenated number, such as "in-store pick-up only", reads as a list. A status the list
/// holds as one of its classes is no label the normalization resolves; a `label_when_present`
/// rule on the marker class reads it. A `state` caller exempts availability values.
fn class_list_check(state: &str) -> Option<PlausibilityCheck> {
    let words = || state.split_whitespace();
    let joined = |word: &&str| word.contains(['-', '_']);
    let doubled = |word: &str| word.contains("--") || word.contains("__");
    let with_digit = |word: &&str| word.contains(|c: char| c.is_ascii_digit());
    let names_unsold_status = |word: &str| {
        matches!(
            resolved_availability(word),
            Some(
                ListingAvailability::SoldOut
                    | ListingAvailability::OutOfStock
                    | ListingAvailability::Unavailable
            )
        )
    };
    let lowercase = !state.contains(|c: char| c.is_ascii_uppercase());
    let reads_like_classes = words().any(doubled)
        || (lowercase
            && (words().filter(joined).any(|word| with_digit(&word))
                || words().filter(joined).count() >= 2))
        || (words().any(|word| joined(&word)) && words().any(names_unsold_status));
    (is_word_list(state) && reads_like_classes).then_some(PlausibilityCheck::WordList)
}

/// The file extensions of an image a link or path may name.
const IMAGE_FILE_EXTENSIONS: &str = "png|jpe?g|gif|svg|webp|avif|bmp|ico";

/// A link or path that ends in an image's or a web page's file name, before a query or fragment.
static FILE_NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r"(?i)\.(?:{IMAGE_FILE_EXTENSIONS}|html?|php|aspx?|jsp)(?:[?#]\S*)?$"
    ))
    .expect("file name regex")
});

static IMAGE_FILE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(r"(?i)\.(?:{IMAGE_FILE_EXTENSIONS})$")).expect("image file regex")
});

/// Whether a URL path ends in an image file name.
pub(crate) fn names_image_file(path: &str) -> bool {
    IMAGE_FILE.is_match(path)
}

/// What a value that may be a link or path stands for, which decides what counts as one.
#[derive(Clone, Copy)]
enum LinkReading {
    /// A `state` label has words and no scheme, leading slash or file extension, so any of them
    /// makes it a link, `tel:` and `data:` links included; a scheme counts only with something
    /// after its colon, so a `Tel:` label is none.
    State,
    /// A product code may carry a colon or a file-like suffix (`Tel:0123`, `12.JPG`, `A12.htm`),
    /// and a dot and a slash (`Inv.nr/17`, `Ref.no/123`), so an identity is a link only as an
    /// absolute, protocol-relative or relative URL, a `javascript:` or `mailto:` link, a host
    /// name with a path (`shop.example/products/x`, `www.shop.de/x`: a top-level domain of at
    /// least three letters or at least three labels), or a file name that comes with a path or
    /// a query (`product.php?id=9685`).
    Identity,
}

/// Whether `value` is one URL, path or link, as a rule reads it from an image's `src`, a link's
/// `href` or a page's canonical link: `https://shop.example/img/cart.png`,
/// `/images/add_to_order.gif` or `javascript:LoadIntoBasket()`, read as `reading` says.
fn is_link_or_path(value: &str, reading: LinkReading) -> bool {
    let link_start =
        regex!(r"(?i)^(?:[a-z][a-z0-9+.\-]*://\S|//\S|\.{0,2}/|(?:javascript|mailto):\S)");
    let value = value.trim();
    if value.contains(char::is_whitespace) {
        return false;
    }
    match reading {
        LinkReading::State => {
            link_start.is_match(value)
                || regex!(r"(?i)^(?:tel|data):\S").is_match(value)
                || FILE_NAME.is_match(value)
        }
        LinkReading::Identity => {
            let host_with_path = regex!(
                r"(?i)^(?:(?:[a-z0-9-]+\.){2,}[a-z]{2,}|[a-z0-9-]+\.[a-z]{3,})(?::[0-9]+)?/"
            );
            link_start.is_match(value)
                || host_with_path.is_match(value)
                || (FILE_NAME.is_match(value) && value.contains(['/', '?']))
        }
    }
}

/// A `state` that names an amount with its currency, such as "£ 1,800 plus VAT" or "Price £113".
/// Availability labels carry no currency marker, and a bare quantity such as "2 in stock" or
/// "Only 1 left" has none either. A value that also carries a status label, such as "Sold for
/// £500", is a status, and one that carries a cart or enquiry action, such as a button that reads
/// "Add to cart £45", is the action the `state` contract allows where a page shows no label: a
/// selector cannot take the action's words without the amount the shop prints beside them.
fn price_text_check(state: &str) -> Option<PlausibilityCheck> {
    (is_price_text(state)
        && !is_cart_or_enquiry_action(state)
        && !is_status_label_beside_amount(state))
    .then_some(PlausibilityCheck::PriceText)
}

/// Whether `state` names a cart or enquiry action, such as "Add to cart", "Buy this piece" or
/// "Enquire or Make an Offer": the `state` contract's stand-in for a label where a page shows none.
pub(crate) fn is_cart_or_enquiry_action(state: &str) -> bool {
    regex!(
        r"(?i)\b(?:add to (?:cart|basket|bag)|buy|[ei]nquire|make an (?:en|in)quiry|add to (?:en|in)quiry|make an offer|in (?:den )?warenkorb|in (?:de )?winkel(?:wagen|mand)|ajouter au panier|lägg i varukorgen|dodaj do koszyka|köp|læg i kurv)\b"
    )
    .is_match(state)
}

/// Whether the ProductListing normalization resolves `state`, or what is left of it once the
/// amount, a dash in place of its cents, and its connectors are taken away ("Sold for £500" and
/// "Verkocht 195,-" leave "Sold" and "Verkocht"), to an availability.
/// The labels are the normalization's, so the exemption cannot drift from what it resolves;
/// the cart and enquiry actions it does not resolve stay with the caller.
fn is_status_label_beside_amount(state: &str) -> bool {
    let amount_and_connectors = regex!(
        r"(?i)[£€$¥₹₩₽₺₪]|\b\d[\d.,]*\b(?:[.,](?:--?|[–—]))?|\b(?:eur|gbp|usd|chf|jpy|cad|aud|nzd|sek|nok|dkk|pln|czk|huf|ron|euros?|pounds?|dollars?|for|at|from)\b|[()\-–—:]"
    );
    resolved_availability(state).is_some()
        || resolved_availability(&amount_and_connectors.replace_all(state, " ")).is_some()
}

/// Whether `text` names an amount with its currency, such as "£ 1,800 plus VAT", "Price £113",
/// "Sold for £500" or a range such as "1.000 bis 1.500 €", or a whole amount with a dash in place
/// of the cents, such as "195,-" or "1250.-", which the ProductListing normalization reads as a
/// price without a currency marker: the amount detector of the `state` check, which the review's
/// page signals reuse to tell that a page shows a price. Unlike the `state` check it ignores
/// status labels, because a price element that says "Sold for £500" still shows a price.
pub(crate) fn is_price_text(text: &str) -> bool {
    let symbol_before = regex!(r"[£€$¥₹₩₽₺₪]\s*\d");
    let symbol_after = regex!(r"\d\s*[£€$¥₹₩₽₺₪円원]");
    let code_before =
        regex!(r"(?i)\b(?:eur|gbp|usd|chf|jpy|cad|aud|nzd|sek|nok|dkk|pln|czk|huf|ron)\s*\d");
    let code_or_word_after = regex!(
        r"(?i)\d\s*(?:eur|gbp|usd|chf|jpy|cad|aud|nzd|sek|nok|dkk|pln|czk|huf|ron|euros?|pounds?|dollars?)\b"
    );
    let labelled = regex!(r"(?i)\b(?:price|prijs|preis|prix|precio|prezzo)\b\W{0,3}\d");
    symbol_before.is_match(text)
        || has_zero_cents_dash_amount(text)
        || symbol_after.is_match(text)
        || code_before.is_match(text)
        || code_or_word_after.is_match(text)
        || labelled.is_match(text)
}

/// Whether `text` holds a whole amount written with a dash in place of the cents, as German, Swiss
/// and Dutch shops print it (`195,-`, `1250.-`, `1.200,–`, `1'250.--`), the way the ProductListing
/// normalization drops that dash before it reads the amount. The dash ends the amount: what follows
/// is the end, a currency or punctuation, or after a space a currency code or word or a lowercase
/// word (`195,- EUR`, `195,- inkl. MwSt.`), never a digit or a letter run into it nor a capitalised
/// word, so a day range (`12.-14. Mai`, `24.- 26.`), an ordinal compound (`2.-Klasse`) or a
/// century range (`Ende 19.- Anfang 20. Jh.`) is no amount.
fn has_zero_cents_dash_amount(text: &str) -> bool {
    regex!(
        r"\d[.,](?:--?|[\u{2013}\u{2014}])(?:\s*(?:$|[^\s\w\-\u{2013}\u{2014}])|\s+(?:\p{Ll}|[A-Z]{3}\b|(?i:euros?|sfr|fr)\b))"
    )
    .is_match(text)
}

/// Compares the primary candidate of each ordered image candidate group, so the same
/// image extracted twice repeats even when its fallback candidates differ.
fn image_checks(images: &[String]) -> Vec<PlausibilityCheck> {
    let mut seen = HashSet::new();
    let repeats_a_value = images
        .iter()
        .filter_map(|group| split_image_candidate_group(group).into_iter().next())
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .any(|image| !seen.insert(image));
    repeats_a_value
        .then_some(PlausibilityCheck::DuplicateValues)
        .into_iter()
        .collect()
}

fn length_check(value: &str) -> Option<PlausibilityCheck> {
    (collapsed_char_count(value) > MAX_LABEL_CHARS).then_some(PlausibilityCheck::TooLong)
}

fn markup_check(value: &str) -> Option<PlausibilityCheck> {
    contains_markup_tokens(value).then_some(PlausibilityCheck::MarkupTokens)
}

/// Characters of `value` with each whitespace run counted as one space and outer
/// whitespace ignored, so markup indentation does not count towards a label's length.
fn collapsed_char_count(value: &str) -> usize {
    let (words, chars) = value
        .split_whitespace()
        .fold((0_usize, 0_usize), |(words, chars), word| {
            (words + 1, chars + word.chars().count())
        });
    chars + words.saturating_sub(1)
}

fn has_only_zero_digits(value: &str) -> bool {
    let mut digits = value.chars().filter(char::is_ascii_digit).peekable();
    digits.peek().is_some() && digits.all(|digit| digit == '0')
}

/// Whether an extracted value still carries CSS rules or script source, as a selector
/// produces when it targets a container holding an inline `<style>` or `<script>` block.
///
/// Description prose is checked too, so each pattern needs script syntax around its
/// keyword: prose says "a dual function (desk and table)" or ends a sentence with
/// "window.". Text extraction starts a new line after it at `<br>` and block boundaries,
/// but inline markup (`window.<b>Height</b>`) or a missing space still runs the next
/// word into it.
pub(crate) fn contains_markup_tokens(value: &str) -> bool {
    contains_css_declaration_block(value)
        || contains_function_source(value)
        || contains_arrow_function(value)
        || contains_member_access(value, "document.")
        || contains_member_access(value, "window.")
}

/// `{ ... }` that holds only `property: value` declarations of CSS properties, so
/// `.x{display:none}` and `{ color: red; font-size: 12px; }` count while catalogue braces such
/// as `{rare}`, `{plus annexes:}` or `{signed: H. V. White, Colonel}` do not: every property
/// is a CSS property ([`is_css_property`]), and its value is not empty.
fn contains_css_declaration_block(value: &str) -> bool {
    let block = regex!(r"\{([^{}]*)\}");
    let declaration = regex!(r"^\s*(-?-?[A-Za-z][A-Za-z0-9-]*)\s*:\s*\S");
    block.captures_iter(value).any(|captures| {
        let mut declarations = captures[1]
            .split(';')
            .filter(|part| !part.trim().is_empty())
            .peekable();
        declarations.peek().is_some()
            && declarations.all(|part| {
                declaration
                    .captures(part)
                    .is_some_and(|property| is_css_property(&property[1].to_ascii_lowercase()))
            })
    })
}

/// Whether `name`, lowercased, is a CSS property as stylesheets and inline styles write them: a
/// vendor-prefixed or custom property, or one of the common properties and property families.
fn is_css_property(name: &str) -> bool {
    const PROPERTIES: [&str; 31] = [
        "display",
        "color",
        "position",
        "top",
        "right",
        "bottom",
        "left",
        "float",
        "clear",
        "width",
        "height",
        "opacity",
        "visibility",
        "overflow",
        "cursor",
        "content",
        "transform",
        "transition",
        "animation",
        "outline",
        "fill",
        "stroke",
        "filter",
        "gap",
        "order",
        "inset",
        "zoom",
        "z-index",
        "line-height",
        "vertical-align",
        "white-space",
    ];
    const FAMILIES: [&str; 19] = [
        "-webkit-",
        "-moz-",
        "-ms-",
        "-o-",
        "--",
        "background",
        "border",
        "margin",
        "padding",
        "font",
        "text-",
        "flex",
        "grid",
        "align-",
        "justify-",
        "box-",
        "min-",
        "max-",
        "letter-spacing",
    ];
    PROPERTIES.contains(&name) || FAMILIES.iter().any(|family| name.starts_with(family))
}

/// `=>` with an arrow function around it: a parameter list before it (`(event) =>`), a
/// body block after it (`=> {`), or one parameter mapped to a call, a member or an index
/// (`item => send(item)`, `e => e.id`). A catalogue writes the arrow between plain facts,
/// as `datiert 1229 => 1823`, which is none of them.
fn contains_arrow_function(value: &str) -> bool {
    regex!(r"\)\s*=>|=>\s*\{|[A-Za-z_$][A-Za-z0-9_$]*\s*=>\s*[A-Za-z_$][A-Za-z0-9_$]*(?:\(|\[|\.[A-Za-z_$])")
        .is_match(value)
}

/// `function`, an optional name and a parameter list followed by a body, as in
/// `function(){` or `function track(event) {`; prose such as "its original function
/// (as a desk)" has no body brace after the parentheses.
///
/// The regex engine matches in linear time, so page text that repeats
/// `functionfunction…` cannot hold the scraper the way a name scan from every
/// occurrence would.
fn contains_function_source(value: &str) -> bool {
    regex!(r"function\s*(?:[A-Za-z_$][A-Za-z0-9_$]*)?\s*\([^)]*\)\s*\{").is_match(value)
}

/// `token` followed by a member name and then by script syntax (`.`, `(`, `[`, `;` or
/// an assignment), as in `window.dataLayer.push` or `document.cookie;`. Prose ends a
/// sentence there instead: `stained glass window. Circa 1880`, `window.` and a new line,
/// or `window.Height 40 cm` where inline markup or a missing space joined the words.
fn contains_member_access(value: &str, token: &str) -> bool {
    value.match_indices(token).any(|(index, _)| {
        let rest = &value[index + token.len()..];
        let after_member = skip_identifier(rest);
        after_member.len() < rest.len()
            && (after_member.starts_with(['.', '(', '[', ';'])
                || after_member.trim_start().starts_with('='))
    })
}

/// `value` after a leading script identifier, or `value` itself when it starts with none.
fn skip_identifier(value: &str) -> &str {
    if !value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$') {
        return value;
    }
    value.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use super::PlausibilityCheck::{
        AllZeroDigits, AvailabilityText, Blank, DuplicateValues, InvalidIdentifier, LinkOrPath,
        MarkupTokens, NoLetter, PriceText, TooLong, WordList,
    };
    use super::PlausibilityField::{
        Description, Images, Price, PriceEstimateMax, RawAttribute, SourceListingId, State, Title,
    };
    use super::*;
    use crate::scraper::css_selector::raw_attribute_registry::registered_definitions;
    use crate::scraper::css_selector::rule::IMAGE_CANDIDATE_SEPARATOR;

    fn plausible() -> RawExtractedProduct {
        RawExtractedProduct {
            source_listing_id: "SKU-42".to_owned(),
            title: Some("Biedermeier Chair".to_owned()),
            description: vec!["Walnut veneer, circa 1830.".to_owned()],
            price: Some("£1,250".to_owned()),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some("In stock".to_owned()),
            images: vec!["/a.jpg".to_owned(), "/b.jpg".to_owned()],
            raw_attributes: Default::default(),
        }
    }

    fn finding(field: PlausibilityField, check: PlausibilityCheck) -> PlausibilityFinding {
        PlausibilityFinding::new(field, check)
    }

    /// The findings of `raw` on a page that shows no letterless name.
    fn findings_of(raw: &RawExtractedProduct) -> PlausibilityFindings {
        PlausibilityFindings::of(raw, &PageTitleSlots::default())
    }

    mod plausible_extraction {
        use super::*;

        #[rstest::rstest]
        #[case("Pair of George III candlesticks, 1793")]
        #[case("Lot 57-8150: Bronze figure")]
        #[case("Kaiserreich 10 Mark 1873 A")]
        #[case("伊万里 色絵 大皿")]
        #[case("Икона Казанской Богоматери")]
        #[case("Πήλινο αγγείο")]
        #[case("1 Kreuzer")]
        fn should_accept_a_title_with_a_letter_in_any_script(#[case] title: &str) {
            let mut raw = plausible();
            raw.title = Some(title.to_owned());

            assert!(findings_of(&raw).is_empty(), "{title}");
        }

        #[rstest::rstest]
        #[case("Sold")]
        #[case("Verkauft")]
        #[case("売り切れ")]
        #[case("Нет в наличии")]
        #[case("In den Warenkorb")]
        #[case("2 in stock")]
        #[case("https://schema.org/InStock")]
        #[case("http://schema.org/OutOfStock")]
        #[case("https://schema.org/Discontinued")]
        #[case("http://schema.org/OnlineOnly")]
        #[case("https://schema.org/InStoreOnly")]
        #[case("https://schema.org/instock")]
        #[case("https://schema.org/SoldOut/")]
        #[case("N/A")]
        #[case("Tel:")]
        #[case("Tel: 0123 456")]
        fn should_accept_a_state_label_with_a_letter_that_is_no_link_or_path(#[case] state: &str) {
            let mut raw = plausible();
            raw.state = Some(state.to_owned());

            assert!(findings_of(&raw).is_empty(), "{state}");
        }

        /// A status slot shows a bare amount on a live page, and a stock count is a number.
        #[rstest::rstest]
        #[case("450")]
        #[case("0")]
        #[case("1")]
        fn should_accept_a_letterless_state_with_a_digit(#[case] state: &str) {
            let mut raw = plausible();
            raw.state = Some(state.to_owned());

            assert!(findings_of(&raw).is_empty(), "{state}");
        }

        #[test]
        fn should_report_nothing_when_every_field_is_plausible() {
            assert!(findings_of(&plausible()).is_empty());
        }

        #[test]
        fn should_accept_a_free_text_state_and_a_price_on_application_label() {
            let mut raw = plausible();
            raw.state = Some("Viewing by appointment only.".to_owned());
            raw.price = Some(
                "POA – Please \n\n   contact us\n\nif you are interested in this product."
                    .to_owned(),
            );

            assert!(findings_of(&raw).is_empty());
        }

        #[test]
        fn should_accept_an_absent_price_and_a_price_with_a_non_zero_digit() {
            let mut raw = plausible();
            raw.price = None;
            raw.price_estimate_min = Some("Regular price £0.00 Sale price £450".to_owned());

            assert!(findings_of(&raw).is_empty());
        }

        #[test]
        fn should_accept_a_price_range_when_the_price_states_one() {
            for range in [
                "€ 1.000 – 1.500",
                "€1.250 - €2.500",
                "1.000 bis 1.500 €",
                "from £1,200 to £1,500",
                "1,000円～1,500円",
            ] {
                let mut raw = plausible();
                raw.price = Some(range.to_owned());

                assert!(findings_of(&raw).is_empty(), "{range}");
                assert!(is_price_text(range), "{range}");
            }
        }

        #[test]
        fn should_accept_a_state_and_price_of_exactly_label_length() {
            let mut raw = plausible();
            raw.state = Some(format!("  {}  ", "s".repeat(MAX_LABEL_CHARS)));
            raw.price = Some(format!("£1{}", " 0".repeat((MAX_LABEL_CHARS - 2) / 2)));

            assert_eq!(
                raw.state.as_deref().map(collapsed_char_count),
                Some(MAX_LABEL_CHARS)
            );
            assert_eq!(
                raw.price.as_deref().map(collapsed_char_count),
                Some(MAX_LABEL_CHARS)
            );
            assert!(findings_of(&raw).is_empty());
        }

        /// Text extraction starts a new line after "window." or "document." at a `<br>`
        /// or a paragraph break, while inline markup or a missing space leaves
        /// `window.Dimensions`; prose also says "function (". None of it is script source.
        #[test]
        fn should_accept_description_prose_that_mentions_window_document_or_function() {
            let mut raw = plausible();
            raw.description = vec![
                "Leaded glass from a bay window.\nHeight 40 cm".to_owned(),
                "Sold with the original purchase document.\nProvenance: private collection"
                    .to_owned(),
                "Serves a dual function (library steps and chair). Original glass {rare}"
                    .to_owned(),
                "Fits a window.Dimensions: 30 x 20 cm".to_owned(),
            ];

            assert!(findings_of(&raw).is_empty());
        }

        /// Catalogue text from beyreuther.de and pahor.at (#3162): an arrow between two dates
        /// and braces that name annexes or a signature are item facts, not script or CSS.
        #[test]
        fn should_accept_catalogue_arrows_and_braces_in_a_description() {
            let mut raw = plausible();
            raw.description = vec![
                "Kilidsch, datiert 1229 => 1823".to_owned(),
                "Folded map {plus annexes:} in original covers".to_owned(),
                "Route Berlin => Paris, {rare}".to_owned(),
                "in depth. {signed: H. V. WHITE, Colonel, G.S.C., AC of S, G-2}.".to_owned(),
                "{Note: see plate 3}".to_owned(),
                "Ratio 2:1 {: } and {:}".to_owned(),
            ];

            assert!(findings_of(&raw).is_empty());
        }

        /// Identities captured from real shops and fixtures: codes, numbers, URLs and
        /// labelled references, none a list of class-like words.
        #[rstest::rstest]
        #[case::post_id("13892")]
        #[case::leading_zero("04590")]
        #[case::prefixed_post_id("post-51040")]
        #[case::ecwid_id("p807376735")]
        #[case::dated_code("2025-0219-03")]
        #[case::range("22234-22238")]
        #[case::marhamchurch_reference("#Marh3682")]
        #[case::inventory_number_with_slash("17/203")]
        #[case::labelled_inventory_number("Inventarnr. 17/203")]
        #[case::code_with_a_colon("Tel:0123")]
        #[case::code_with_a_scheme_like_prefix("DATA:42")]
        #[case::code_with_an_image_suffix("12.JPG")]
        #[case::code_with_a_page_suffix("A12.htm")]
        #[case::dotted_inventory_number_with_slash("Inv.nr/17")]
        #[case::dotted_reference_with_slash("Ref.no/123")]
        #[case::labelled_with_nbsp("Artikel-Nr:\u{a0}02092")]
        #[case::labelled_stock_number("Stock Number: 38088")]
        #[case::labelled_reference("Ref. 12432")]
        #[case::label_and_code("Ref A12")]
        #[case::dash_separated_label("Stock - A123")]
        #[case::lot_number("Lot 12 A")]
        #[case::spaced_sku("SKU  #42/Blue")]
        #[case::composite_label("Style Japonism, Chinoiserie / Ref.12432")]
        fn should_accept_identifiers_and_labelled_references(#[case] identity: &str) {
            let mut raw = plausible();
            raw.source_listing_id = identity.to_owned();

            assert!(findings_of(&raw).is_empty());
        }
    }

    mod rejecting_findings {
        use super::*;

        /// Titles captured in production for #2880 from galerie3.com, felixjud.com and
        /// castle-close-antiques.com.
        #[rstest::rstest]
        #[case("!")]
        #[case("10-7820")]
        #[case("1.3.12.10.25")]
        #[case("2023/11")]
        #[case("2024_2")]
        #[case("24.12.2025")]
        #[case("3202/2950")]
        fn should_reject_a_title_without_a_letter(#[case] title: &str) {
            let mut raw = plausible();
            raw.title = Some(title.to_owned());

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(Title, NoLetter)], "{title}");
            assert!(findings.rejects_candidate(), "{title}");
        }

        /// #3159: a product named by digits alone, which the page repeats in its heading and
        /// its image's alt text, is captured; the same title on a page that shows it once is
        /// still a catalogue number in the title slot.
        #[test]
        fn should_accept_a_letterless_title_only_where_the_page_names_the_product_by_it() {
            let mut raw = plausible();
            raw.title = Some("1973".to_owned());
            let named = PageTitleSlots::of(&scraper::Html::parse_document(
                "<h1>1973</h1><img src='/a.jpg' alt='1973'>",
            ));
            let shown_once = PageTitleSlots::of(&scraper::Html::parse_document(
                "<h1>1973</h1><img alt='Vase'>",
            ));

            assert!(PlausibilityFindings::of(&raw, &named).is_empty());
            assert_eq!(
                PlausibilityFindings::of(&raw, &shown_once).as_slice(),
                [finding(Title, NoLetter)]
            );
        }

        /// States captured in production for #2876 from isis-books.nl, ca-collecting.com,
        /// coiny-joe.at and bryandouglas.co.uk.
        #[rstest::rstest]
        #[case("https://www.isis-books.nl/img/winkelwagen.png", &[LinkOrPath])]
        #[case(".", &[NoLetter])]
        #[case("javascript:LoadIntoBasket()", &[LinkOrPath])]
        #[case("/images/add_to_order.gif", &[LinkOrPath])]
        #[case("img/cart.png?v=2", &[LinkOrPath])]
        #[case("../basket.php", &[LinkOrPath])]
        #[case("//cdn.shop.example/add.svg", &[LinkOrPath])]
        #[case("/", &[NoLetter, LinkOrPath])]
        #[case("-", &[NoLetter])]
        #[case("—", &[NoLetter])]
        #[case("✓", &[NoLetter])]
        #[case("●", &[NoLetter])]
        #[case("\u{e600}", &[NoLetter])]
        #[case("tel:+441234567", &[LinkOrPath])]
        fn should_reject_a_state_without_a_letter_or_that_is_a_link_or_path(
            #[case] state: &str,
            #[case] checks: &[PlausibilityCheck],
        ) {
            let mut raw = plausible();
            raw.state = Some(state.to_owned());

            let findings = findings_of(&raw);

            let expected: Vec<_> = checks.iter().map(|check| finding(State, *check)).collect();
            assert_eq!(findings.as_slice(), expected, "{state}");
            assert!(findings.rejects_candidate(), "{state}");
            assert!(findings.blocks_approval(), "{state}");
        }

        #[test]
        fn should_reject_a_state_longer_than_a_label() {
            let mut raw = plausible();
            raw.state = Some("word ".repeat(30));

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(State, TooLong)]);
            assert!(findings.rejects_candidate());
        }

        #[test]
        fn should_report_a_state_that_reads_a_price() {
            for price in [
                "£ 1,800 plus VAT",
                "€ 75",
                "Price £113",
                "$4,800",
                "1.250,00 EUR",
                "GBP 265",
                "75 euro",
                "Prijs: 95",
                "€ 1.000 – 1.500",
                "1.000 bis 1.500 €",
                "700円",
                "195,-",
                "1250.-",
                "1.200,-",
                "1.250,–",
                "1'250.--",
                "€ 195,-",
                "195,- EUR",
                "195,- Euro",
                "1250.- Fr.",
                "195,- inkl. MwSt.",
                "1.200,- (differenzbesteuert)",
                "2490,-€",
            ] {
                let mut raw = plausible();
                raw.state = Some(price.to_owned());

                let findings = findings_of(&raw);

                assert_eq!(findings.as_slice(), [finding(State, PriceText)], "{price}");
            }
        }

        /// A dash ends a whole amount only where nothing but a currency, punctuation, a word after
        /// a space or the end follows it; a day range, an ordinal compound, a date or a reference
        /// is no amount.
        #[rstest::rstest]
        #[case("12.-14. Mai")]
        #[case("24.- 26. Oktober")]
        #[case("2.-Klasse")]
        #[case("100,-200")]
        #[case("Art.-Nr. 12")]
        #[case("2023-11-24")]
        #[case("24.11.2026")]
        #[case("Mo.-Fr. 10-18 Uhr")]
        #[case("Sold")]
        #[case("Lot 57-8150")]
        #[case("Ende 19.- Anfang 20. Jh.")]
        #[case("Mitte 18.- Ende 19. Jahrhundert")]
        fn should_not_read_other_dashes_or_dates_as_an_amount(#[case] text: &str) {
            assert!(!is_price_text(text), "{text}");
        }

        #[test]
        fn should_take_a_status_label_or_a_cart_action_next_to_a_price_for_a_state() {
            for state in [
                "Sold for £500",
                "In stock £45",
                "Verkocht - € 75",
                "Reserved £1,200",
                "Gereserveerd € 450",
                "Vendu 300 EUR",
                "Add to cart £45.00",
                "Buy now - £1,800",
                "Enquire about this item (£450)",
                "In winkelwagen € 95",
                "Verkocht 195,-",
                "Make an inquiry £450",
                "Köp 450 kr",
            ] {
                let mut raw = plausible();
                raw.state = Some(state.to_owned());

                assert!(findings_of(&raw).is_empty(), "{state}");
            }
        }

        /// The noun "enquiry" names an enquiry form, not an action the `state` contract accepts:
        /// the amount beside it stays price text.
        #[rstest::rstest]
        #[case::price("Price: £795")]
        #[case::enquiry_after_the_amount("£450 Enquiry")]
        #[case::inquiry_before_the_amount("Inquiry £450")]
        #[case::send_enquiry("Send enquiry £1,250")]
        fn should_report_price_text_in_a_state_without_rejecting_the_candidate(
            #[case] state: &str,
        ) {
            let mut raw = plausible();
            raw.state = Some(state.to_owned());

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(State, PriceText)]);
            assert!(!findings.rejects_candidate());
            assert!(findings.blocks_approval());
        }

        #[test]
        fn should_accept_availability_labels_quantities_and_cart_or_enquiry_actions_as_state() {
            for state in [
                "Sold",
                "POA",
                "Price on application",
                "Reserved",
                "In stock",
                "Only 1 left",
                "2 in stock",
                "Verkocht",
                "https://schema.org/InStock",
                "Add to cart",
                "Buy this piece",
                "Enquire by Email",
                "I'd like to buy this",
                "Enquire or Make an Offer",
                "Out of stock",
                "Add to basket",
                "In den Warenkorb",
                "Make an offer",
                "In stock now",
                "Pre-order this item",
                "Available for pick-up only",
                "Ex-display model available",
                "E-mail for price",
                "Kontakt per E-Mail",
                "COVID-19 delivery delays apply",
                "pre-order this item",
                "in-store only item",
                "available for pick-up only",
                "framed a4 print",
            ] {
                let mut raw = plausible();
                raw.state = Some(state.to_owned());

                assert!(findings_of(&raw).is_empty(), "{state}");
            }
        }

        #[rstest::rstest]
        #[case::drupal_node(
            "node node--type-product node--promoted node--view-mode-full product sold"
        )]
        #[case::utility_classes("product-slide mt-6 sold")]
        #[case::gallery_flag(
            "clearwithin record-layout-standard artwork unavailable image_gallery_has_caption"
        )]
        #[case::badge_beside_a_status("badge bg-danger sold")]
        #[case::label_beside_a_status("label label-danger sold")]
        #[case::css_modules("ProductCard_root__a1B2c ProductCard_sold__x9 sold")]
        #[case::styled_components("sc-bdVaJa kVxKzY sold")]
        fn should_reject_a_state_that_reads_a_class_attribute(#[case] state: &str) {
            let mut raw = plausible();
            raw.state = Some(state.to_owned());

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(State, WordList)]);
            assert!(findings.rejects_candidate());
            assert!(findings.blocks_approval());
        }

        #[test]
        fn should_reject_a_state_one_character_longer_than_a_label() {
            let mut raw = plausible();
            raw.state = Some("s".repeat(MAX_LABEL_CHARS + 1));

            assert_eq!(findings_of(&raw).as_slice(), [finding(State, TooLong)]);
        }

        #[test]
        fn should_reject_script_source_in_a_description() {
            for script in [
                "function(){ track() }",
                "function trackView (event) { return 1 }",
                "items.forEach(item => send(item))",
                "items.map(e => e.id)",
                "onLoad((event) => track(event))",
                "const init = async () => {}",
                "rows.filter(row=>row[0])",
                ".x{display:none}",
                "{ color: red; font-size: 12px; }",
                "@media (max-width: 600px) { .badge { display: none !important } }",
                ".hero{-webkit-transform:none;background:url(http://x.example/a.png)}",
                "window.dataLayer = window.dataLayer || []",
                "window.Shopify.theme",
                "document.getElementById('price')",
                "document.cookie;",
                "var track = function\n(event)\n{ send(event) }",
                "async function $load_2 ( ) {}",
            ] {
                let mut raw = plausible();
                raw.description = vec![format!("Walnut veneer. {script}")];

                assert_eq!(
                    findings_of(&raw).as_slice(),
                    [finding(Description, MarkupTokens)],
                    "{script}"
                );
            }
        }

        /// Scanning a function name from every `function` occurrence takes minutes on
        /// this text; the check must stay linear in the length of the page's text.
        #[test]
        fn should_check_a_description_that_repeats_function_in_linear_time() {
            let repeated = "function".repeat(32 * 1024);
            let mut raw = plausible();
            raw.description = vec![repeated.clone()];

            assert!(findings_of(&raw).is_empty());

            raw.description = vec![format!("{repeated} track(event) {{ send(event) }}")];

            assert_eq!(
                findings_of(&raw).as_slice(),
                [finding(Description, MarkupTokens)]
            );
        }

        #[test]
        fn should_reject_inline_css_or_script_in_state_price_or_description() {
            let mut raw = plausible();
            raw.state = Some("Sold .badge { color: red; }".to_owned());
            raw.price = Some("POA .x{display:none}".to_owned());
            raw.description = vec!["Oak".to_owned(), "window.dataLayer.push({})".to_owned()];

            let findings = findings_of(&raw);

            assert_eq!(
                findings.as_slice(),
                [
                    finding(Description, MarkupTokens),
                    finding(Price, MarkupTokens),
                    finding(State, MarkupTokens),
                ]
            );
            assert!(findings.rejects_candidate());
        }

        #[test]
        fn should_reject_an_identity_that_cannot_be_captured() {
            let mut raw = plausible();
            raw.source_listing_id = "x".repeat(513);

            let findings = findings_of(&raw);

            assert_eq!(
                findings.as_slice(),
                [finding(SourceListingId, InvalidIdentifier)]
            );
            assert!(findings.rejects_candidate());
        }
    }

    mod rank_lowering_findings {
        use super::*;

        #[test]
        fn should_lower_rank_for_a_zero_price_and_a_blank_estimate() {
            let mut raw = plausible();
            raw.price = Some("£0.00".to_owned());
            raw.price_estimate_max = Some(" ".to_owned());

            let findings = findings_of(&raw);

            assert_eq!(
                findings.as_slice(),
                [
                    finding(Price, AllZeroDigits),
                    finding(PriceEstimateMax, Blank)
                ]
            );
            assert!(!findings.rejects_candidate());
            assert_eq!(findings.rank_penalty(), 2);
        }

        #[test]
        fn should_flag_a_price_that_is_the_label_of_a_sold_or_unavailable_item() {
            for label in [
                "Sold",
                "SOLD",
                "Out of stock",
                "Reserved",
                "Nicht verfügbar",
            ] {
                let mut raw = plausible();
                raw.price = Some(label.to_owned());

                let findings = findings_of(&raw);

                assert_eq!(
                    findings.as_slice(),
                    [finding(Price, AvailabilityText)],
                    "{label}"
                );
                assert!(findings.blocks_approval(), "{label}");
                assert!(!findings.rejects_candidate(), "{label}");
            }
            for price in [
                "POA",
                "Price on application",
                "Sold for £500",
                "£1,250",
                "Enquire",
            ] {
                let mut raw = plausible();
                raw.price = Some(price.to_owned());

                assert!(findings_of(&raw).is_empty(), "{price}");
            }
        }

        #[test]
        fn should_lower_rank_for_a_price_longer_than_a_label() {
            let mut raw = plausible();
            raw.price = Some("£1,250 ".repeat(20));

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(Price, TooLong)]);
            assert_eq!(findings.rank_penalty(), 1);
        }

        #[test]
        fn should_lower_rank_when_every_image_appears_twice() {
            let mut raw = plausible();
            raw.images = vec![
                "/a.jpg".to_owned(),
                "/b.jpg".to_owned(),
                "/a.jpg".to_owned(),
                "/b.jpg ".to_owned(),
            ];

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(Images, DuplicateValues)]);
            assert_eq!(findings.rank_penalty(), 1);
        }

        #[test]
        fn should_lower_rank_when_an_image_repeats_with_other_fallback_candidates() {
            let mut raw = plausible();
            raw.images = vec![
                format!("/a.jpg{IMAGE_CANDIDATE_SEPARATOR}/a-300x300.jpg"),
                format!("/a.jpg{IMAGE_CANDIDATE_SEPARATOR}/a-600x600.jpg"),
                format!("/b.jpg{IMAGE_CANDIDATE_SEPARATOR}/a-300x300.jpg"),
            ];

            assert_eq!(
                findings_of(&raw).as_slice(),
                [finding(Images, DuplicateValues)]
            );
        }
    }

    mod report_only_findings {
        use super::*;

        /// Every field is optional: a page that leaves its title or state empty is captured without
        /// it, and an approval may rest on such a page.
        #[test]
        fn should_report_a_blank_title_or_state_without_rejecting_or_blocking() {
            let mut raw = plausible();
            raw.title = Some(" \n".to_owned());
            raw.state = Some("\u{a0}".to_owned());

            let findings = findings_of(&raw);

            assert_eq!(
                findings.as_slice(),
                [finding(Title, Blank), finding(State, Blank)]
            );
            assert!(!findings.rejects_candidate());
            assert!(!findings.blocks_approval());
        }

        /// A page without a title or state rule, or whose rule matched nothing, reports nothing.
        #[test]
        fn should_report_nothing_for_a_missing_title_or_state() {
            let mut raw = plausible();
            raw.title = None;
            raw.state = None;

            assert!(findings_of(&raw).is_empty());
        }

        /// A blank identity is captured under the hash of the page's URL, so it blocks no approval.
        #[test]
        fn should_report_a_blank_identity_before_the_url_hash_fallback() {
            let mut raw = plausible();
            raw.source_listing_id = "  ".to_owned();

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(SourceListingId, Blank)]);
            assert!(!findings.rejects_candidate());
            assert!(!findings.blocks_approval());
            assert_eq!(findings.rank_penalty(), 0);
            assert_eq!(findings.rejection_reason(), None);
        }

        /// A whole class attribute differs per product through its post id and tags, so
        /// the cross-page checks pass it; its shape gives it away.
        #[rstest::rstest]
        #[case::vauclair_body_class(
            "portfolio-template-default single single-portfolio postid-13803 stretched rtl_columns av-curtain-numeric helvetica neue-websave helvetica_neue  cookies-not-set post-type-portfolio post_tag-angleterre post_tag-dragon post_tag-tabouret portfolio_entries-ceramiques portfolio_entries-mobilier portfolio_entries-nouveautes avia-responsive-images-support av-recaptcha-enabled av-google-badge-hide"
        )]
        #[case::short_body_class(
            "wp-singular products-template-default single single-products postid-51040 wp-theme-collinge-antiques"
        )]
        #[case::versioned_plugin_class(
            "wp-singular product-template-default single single-product postid-8721 wp-theme-salient woocommerce js-comp-ver-8.7.3 vc_responsive"
        )]
        #[case::three_classes("single single-product postid-8721")]
        #[case::phrase("Price on application")]
        fn should_report_an_identity_that_lists_words(#[case] identity: &str) {
            let mut raw = plausible();
            raw.source_listing_id = identity.to_owned();

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(SourceListingId, WordList)]);
            assert!(!findings.rejects_candidate());
            assert_eq!(findings.rank_penalty(), 0);
        }

        /// A rule on the canonical link or `og:url` yields the page URL, as Vauclair's and
        /// HaresFur's did: listings captured under it keep updating, but no new schema may
        /// introduce it.
        #[rstest::rstest]
        #[case::canonical_url("https://galerie-vauclair.fr/portfolio-item/atelier-grenet/")]
        #[case::og_url("https://shop.example/products/j054-tea-bowl")]
        #[case::protocol_relative("//shop.example/products/j054-tea-bowl")]
        #[case::path("/products/demetre-chiparus-venetian-lady-9685")]
        #[case::page_file("product.php?id=9685")]
        #[case::host_without_scheme("shop.example/products/j054-tea-bowl")]
        #[case::subdomain_without_scheme("shop.example.com/p/1")]
        #[case::two_letter_domain_with_www("www.shop.de/p/1")]
        #[case::image_src("https://cdn.shop.example/images/j054.jpg")]
        fn should_report_an_identity_that_is_a_link_or_path_and_block_its_approval(
            #[case] identity: &str,
        ) {
            let mut raw = plausible();
            raw.source_listing_id = identity.to_owned();

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(SourceListingId, LinkOrPath)]);
            assert!(!findings.rejects_candidate());
            assert_eq!(findings.rank_penalty(), 0);
            assert!(findings.blocks_approval());
        }

        /// A `first` attribute rule whose every match is blank yields its blank, which the
        /// check reports for these optional fields without affecting selection.
        #[test]
        fn should_report_a_blank_description_and_raw_attribute() {
            let mut raw = plausible();
            raw.description = vec!["\u{a0}".to_owned()];
            raw.raw_attributes = [
                ("rawMaterial".to_owned(), vec!["Oak".to_owned()]),
                ("rawYear".to_owned(), vec![String::new()]),
            ]
            .into();

            let findings = findings_of(&raw);

            assert_eq!(
                findings.as_slice(),
                [
                    finding(Description, Blank),
                    finding(RawAttribute("rawYear".to_owned()), Blank)
                ]
            );
            assert!(!findings.rejects_candidate());
            assert_eq!(findings.rank_penalty(), 0);
            assert!(findings.blocks_approval());
            assert_eq!(
                findings.to_string(),
                "`description` is blank; `rawYear` is blank"
            );
        }

        #[test]
        fn should_report_nothing_for_a_description_and_raw_attributes_left_empty() {
            let mut raw = plausible();
            raw.description = Vec::new();
            raw.raw_attributes = [("rawMaterial".to_owned(), vec!["Oak".to_owned()])].into();

            assert!(findings_of(&raw).is_empty());
        }
    }

    mod price_text_on_most_states {
        use super::*;

        fn pages(states: &[&str]) -> Vec<PlausibilityFindings> {
            states
                .iter()
                .map(|state| {
                    let mut raw = plausible();
                    raw.state = Some((*state).to_owned());
                    findings_of(&raw)
                })
                .collect()
        }

        #[rstest::rstest]
        #[case::every_page(&["2 800 €", "195,-", "£795.00"])]
        #[case::most_pages(&["2 800 €", "Sold", "195,-"])]
        #[case::three_of_five(&["€100.00", "Sold", "€85.00", "In stock", "€40.00"])]
        fn should_find_price_text_on_most_states(#[case] states: &[&str]) {
            assert!(
                price_text_on_most_states(&pages(states), MIN_PRICE_TEXT_STATE_PAGES),
                "{states:?}"
            );
        }

        /// One odd page, or price text on no more than half the pages, such as a status slot whose
        /// review pages include as many sold pages, is a page variant the finding reports.
        #[rstest::rstest]
        #[case::one_of_three(&["2 800 €", "Sold", "In stock"])]
        #[case::half(&["2 800 €", "Sold", "195,-", "Reserved"])]
        #[case::the_only_page(&["2 800 €"])]
        #[case::none(&["Sold", "In stock"])]
        #[case::no_page(&[])]
        fn should_not_find_price_text_on_most_states(#[case] states: &[&str]) {
            assert!(
                !price_text_on_most_states(&pages(states), MIN_PRICE_TEXT_STATE_PAGES),
                "{states:?}"
            );
        }

        /// An approval's floor of one page counts the only page, but still asks for more than
        /// half of the pages.
        #[rstest::rstest]
        #[case::the_only_page(&["2 800 €"], true)]
        #[case::one_of_two(&["2 800 €", "In stock"], false)]
        #[case::none(&["In stock"], false)]
        fn should_count_the_only_page_with_a_floor_of_one(
            #[case] states: &[&str],
            #[case] expected: bool,
        ) {
            assert_eq!(
                price_text_on_most_states(&pages(states), 1),
                expected,
                "{states:?}"
            );
        }
    }

    mod approval {
        use super::*;

        #[test]
        fn should_keep_approval_open_when_only_an_image_repeats() {
            let mut raw = plausible();
            raw.images = vec![
                "/a.jpg".to_owned(),
                "/b.jpg".to_owned(),
                "/a.jpg".to_owned(),
            ];

            let findings = findings_of(&raw);

            assert_eq!(findings.as_slice(), [finding(Images, DuplicateValues)]);
            assert!(!findings.blocks_approval());
        }

        #[test]
        fn should_block_approval_with_any_other_finding_beside_a_repeated_image() {
            let mut raw = plausible();
            raw.images = vec!["/a.jpg".to_owned(), "/a.jpg".to_owned()];
            raw.price = Some("£0.00".to_owned());

            assert!(findings_of(&raw).blocks_approval());
        }
    }

    mod serialization {
        use super::*;

        /// Findings stored before the field name was checked on read: every core field and
        /// the raw attribute keys the schema matrix named. They must keep reading.
        #[rstest::rstest]
        #[case::identity("source_listing_id", SourceListingId)]
        #[case::title("title", Title)]
        #[case::description("description", Description)]
        #[case::price("price", Price)]
        #[case::estimate_min("price_estimate_min", PlausibilityField::PriceEstimateMin)]
        #[case::estimate_max("price_estimate_max", PriceEstimateMax)]
        #[case::state("state", State)]
        #[case::images("images", Images)]
        #[case::material("rawMaterial", RawAttribute("rawMaterial".to_owned()))]
        #[case::year("rawYear", RawAttribute("rawYear".to_owned()))]
        fn should_keep_reading_a_stored_finding(
            #[case] name: &str,
            #[case] field: PlausibilityField,
        ) {
            let stored = serde_json::json!({ "field": name, "check": "BLANK" });

            assert_eq!(
                serde_json::from_value::<PlausibilityFinding>(stored)
                    .unwrap_or_else(|error| panic!("{name} must deserialize: {error}")),
                finding(field, Blank)
            );
        }

        #[rstest::rstest]
        #[case::unknown_key("rawUnknown")]
        #[case::wrong_case("rawmaterial")]
        #[case::camel_core_field("sourceListingId")]
        #[case::empty("")]
        fn should_reject_a_stored_finding_with_an_unknown_field_name(#[case] name: &str) {
            let stored = serde_json::json!({ "field": name, "check": "BLANK" });

            let error = serde_json::from_value::<PlausibilityFinding>(stored)
                .expect_err("an unregistered name must not read as a raw attribute");

            assert!(
                error.to_string().contains("registered raw attribute key"),
                "{error}"
            );
        }

        #[test]
        fn should_serialize_findings_with_schema_field_names_and_stable_check_codes() {
            let mut raw = plausible();
            raw.source_listing_id = "single single-product postid-8721".to_owned();
            raw.price_estimate_min = Some("0".to_owned());

            assert_eq!(
                serde_json::to_value(findings_of(&raw))
                    .unwrap_or_else(|error| panic!("findings must serialize: {error}")),
                serde_json::json!([
                    { "field": "source_listing_id", "check": "WORD_LIST" },
                    { "field": "price_estimate_min", "check": "ALL_ZERO_DIGITS" }
                ])
            );
        }

        /// The schema matrix, stored with its review, names a raw attribute's finding by the
        /// key its rule has in the matrix, so the review console shows it next to that rule.
        /// Every registered key reads back as that raw attribute, not as a core field.
        #[test]
        fn should_name_a_raw_attribute_by_its_key_and_read_every_field_back() {
            let core_fields = [
                SourceListingId,
                Title,
                Description,
                Price,
                PlausibilityField::PriceEstimateMin,
                PriceEstimateMax,
                State,
                Images,
            ];
            let raw_attributes = registered_definitions()
                .map(|(_, definition)| RawAttribute(definition.key.to_owned()));

            for field in core_fields.into_iter().chain(raw_attributes) {
                let finding = finding(field.clone(), Blank);
                let stored = serde_json::to_value(&finding)
                    .unwrap_or_else(|error| panic!("{field:?} must serialize: {error}"));

                assert_eq!(
                    stored,
                    serde_json::json!({ "field": field.as_str(), "check": "BLANK" })
                );
                assert_eq!(
                    serde_json::from_value::<PlausibilityFinding>(stored)
                        .unwrap_or_else(|error| panic!("{field:?} must deserialize: {error}")),
                    finding
                );
            }
        }
    }

    /// One list of image extensions serves the identity, `state` and review checks.
    #[rstest::rstest]
    #[case::jpeg("/images/j054.JPEG", true)]
    #[case::svg("/a/b.svg", true)]
    #[case::page("/products/j054.html", false)]
    #[case::no_extension("/products/j054", false)]
    fn should_tell_an_image_file_name_from_another_path(#[case] path: &str, #[case] image: bool) {
        assert_eq!(names_image_file(path), image);
    }

    /// A `state` keeps reading a `tel:` link or a file name as a link, while an identity keeps
    /// them as codes.
    #[rstest::rstest]
    #[case::tel_link("tel:0123", true, false)]
    #[case::image_file("12.JPG", true, false)]
    #[case::dotted_code("Inv.nr/17", false, false)]
    #[case::path("/images/add_to_order.gif", true, true)]
    fn should_read_a_value_as_a_link_as_its_field_does(
        #[case] value: &str,
        #[case] as_state: bool,
        #[case] as_identity: bool,
    ) {
        assert_eq!(is_link_or_path(value, LinkReading::State), as_state);
        assert_eq!(is_link_or_path(value, LinkReading::Identity), as_identity);
    }
}
