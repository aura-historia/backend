use crate::scraper::css_selector::rule::{
    ExtractionError, ExtractionKind, ExtractionRule, RuleExtraction,
    element_has_image_like_evidence, split_image_candidate_group,
};

use crate::scraper::availability_text::resolved_availability;
use crate::scraper::css_selector::raw_attribute_registry::is_registered_key;
use crate::scraper::css_selector::sanitize::{Sanitize, SanitizedField};
use listing_source_core::ListingSourceId;
use schemars::JsonSchema;
use scraper::Html;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListingSourceProductSchema {
    pub listing_source_id: ListingSourceId,
    pub product_schemas: Vec<ProductCssSelectorSchema>,

    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,

    #[serde(with = "time::serde::rfc3339")]
    pub updated: OffsetDateTime,
}

/// The product schemas a stored `product_schema` JSON value holds: the list the crawler writes, or
/// the single schema object an older version wrote. A value that is neither fails, so no reader
/// shows or scrapes by something else than what is stored.
pub fn decode_stored_product_schemas(
    stored: serde_json::Value,
) -> Result<Vec<ProductCssSelectorSchema>, serde_json::Error> {
    match serde_json::from_value::<Vec<ProductCssSelectorSchema>>(stored.clone()) {
        Ok(schemas) => Ok(schemas),
        Err(_) => {
            serde_json::from_value::<ProductCssSelectorSchema>(stored).map(|schema| vec![schema])
        }
    }
}

#[cfg(feature = "test-data")]
mod faker {
    use super::*;
    use fake::{Dummy, Fake, Faker, RngExt};

    impl Dummy<Faker> for ListingSourceProductSchema {
        fn dummy_with_rng<R: RngExt + ?Sized>(config: &Faker, rng: &mut R) -> Self {
            ListingSourceProductSchema {
                listing_source_id: config.fake_with_rng(rng),
                product_schemas: vec![],
                created: OffsetDateTime::now_utc(),
                updated: OffsetDateTime::now_utc(),
            }
        }
    }
}

#[cfg_attr(feature = "test-data", derive(fake::Dummy))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Schema of rules for extracting product information from a ListingSource website using CSS selectors.
    Each field represents a specific piece of information about the product, and the value is an ExtractionRule that defines how to extract that information from the HTML of the ListingSource website.
    The rules are intended to extract raw data from the HTML, not normalized data."
)]
pub struct ProductCssSelectorSchema {
    #[schemars(
        description = "ID of the product on the ListingSource website. Optional: leave null only when the page has no stable product ID. Check for one first: a hidden input or data attribute such as product-id, data-product-id or data-id, a form id, or itemprop productID or sku; a manually authored schema can also read the JSON-LD Product's productID or sku with the json_ld_product kind."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub source_listing_id: Option<ExtractionRule>,

    #[schemars(
        description = "Title of the product. Optional, like every field: leave it null only when the page shows no product name."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<ExtractionRule>,

    #[schemars(
        description = "Main product description/body content. May be fragmented across multiple nodes. Prefer the central product-description area for this item. Avoid shipping info, legal disclaimers, navigation text, marketing banners, and recommendation or related-products sections."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<ExtractionRule>,

    #[schemars(
        description = "Visible product price text. Prefer the actual price element for this product and extract human-visible text, not attributes. Struck-through descendants are dropped from extracted text, so a price element that also holds a struck-through comparison price yields the current price. Avoid page-level wrapper containers, totals for other products, shipping costs, and unrelated price widgets. On an auction lot, never a current, opening, starting or hammer bid or a sold-for amount: the lot's estimate goes into price_estimate_min and price_estimate_max, and price stays empty when the lot shows only an estimate. An asking price the page states as a range, such as '€ 1.000 – 1.500' or 'from £1,200 to £1,500', is one price: select the element that holds the whole range, never only one bound."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub price: Option<ExtractionRule>,

    #[schemars(
        description = "Lower bound of an explicitly shown estimate price range for this product. Use only when the page clearly presents an estimate minimum/bound. Avoid deriving it from a single sale price, bid price, or unrelated range/filter widget."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub price_estimate_min: Option<ExtractionRule>,

    #[schemars(
        description = "Upper bound of an explicitly shown estimate price range for this product. Use only when the page clearly presents an estimate maximum/bound. Avoid deriving it from a single sale price, bid price, or unrelated range/filter widget."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub price_estimate_max: Option<ExtractionRule>,

    #[schemars(
        description = "Availability state of the product. E.g. 'in stock', 'out of stock', 'preorder', 'add to cart', etc. Prioritize state sources in this order: (1) clear explicit state text such as 'available', 'sold', or 'out of stock'; (2) visible text from a product-specific add-to-cart or buy button; (3) visible text from other product-specific buttons that clearly indicate availability such as preorder, reserve, or sold-out actions. Prefer dedicated availability labels or visible button text over generic class names or whole script blobs. IMPORTANT: Never use price elements, image galleries, or generic layout wrappers as the state selector. Select only the availability/cart action element; exclude price text and avoid containers that combine action text with price. Optional: leave it null only when the page shows no availability label or cart action."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub state: Option<ExtractionRule>,

    #[schemars(
        description = "ProductListing media URLs. May be fragmented across multiple gallery nodes. Prefer ImageUrl extraction for image/gallery nodes so the scraper can validate ordered full-size candidates. Candidate order is data-large_image, data-full, data-original, data-zoom-image, data-src, data-lazy-src, content, current href, parent href, largest picture/srcset candidate, then src; a link counts when it names an image file or an image directory such as /images/ or /uploads/, or is a gallery, zoom, lightbox or full-size link; a product card's link to the item page or a link to a video does not, and the picture a card link wraps is the image. Avoid logos, icons, placeholders, sprites, unrelated thumbnails from navigation or recommendations, and thumbnail-only attributes such as 100x100 or 150x150 src values. Optional: leave it null only when the shop's product pages show no photos."
    )]
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub images: Option<ExtractionRule>,

    #[schemars(
        description = "Crawler-only raw product attributes keyed by stable camelCase names from the configured raw attribute registry, such as rawShipment, rawCondition, rawMaterial, rawYear, rawPeriod, rawCategory, rawTags, rawMeasurements, rawOrigin, or rawArtistName. Use only for visible product-specific values that do not yet have normalized product fields. Extract raw values only; do not normalize or derive values."
    )]
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        default,
        alias = "rawAttributes"
    )]
    pub raw_attributes: BTreeMap<String, ExtractionRule>,

    #[schemars(
        description = "Text to remove from extracted values, by key. `description`: shop boilerplate texts, each copied exactly from the page, such as a shipping, payment, invoice, returns or legal notice, that this shop repeats in the description on every listing and that says nothing about the item; list a whole sentence or paragraph, at least 8 characters, never a single word. `title_prefix`, `title_suffix`, `description_prefix`, `description_suffix`: regexes the crawler anchors at the start or the end of the title, or of each description value, for text the shop adds to the only element that holds the name or description, such as an item or stock number (`\\(\\d+\\)`), a sold prefix (`VERKAUFT-`) or the shop's name (`\\|\\s*Shop`); the crawler adds the anchors and trims the whitespace they leave, a value the patterns would empty stays as extracted, at most 10 patterns per key and 200 characters per pattern. `state_keep_prefix`, `state_keep_suffix`: the opposite, regexes of a sold marker that the state element starts or ends with, such as `SOLD` in a heading `SOLD – Chair` or `Nicht mehr verfügbar` after a title; the crawler anchors each at the element's first or last letter or digit and keeps only the match, as whole words, as the state, and leaves the state out where the element holds no match. `state_keep_line`: the same for a marker on a line of its own inside the element, between line breaks, such as `VERKAUFT` in a paragraph; a line that holds other words besides the marker is no match. Never remove item facts, even when many listings share them, such as condition, size, material, maker, date, or whether a postcard was posted (gelaufen / nicht gelaufen). Leave a key out when the field holds no such text."
    )]
    #[serde(skip_serializing_if = "Sanitize::is_empty", default)]
    pub sanitize: Sanitize,
}

/// Validates `rule` as the rule of `field`, a core field by its JSON key or a raw attribute as
/// `raw_attributes.<key>`: its selector and kind, and that the field takes its kind. Every path
/// that stages or validates a schema runs it, so a console or agent edit is held to the same
/// contract as a generated schema.
pub(crate) fn validate_rule_for_field(
    field: &str,
    rule: &ExtractionRule,
) -> Result<(), ExtractionError> {
    rule.validate()?;
    validate_kind_for_field(field, rule)
}

/// Refuses a rule kind the field cannot take: a `label_when_present` rule outside `state`, or
/// with a label the availability normalization does not resolve, which would assert a status
/// nothing reads; and a `text_line` rule on `source_listing_id`, whose identity must not
/// depend on line layout, or on `images`.
fn validate_kind_for_field(field: &str, rule: &ExtractionRule) -> Result<(), ExtractionError> {
    let refused = |reason: String| {
        Err(ExtractionError::InvalidKind {
            selector: rule.selector.to_string(),
            reason,
        })
    };
    match &rule.extract {
        ExtractionKind::LabelWhenPresent { .. } if field != "state" => {
            refused(format!("label_when_present is only for state, not {field}"))
        }
        ExtractionKind::LabelWhenPresent { label } if resolved_availability(label).is_none() => {
            refused(format!(
                "label `{label}` resolves to no availability; use a status label such as sold, verkauft or in stock"
            ))
        }
        ExtractionKind::TextLine { .. } if matches!(field, "source_listing_id" | "images") => {
            refused(format!("text_line is not for {field}"))
        }
        _ => Ok(()),
    }
}

/// Errors that can occur when applying a [`ProductCssSelectorSchema`] to an HTML document.
#[derive(Clone, Debug, thiserror::Error)]
pub enum ApplySchemaError {
    #[error("failed to extract `source_listing_id`: {0}")]
    SourceListingId(#[source] ExtractionError),

    #[error("failed to extract `title`: {0}")]
    Title(#[source] ExtractionError),

    #[error("failed to extract `description`: {0}")]
    Description(#[source] ExtractionError),

    #[error("failed to extract `price`: {0}")]
    Price(#[source] ExtractionError),

    #[error("failed to extract `price_estimate_min`: {0}")]
    PriceEstimateMin(#[source] ExtractionError),

    #[error("failed to extract `price_estimate_max`: {0}")]
    PriceEstimateMax(#[source] ExtractionError),

    #[error("failed to extract `state`: {0}")]
    State(#[source] ExtractionError),

    #[error("failed to extract `images`: {0}")]
    Images(#[source] ExtractionError),

    #[error("failed to extract raw attribute `{field}`: {source}")]
    RawAttribute {
        field: String,
        #[source]
        source: ExtractionError,
    },

    /// Every rule yielded nothing that says what the page offers: no state, price or
    /// description. Each field is optional, so this, with the anchoring title rule, is what
    /// tells a page the schema does not fit, such as another template of the shop or a removal
    /// notice that keeps the item's name, from a product page that leaves a field out.
    #[error("extracted no state, price or description")]
    NoProductContent,
}

impl ApplySchemaError {
    /// The schema field whose rule failed.
    pub(crate) fn field(&self) -> &str {
        match self {
            Self::SourceListingId(_) => "source_listing_id",
            Self::Title(_) => "title",
            Self::Description(_) => "description",
            Self::Price(_) => "price",
            Self::PriceEstimateMin(_) => "price_estimate_min",
            Self::PriceEstimateMax(_) => "price_estimate_max",
            Self::State(_) => "state",
            Self::Images(_) => "images",
            Self::RawAttribute { field, .. } => field,
            Self::NoProductContent => "title",
        }
    }
}

impl ProductCssSelectorSchema {
    /// Every configured rule with the field it fills, a core field by its JSON key and a raw
    /// attribute as `raw_attributes.<key>`.
    pub(crate) fn rules(&self) -> impl Iterator<Item = (String, &ExtractionRule)> {
        [
            ("source_listing_id", self.source_listing_id.as_ref()),
            ("title", self.title.as_ref()),
            ("description", self.description.as_ref()),
            ("price", self.price.as_ref()),
            ("price_estimate_min", self.price_estimate_min.as_ref()),
            ("price_estimate_max", self.price_estimate_max.as_ref()),
            ("state", self.state.as_ref()),
            ("images", self.images.as_ref()),
        ]
        .into_iter()
        .filter_map(|(field, rule)| Some((field.to_owned(), rule?)))
        .chain(
            self.raw_attributes
                .iter()
                .map(|(key, rule)| (format!("raw_attributes.{key}"), rule)),
        )
    }

    /// Validates every configured rule deterministically (selector syntax and
    /// attribute names) without applying it to a page.
    pub(crate) fn validate_rules(&self) -> Result<(), ExtractionError> {
        self.rules()
            .try_for_each(|(field, rule)| validate_rule_for_field(&field, rule))?;
        match self.sanitize.invalid() {
            Some(invalid) => Err(invalid.into()),
            None => Ok(()),
        }
    }

    /// The raw attribute keys outside the raw attribute registry, in key order. Generated schemas
    /// may hold none of them; a console edit may keep only those its candidate already held.
    pub(crate) fn unregistered_raw_attribute_keys(&self) -> impl Iterator<Item = &str> {
        self.raw_attributes
            .keys()
            .map(String::as_str)
            .filter(|key| !is_registered_key(key))
    }

    /// Validates the rules of every schema and returns the first invalid rule.
    pub(crate) fn validate_all(schemas: &[Self]) -> Result<(), ExtractionError> {
        Self::validate_all_indexed(schemas).map_err(|(_, error)| error)
    }

    /// Validates the rules of every schema and returns the first invalid rule together
    /// with the index of the schema that holds it.
    pub(crate) fn validate_all_indexed(schemas: &[Self]) -> Result<(), (usize, ExtractionError)> {
        schemas
            .iter()
            .enumerate()
            .try_for_each(|(index, schema)| schema.validate_rules().map_err(|error| (index, error)))
    }

    /// Applies the `images` rule (see [`ExtractionRule::apply_image_url_candidate_groups`]).
    /// A schema without the rule yields no image. An empty gallery yields no image either:
    /// the rule's matched elements are all gallery placeholders, or its selector matched
    /// nothing and names an image container that exists and holds no image. Any other
    /// match failure is the rule's miss, which the caller tolerates like another optional
    /// field's.
    pub(crate) fn apply_image_url_candidate_groups(
        &self,
        html: &Html,
    ) -> Result<RuleExtraction, ExtractionError> {
        let Some(rule) = &self.images else {
            return Ok(RuleExtraction::default());
        };
        match rule.apply_image_url_candidate_groups(html) {
            Ok(images) => Ok(images),
            Err(ExtractionError::NoElementMatched { .. })
                if image_rule_has_existing_empty_container(rule, html) =>
            {
                Ok(RuleExtraction::default())
            }
            Err(err) => Err(err),
        }
    }

    /// Apply all extraction rules in this schema to the given parsed HTML document,
    /// returning a [`RawExtractedProduct`] with the raw (non-normalised) values.
    ///
    /// Every field is optional. A field without a rule is skipped (`None`, or empty). A
    /// rule that matches nothing, or only empty elements, yields an empty value and a
    /// per-field log diagnostic (debug, trace for raw attributes) instead of a page error:
    /// one page without a description, a state or a photo must not invalidate the schema.
    /// The `title` rule is the schema's anchor: when its selectors find no element, the schema
    /// does not fit the page; an element without text yields a blank title (see
    /// [`Self::anchor_title`]).
    /// A `first` attribute rule that finds only blank values is no such miss: it yields its
    /// first blank value, so a blank field reaches the blank plausibility check, which never
    /// rejects the candidate. `images` skips gallery elements without a value (no image URL
    /// candidate, or no attribute of an attribute rule), and an empty gallery yields no
    /// image (see [`Self::apply_image_url_candidate_groups`]). A schema fits a page only
    /// when its title rule, if it has one, finds an element and it extracts a state, a price
    /// or a description: one that yields none of
    /// them returns [`ApplySchemaError::NoProductContent`], so a page of another template
    /// is not captured empty. Any other rule failure (invalid selector, missing attribute)
    /// still returns the corresponding [`ApplySchemaError`] variant immediately.
    ///
    /// For single-valued fields (`source_listing_id`, `title`, `state`, the prices) the
    /// first non-blank value of the extraction result is used, or its first value when
    /// every one is blank. For multi-valued fields
    /// (`description`, `images`, raw attributes) all results are kept as a
    /// `Vec<String>`; `description` and raw attributes keep equal text from separate
    /// elements once, in order, while `images` keeps its duplicates as raw evidence for
    /// the plausibility checks. `images` keeps the first image URL candidate of each
    /// gallery element, where [`Self::extract`] keeps the element's whole ordered group.
    ///
    /// Text separates lines at `<br>` and block boundaries, except in
    /// `source_listing_id`, which joins its text as written so a captured identity stays
    /// stable (see [`ExtractionRule::apply_as_identity`]).
    pub fn apply(&self, html: &Html) -> Result<RawExtractedProduct, ApplySchemaError> {
        let mut raw = self.extract(html)?.raw;
        raw.images = raw
            .images
            .into_iter()
            .map(|image| {
                split_image_candidate_group(&image)
                    .into_iter()
                    .next()
                    .unwrap_or(image.as_str())
                    .to_owned()
            })
            .collect();
        Ok(raw)
    }

    /// Applies this schema like [`Self::apply`], except that `images` keeps each gallery
    /// element's ordered image URL candidates as one group, which runtime image
    /// validation tries in order, and the result counts the `images` elements skipped for
    /// having no value. Runtime extraction and the schema review matrix both apply a
    /// schema this way, so each rule, the `images` rule included, runs once per page.
    /// It logs each optional-field miss at its field's [`OptionalMissLog`] level once the
    /// extraction ends. A scrape, which extracts a page before it knows whether the page
    /// changed, uses [`Self::extract_keeping_misses`] instead and logs the misses once it
    /// selects from the extraction.
    pub(crate) fn extract(&self, html: &Html) -> Result<SchemaExtraction, ApplySchemaError> {
        let application = self.extract_keeping_misses(html);
        application.optional_misses.log();
        application.outcome
    }

    /// Applies this schema like [`Self::extract`] and keeps the optional-field misses for the
    /// caller to log, instead of logging them. A failed application keeps the misses of every
    /// optional rule, also those after the failing rule, so its log shows what else selector
    /// drift broke.
    pub(crate) fn extract_keeping_misses(&self, html: &Html) -> SchemaApplication {
        let mut optional_misses = OptionalMisses::default();
        let outcome = self.extract_values(html, &mut optional_misses);
        if outcome.is_err() {
            optional_misses = self.optional_rule_misses(html);
        }
        SchemaApplication {
            outcome,
            optional_misses,
        }
    }

    /// The misses of every rule but the anchoring `title` on `html`, in rule order, whatever the
    /// others extract.
    fn optional_rule_misses(&self, html: &Html) -> OptionalMisses {
        let mut misses = OptionalMisses::default();
        if let Some(rule) = &self.source_listing_id {
            let _ = misses.tolerate(
                "source_listing_id",
                rule.apply_as_identity(html),
                OptionalMissLog::Debug,
            );
        }
        let optional_rules = [
            ("description", &self.description, OptionalMissLog::Debug),
            ("price", &self.price, OptionalMissLog::Debug),
            (
                "price_estimate_min",
                &self.price_estimate_min,
                OptionalMissLog::Debug,
            ),
            (
                "price_estimate_max",
                &self.price_estimate_max,
                OptionalMissLog::Debug,
            ),
            ("state", &self.state, OptionalMissLog::Debug),
        ];
        for (field, rule, level) in optional_rules {
            if let Some(rule) = rule {
                let _ = misses.tolerate(field, rule.apply(html), level);
            }
        }
        let _ = misses.tolerate(
            "images",
            self.apply_image_url_candidate_groups(html),
            OptionalMissLog::Debug,
        );
        for (field, rule) in &self.raw_attributes {
            let _ = misses.tolerate(field, rule.apply(html), OptionalMissLog::Trace);
        }
        misses
    }

    fn extract_values(
        &self,
        html: &Html,
        misses: &mut OptionalMisses,
    ) -> Result<SchemaExtraction, ApplySchemaError> {
        let source_listing_id = match &self.source_listing_id {
            None => String::new(),
            Some(rule) => misses
                .tolerate(
                    "source_listing_id",
                    rule.apply_as_identity(html),
                    OptionalMissLog::Debug,
                )
                .map_err(ApplySchemaError::SourceListingId)?
                .into_iter()
                .next()
                .unwrap_or_default(),
        };
        let title = self.anchor_title(html)?;
        let description = match &self.description {
            None => vec![],
            // Sanitizing first, so values that differ only by a removed text are kept once.
            Some(rule) => keep_first_occurrences(
                self.sanitize.apply(
                    SanitizedField::Description,
                    misses
                        .tolerate("description", rule.apply(html), OptionalMissLog::Debug)
                        .map_err(ApplySchemaError::Description)?,
                ),
            ),
        };
        // A miss yields `None`, exactly like a schema without the rule, so plausibility
        // checks and the raw-values patch see "no value on this page". A label (`title`,
        // `state`) takes its first non-blank value, a price its first value.
        let mut single =
            |field: &str,
             rule: &Option<ExtractionRule>,
             pick: fn(Vec<String>) -> Option<String>| match rule {
                None => Ok(None),
                Some(rule) => misses
                    .tolerate(field, rule.apply(html), OptionalMissLog::Debug)
                    .map(pick),
            };
        let first = |values: Vec<String>| values.into_iter().next();
        let price = single("price", &self.price, first).map_err(ApplySchemaError::Price)?;
        let price_estimate_min = single("price_estimate_min", &self.price_estimate_min, first)
            .map_err(ApplySchemaError::PriceEstimateMin)?;
        let price_estimate_max = single("price_estimate_max", &self.price_estimate_max, first)
            .map_err(ApplySchemaError::PriceEstimateMax)?;
        // A state with kept affixes (`sanitize`) is only their match, and left out without one.
        let state = match &self.state {
            None => None,
            Some(rule) => misses
                .tolerate("state", rule.apply(html), OptionalMissLog::Debug)
                .map(|values| first_non_blank(self.sanitize.apply(SanitizedField::State, values)))
                .map_err(ApplySchemaError::State)?,
        };

        let images = misses
            .tolerate(
                "images",
                self.apply_image_url_candidate_groups(html),
                OptionalMissLog::Debug,
            )
            .map_err(ApplySchemaError::Images)?;

        let mut raw_attributes = BTreeMap::new();
        for (field, rule) in &self.raw_attributes {
            let values = keep_first_occurrences(
                misses
                    .tolerate(field, rule.apply(html), OptionalMissLog::Trace)
                    .map_err(|source| ApplySchemaError::RawAttribute {
                        field: field.clone(),
                        source,
                    })?,
            );
            if !values.is_empty() {
                raw_attributes.insert(field.clone(), values);
            }
        }

        let raw = RawExtractedProduct {
            source_listing_id,
            title,
            description,
            price,
            price_estimate_min,
            price_estimate_max,
            state,
            images: images.values,
            raw_attributes,
        };
        if !raw.shows_product_content() {
            return Err(ApplySchemaError::NoProductContent);
        }
        Ok(SchemaExtraction {
            raw,
            skipped_image_elements: images.skipped_elements,
        })
    }
}

impl ProductCssSelectorSchema {
    /// The title the page shows, or `None` when it shows none. The title rule anchors the schema
    /// to its template: a rule whose selectors find no element means the schema does not fit the
    /// page, such as another template of the shop or one the shop redesigned, so the page is not
    /// captured with the rest of the rules' stray matches. An element without text is a page that
    /// shows no title, as some shops do for every item, and is captured without one. The title
    /// is the one the rule picks, without the schema's title affixes (`sanitize`).
    fn anchor_title(&self, html: &Html) -> Result<Option<String>, ApplySchemaError> {
        let Some(rule) = &self.title else {
            return Ok(None);
        };
        match rule.apply(html) {
            Ok(values) => Ok(first_non_blank(values)
                .map(|title| self.sanitize.apply_to_value(SanitizedField::Title, title))),
            Err(ExtractionError::EmptyValue { .. }) => Ok(Some(String::new())),
            Err(error) => Err(ApplySchemaError::Title(error)),
        }
    }
}

/// The value of a single-valued rule: its first non-blank value, as cardinality `first`
/// takes it, or its first value when every one is blank, so a blank value means that every
/// value the rule found is blank. `None` when the rule found none.
fn first_non_blank(values: Vec<String>) -> Option<String> {
    let first_blank = values.first().cloned();
    values
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .or(first_blank)
}

/// Keeps the first occurrence of each value, in order. A text that separate elements
/// repeat, such as a product note printed twice on the page, is one value of a
/// description or raw attribute.
fn keep_first_occurrences(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

/// Log level of an optional-rule miss.
///
/// A miss is expected on many pages, such as the price of a sold item or a description a
/// listing leaves out, so it is a debug diagnostic, and raw attributes (absent on most pages
/// by design) stay at trace. A failed application logs every rule's miss with its apply
/// error, so selector drift that breaks the schema shows them.
#[derive(Clone, Copy, Debug)]
enum OptionalMissLog {
    Debug,
    Trace,
}

/// A miss of a field's rule that an extraction tolerated.
#[derive(Debug)]
pub(crate) struct OptionalMiss {
    field: String,
    miss: ExtractionError,
    level: OptionalMissLog,
}

impl OptionalMiss {
    fn log(&self) {
        let field = self.field.as_str();
        let miss = &self.miss;
        // The message must be a literal in each arm: a `const` in message position
        // becomes a field named after the constant and leaves `message` empty.
        match self.level {
            OptionalMissLog::Debug => tracing::debug!(
                field,
                miss = %miss,
                "Optional schema rule yielded no value; leaving the field empty"
            ),
            OptionalMissLog::Trace => tracing::trace!(
                field,
                miss = %miss,
                "Optional schema rule yielded no value; leaving the field empty"
            ),
        }
    }
}

impl fmt::Display for OptionalMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.miss)
    }
}

/// The optional-field misses of one extraction, in rule order.
#[derive(Debug, Default)]
pub(crate) struct OptionalMisses(Vec<OptionalMiss>);

impl OptionalMisses {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Logs each miss at its field's level.
    pub(crate) fn log(&self) {
        for miss in &self.0 {
            miss.log();
        }
    }

    /// Turns a miss of an optional field's rule, no matched element or only empty ones,
    /// into an empty result.
    ///
    /// The miss is kept as a per-field diagnostic so the scrape log explains why the field
    /// is empty, and which of the two misses it was; the page itself keeps extracting.
    fn tolerate<T: Default>(
        &mut self,
        field: &str,
        extraction: Result<T, ExtractionError>,
        level: OptionalMissLog,
    ) -> Result<T, ExtractionError> {
        match extraction {
            Ok(values) => Ok(values),
            Err(
                miss @ (ExtractionError::NoElementMatched { .. }
                | ExtractionError::EmptyValue { .. }),
            ) => {
                self.0.push(OptionalMiss {
                    field: field.to_owned(),
                    miss,
                    level,
                });
                Ok(T::default())
            }
            Err(err) => Err(err),
        }
    }
}

/// Lists the misses as `field: miss`, separated by `; `, for a log field.
impl fmt::Display for OptionalMisses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, miss) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{miss}")?;
        }
        Ok(())
    }
}

fn image_rule_has_existing_empty_container(rule: &ExtractionRule, html: &Html) -> bool {
    let mut found_container = false;

    for container_selector in rule
        .selectors()
        .flat_map(|selector| image_container_selectors(selector.as_ref()))
    {
        let Ok(container_selector) = scraper::Selector::parse(&container_selector) else {
            continue;
        };

        for container in html.select(&container_selector) {
            found_container = true;
            if element_has_image_like_evidence(&container) {
                return false;
            }
        }
    }

    found_container
}

fn image_container_selectors(selector: &str) -> Vec<String> {
    selector
        .split(',')
        .filter_map(|selector_part| {
            let selector_part = selector_part.trim();
            let image_start = selector_part.rfind(" img")?;
            let container = selector_part[..image_start].trim();
            if container.is_empty() {
                None
            } else {
                Some(container.to_owned())
            }
        })
        .collect()
}

#[cfg_attr(feature = "test-data", derive(fake::Dummy))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RawExtractedProduct {
    pub source_listing_id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    pub description: Vec<String>,
    pub price: Option<String>,
    pub price_estimate_min: Option<String>,
    pub price_estimate_max: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub state: Option<String>,
    pub images: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub raw_attributes: BTreeMap<String, Vec<String>>,
}

impl RawExtractedProduct {
    /// How many of the extracted fields the page filled: the identity, title, description,
    /// price, estimate bounds, state, images and each raw attribute that holds a value.
    pub fn present_field_count(&self) -> usize {
        let filled = |text: &str| !text.trim().is_empty();
        let optional = |value: &Option<String>| value.as_deref().is_some_and(filled);
        [
            filled(&self.source_listing_id),
            optional(&self.title),
            self.description.iter().any(|part| filled(part)),
            optional(&self.price),
            optional(&self.price_estimate_min),
            optional(&self.price_estimate_max),
            optional(&self.state),
            !self.images.is_empty(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count()
            + self
                .raw_attributes
                .values()
                .filter(|values| values.iter().any(|value| filled(value)))
                .count()
    }

    /// The non-blank title, `None` when the page left it out or blank.
    pub fn title(&self) -> Option<&str> {
        non_blank(self.title.as_deref())
    }

    /// The non-blank state, `None` when the page left it out or blank.
    pub fn state(&self) -> Option<&str> {
        non_blank(self.state.as_deref())
    }

    /// Whether the extraction says what the page offers: a non-blank state, price or
    /// description. A name alone does not, as a removal notice that keeps the item's name
    /// shows; an extraction without any of them comes from a schema that does not fit the page
    /// (see [`ApplySchemaError::NoProductContent`]).
    pub fn shows_product_content(&self) -> bool {
        self.state().is_some()
            || non_blank(self.price.as_deref()).is_some()
            || self.description.iter().any(|part| !part.trim().is_empty())
    }
}

impl ProductCssSelectorSchema {
    /// How many of this schema's `title`, `state` and `images` rules left their field empty in
    /// `raw`, its extraction of a page. Those rules used to fail a page they missed on, so a
    /// schema that fills them fits the page better than one that applies without them, and
    /// ranks first (see `rank_checked_candidates`).
    pub fn unfilled_core_rules(&self, raw: &RawExtractedProduct) -> usize {
        [
            self.title.is_some() && raw.title().is_none(),
            self.state.is_some() && raw.state().is_none(),
            self.images.is_some() && raw.images.is_empty(),
        ]
        .into_iter()
        .filter(|unfilled| *unfilled)
        .count()
    }
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

/// What [`ProductCssSelectorSchema::extract`] captured from a page.
#[derive(Debug)]
pub(crate) struct SchemaExtraction {
    /// The raw values, with each gallery element's ordered image URL candidates as one
    /// `images` entry.
    pub(crate) raw: RawExtractedProduct,
    /// Matched `images` elements without a value (see
    /// [`RuleExtraction::skipped_elements`]).
    pub(crate) skipped_image_elements: usize,
}

/// What [`ProductCssSelectorSchema::extract_keeping_misses`] made of a page: the extraction
/// or the apply error, with the optional-field misses it tolerated before either.
#[derive(Debug)]
pub(crate) struct SchemaApplication {
    pub(crate) outcome: Result<SchemaExtraction, ApplySchemaError>,
    pub(crate) optional_misses: OptionalMisses,
}

#[cfg(test)]
mod tests {
    use crate::scraper::css_selector::sanitize::{Sanitize, SanitizeKey};
    use product_listing_core::listing_availability::ListingAvailability;
    use rstest::rstest;
    use scraper::Html;
    use std::collections::BTreeMap;

    use crate::scraper::css_selector::product_schema::{
        ApplySchemaError, ProductCssSelectorSchema, RawExtractedProduct,
    };
    use crate::scraper::css_selector::rule::{
        CssSelector, ExtractionCardinality, ExtractionError, ExtractionKind, ExtractionRule,
        HtmlAttributeName, IMAGE_CANDIDATE_SEPARATOR,
    };
    use crate::scraper::plausibility::{
        PageTitleSlots, PlausibilityCheck, PlausibilityField, PlausibilityFinding,
        PlausibilityFindings,
    };

    #[test]
    fn should_decode_a_stored_schema_list_and_the_single_object_an_older_version_wrote() {
        let schema = ProductCssSelectorSchema {
            source_listing_id: None,
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("span.state")),
            images: Some(text_rule_all("img")),
            raw_attributes: BTreeMap::new(),
            sanitize: Default::default(),
        };
        let single = serde_json::to_value(&schema).unwrap_or_else(|error| panic!("{error}"));
        let list = serde_json::to_value(vec![&schema]).unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(
            super::decode_stored_product_schemas(list).ok(),
            Some(vec![schema.clone()])
        );
        assert_eq!(
            super::decode_stored_product_schemas(single).ok(),
            Some(vec![schema])
        );
        assert!(super::decode_stored_product_schemas(serde_json::json!("title")).is_err());
    }

    // -------------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------------

    fn text_rule(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        }
    }

    fn text_rule_all(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::All,
        }
    }

    fn attr_rule(selector: &str, attr: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Attribute {
                name: HtmlAttributeName::from(attr),
            },
            cardinality: ExtractionCardinality::First,
        }
    }

    fn attr_rule_all(selector: &str, attr: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Attribute {
                name: HtmlAttributeName::from(attr),
            },
            cardinality: ExtractionCardinality::All,
        }
    }

    fn image_rule_all(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::ImageUrl,
            cardinality: ExtractionCardinality::All,
        }
    }

    /// Minimal valid schema covering only the mandatory fields.
    fn minimal_schema(html: &str) -> (Html, ProductCssSelectorSchema) {
        let parsed = Html::parse_document(html);
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        (parsed, schema)
    }

    /// A small but realistic product-page HTML fragment used across many tests.
    fn product_html() -> &'static str {
        r#"<!DOCTYPE html>
<html>
<body>
  <span id="product-id">SKU-42</span>
  <h1>Biedermeier Chair</h1>
  <p class="desc">A beautiful antique chair</p>
  <p class="desc">Circa 1830, walnut wood</p>
  <span class="price">€ 1.200</span>
  <span class="seller">Kunstauktionshaus Leipzig | Schütte</span>
  <span id="state">In Stock</span>
  <img src="/images/chair-front.jpg" alt="front">
  <img src="/images/chair-side.jpg" alt="side">
  <time id="auction-start" datetime="2025-06-01T10:00:00Z">June 1</time>
  <time id="auction-end"   datetime="2025-06-07T18:00:00Z">June 7</time>
</body>
</html>"#
    }

    fn full_schema() -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: Some(text_rule_all("p.desc")),
            price: Some(text_rule("span.price")),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    }

    // -------------------------------------------------------------------------
    // Schema / structured output (pre-existing tests, kept here)
    // -------------------------------------------------------------------------

    #[test]
    fn should_create_schema() {
        drop(schemars::schema_for!(ProductCssSelectorSchema));
    }

    #[test]
    fn should_deserialize_schema_when_raw_attributes_are_absent() {
        let raw = r##"{
            "source_listing_id": null,
            "title": {"selector": "h1", "additional_selectors": [], "type": "text", "cardinality": "first"},
            "description": null,
            "price": null,
            "price_estimate_min": null,
            "price_estimate_max": null,
            "state": {"selector": "#state", "additional_selectors": [], "type": "text", "cardinality": "first"},
            "images": {"selector": "img", "additional_selectors": [], "type": "attribute", "name": "src", "cardinality": "all"},
            "default_currency": null
        }"##;

        let schema: ProductCssSelectorSchema = serde_json::from_str(raw).unwrap();

        assert!(schema.raw_attributes.is_empty());
    }

    #[test]
    fn should_deserialize_schema_when_raw_attributes_use_camel_case_alias() {
        let raw = r##"{
            "source_listing_id": null,
            "title": {"selector": "h1", "additional_selectors": [], "type": "text", "cardinality": "first"},
            "description": null,
            "price": null,
            "price_estimate_min": null,
            "price_estimate_max": null,
            "state": {"selector": "#state", "additional_selectors": [], "type": "text", "cardinality": "first"},
            "images": {"selector": "img", "additional_selectors": [], "type": "attribute", "name": "src", "cardinality": "all"},
            "default_currency": null,
            "rawAttributes": {
                "rawShipment": {"selector": ".shipping", "additional_selectors": [], "type": "text", "cardinality": "all"}
            }
        }"##;

        let schema: ProductCssSelectorSchema = serde_json::from_str(raw).unwrap();

        assert!(schema.raw_attributes.contains_key("rawShipment"));
    }

    // -------------------------------------------------------------------------
    // Happy-path: mandatory fields
    // -------------------------------------------------------------------------

    #[test]
    fn should_extract_source_listing_id_when_element_present() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(result.source_listing_id, "SKU-42");
    }

    #[test]
    fn should_extract_title_when_h1_present() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(result.title.as_deref(), Some("Biedermeier Chair"));
    }

    #[test]
    fn should_extract_state_when_element_present() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(result.state.as_deref(), Some("In Stock"));
    }

    #[test]
    fn should_extract_all_images_when_multiple_img_elements_present() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(
            result.images,
            vec!["/images/chair-front.jpg", "/images/chair-side.jpg"]
        );
    }

    #[test]
    fn should_extract_all_images_even_when_images_rule_uses_default_first_cardinality() {
        let html = Html::parse_document(product_html());
        let mut schema = full_schema();
        schema.images.as_mut().unwrap().cardinality = ExtractionCardinality::First;

        let result = schema.apply(&html).unwrap();

        assert_eq!(
            result.images,
            vec!["/images/chair-front.jpg", "/images/chair-side.jpg"]
        );
    }

    #[test]
    fn should_allow_empty_images_when_product_page_has_no_image_markup() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">23175</span>
                <h1>Pair of Mid-Victorian Figured Mahogany Three-Drawer Jewellery Drawers.</h1>
                <span id="state">In Stock</span>
                <div id="wpgs-gallery" class="wcgs-woocommerce-product-gallery">
                    <div class="spswiper-wrapper"></div>
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(image_rule_all(
                "#wpgs-gallery img, .wcgs-woocommerce-product-gallery img",
            )),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };

        let result = schema.apply(&html).unwrap();

        assert!(result.images.is_empty());
    }

    /// A product without photos whose gallery renders only empty lightbox slots.
    #[test]
    fn should_extract_no_images_when_every_gallery_element_is_a_placeholder() {
        let html = Html::parse_document(
            r##"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <div class="product-image-grid">
                    <div><a href="#" id="_EKM_PRODUCTIMAGE_LINK_1_2" rel="lightbox[1]" data-largeimg=""></a></div>
                    <div><a href="#" id="_EKM_PRODUCTIMAGE_LINK_2_2" rel="lightbox[1]" data-largeimg=""></a></div>
                </div>
            </body></html>"##,
        );
        let schema = ProductCssSelectorSchema {
            images: Some(image_rule_all(
                r#"div.product-image-grid a[rel^="lightbox"]"#,
            )),
            ..required_only_schema()
        };

        let extraction = schema.extract(&html).unwrap();

        assert!(extraction.raw.images.is_empty());
        assert_eq!(extraction.skipped_image_elements, 2);
        assert_eq!(extraction.raw.title.as_deref(), Some("T"));
    }

    /// A URL without a host can never be fetched, so a gallery container that holds only
    /// such an image holds no image.
    #[test]
    fn should_allow_empty_images_when_the_image_container_holds_only_a_hostless_image() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <div id="wpgs-gallery">
                    <img src="//:0" style="display:none">
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            images: Some(image_rule_all("#wpgs-gallery img.wp-post-image")),
            ..required_only_schema()
        };

        let result = schema.apply(&html).unwrap();

        assert!(result.images.is_empty());
    }

    /// Every field is optional: an `images` selector that finds nothing is the rule's miss, and
    /// the page is captured without images.
    #[test]
    fn should_capture_no_images_when_missing_image_container_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">23175</span>
                <h1>Pair of Mid-Victorian Figured Mahogany Three-Drawer Jewellery Drawers.</h1>
                <span id="state">In Stock</span>
                <div id="wpgs-gallery" class="wcgs-woocommerce-product-gallery">
                    <div class="spswiper-wrapper"></div>
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(image_rule_all("#wrong-gallery img")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };

        let result = schema.apply(&html).unwrap();

        assert!(result.images.is_empty());
        assert_eq!(result.state.as_deref(), Some("In Stock"));
    }

    #[test]
    fn should_capture_no_images_when_container_has_image_like_markup_but_selector_misses() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">23175</span>
                <h1>Pair of Mid-Victorian Figured Mahogany Three-Drawer Jewellery Drawers.</h1>
                <span id="state">In Stock</span>
                <div id="wpgs-gallery" class="wcgs-woocommerce-product-gallery">
                    <picture>
                        <source srcset="/images/full-size.webp 1200w">
                    </picture>
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(image_rule_all("#wpgs-gallery img")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };

        let result = schema.apply(&html).unwrap();

        assert!(result.images.is_empty());
        assert_eq!(result.state.as_deref(), Some("In Stock"));
    }

    #[test]
    fn should_extract_image_container_selectors_from_image_descendant_selectors() {
        assert_eq!(
            super::image_container_selectors(
                "#wpgs-gallery img, .wcgs-woocommerce-product-gallery img"
            ),
            vec!["#wpgs-gallery", ".wcgs-woocommerce-product-gallery"]
        );
        assert_eq!(
            super::image_container_selectors(".product-gallery picture img"),
            vec![".product-gallery picture"]
        );
        assert!(super::image_container_selectors("img.product-photo").is_empty());
    }

    // -------------------------------------------------------------------------
    // Happy-path: optional fields present
    // -------------------------------------------------------------------------

    #[test]
    fn should_extract_description_fragments_when_rule_present_and_multiple_elements_match() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(
            result.description,
            vec!["A beautiful antique chair", "Circa 1830, walnut wood"]
        );
    }

    #[test]
    fn should_extract_price_when_rule_present() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();
        assert_eq!(result.price, Some("€ 1.200".to_string()));
    }

    #[test]
    fn should_extract_price_estimate_min_when_rule_present() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="a.jpg">
                <span id="est-min">800</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: Some(text_rule("#est-min")),
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.price_estimate_min, Some("800".to_string()));
        assert_eq!(result.price_estimate_max, None);
    }

    #[test]
    fn should_extract_price_estimate_max_when_rule_present() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="a.jpg">
                <span id="est-max">1200</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: Some(text_rule("#est-max")),
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.price_estimate_max, Some("1200".to_string()));
    }

    // -------------------------------------------------------------------------
    // Happy-path: optional fields absent (None rules)
    // -------------------------------------------------------------------------

    #[test]
    fn should_return_none_for_price_when_rule_is_absent() {
        let (html, schema) = minimal_schema(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
            </body></html>"#,
        );
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.price, None);
    }

    #[test]
    fn should_return_empty_vec_for_description_when_rule_is_absent() {
        let (html, schema) = minimal_schema(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
            </body></html>"#,
        );
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.description, Vec::<String>::new());
    }

    // -------------------------------------------------------------------------
    // Single-valued fields use only the first match
    // -------------------------------------------------------------------------

    #[test]
    fn should_use_first_match_for_title_when_multiple_h1_elements_present() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span>
                <h1>First Title</h1>
                <h1>Second Title</h1>
                <span id="state">ok</span>
                <img src="x.jpg">
            </body></html>"#,
        );
        let (_, schema) = minimal_schema("<ignored>");
        // re-parse with the real HTML
        let schema = ProductCssSelectorSchema {
            title: Some(text_rule("h1")),
            ..schema
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.title.as_deref(), Some("First Title"));
    }

    #[test]
    fn should_use_first_match_for_price_when_multiple_elements_present() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <span class="price">€ 100</span>
                <span class="price">€ 200</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: Some(text_rule("span.price")),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.price, Some("€ 100".to_string()));
    }

    // -------------------------------------------------------------------------
    // Multi-valued fields keep all matches
    // -------------------------------------------------------------------------

    #[test]
    fn should_collect_all_description_fragments_for_all_cardinality() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <p class="desc">Fragment one</p>
                <p class="desc">Fragment two</p>
                <p class="desc">Fragment three</p>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: Some(text_rule_all("p.desc")),
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(
            result.description,
            vec!["Fragment one", "Fragment two", "Fragment three"]
        );
    }

    #[test]
    fn should_keep_equal_description_text_from_separate_elements_once_in_order() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <p class="desc">Walnut, circa 1830.</p>
                <p class="desc">Restored in 1990.</p>
                <p class="desc">Walnut, circa 1830.</p>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(
            result.description,
            vec!["Walnut, circa 1830.", "Restored in 1990."]
        );
    }

    #[test]
    fn should_remove_the_schema_s_sanitize_texts_from_the_extracted_description() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <p class="desc">Ansichtskarte Berlin. Gelaufen. Versand innerhalb Deutschlands als Großbrief.</p>
                <p class="desc">Eine Rechnung mit ausgewiesener MwSt. liegt bei.</p>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            sanitize: Sanitize::from([(
                SanitizeKey::Description,
                vec![
                    "Versand innerhalb Deutschlands als Großbrief.".to_owned(),
                    "Eine Rechnung mit ausgewiesener MwSt. liegt bei.".to_owned(),
                ],
            )]),
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(result.description, vec!["Ansichtskarte Berlin. Gelaufen."]);
    }

    #[test]
    fn should_keep_values_once_that_differ_only_by_a_sanitize_text() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <p class="desc">Walnut, circa 1830.</p>
                <p class="desc">Walnut, circa 1830. Versand weltweit möglich.</p>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            sanitize: Sanitize::from([(
                SanitizeKey::Description,
                vec!["Versand weltweit möglich.".to_owned()],
            )]),
            ..minimal_schema("<ignored>").1
        };

        assert_eq!(
            vec!["Walnut, circa 1830."],
            schema.apply(&html).unwrap().description
        );
    }

    /// antike-tueren-baustoffe.de: the only heading that names the product carries a sold
    /// marker before the name and the stock code after it.
    #[test]
    fn should_extract_the_title_without_its_affixes_when_the_schema_lists_them() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">HD1-149</span>
                <h1>(VERKAUFT) Eichentür um 1890/00 -  HD1/149</h1>
                <span id="state">Ausverkauft</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            sanitize: Sanitize::from([
                (SanitizeKey::TitlePrefix, vec![r"\(VERKAUFT\)".to_owned()]),
                (
                    SanitizeKey::TitleSuffix,
                    vec![r"-\s+[A-Z]+\d*/\d+".to_owned()],
                ),
            ]),
            ..minimal_schema("<ignored>").1
        };

        assert_eq!(
            Some("Eichentür um 1890/00".to_owned()),
            schema.apply(&html).unwrap().title
        );
    }

    /// Shops that mark a sold item only inside its heading or a paragraph: the `state` reads that
    /// element and keeps only the marker, which the normalization resolves at runtime.
    #[rstest]
    // antike-moebel.at: the h1 starts with the marker.
    #[case(
        r#"<h1 class="font-175345"><span>SOLD &#8211; Biedermeier chair, cherry</span></h1>
           <div class="uncode_text_column"><p>Ref.: A108</p><p>Biedermeier chair, cherry, around 1820</p></div>"#,
        "h1",
        SanitizeKey::StateKeepPrefix,
        "SOLD",
        "SOLD",
        Some(ListingAvailability::SoldOut)
    )]
    // senger-bamberg.de: the description paragraph opens with the marker on a line of its own.
    #[case(
        r#"<div class="col-sm-3"><h1>Barbara</h2> <h2 style='letter-spacing:0px;'>Oberrhein, um 1480/90<br/></h2>
           <p>VERKAUFT<br />Eichenholz, vollrund geschnitzt,<br />originale Fassung<br />Höhe: 56 cm</p></div>"#,
        "h2 + p",
        SanitizeKey::StateKeepPrefix,
        "VERKAUFT",
        "VERKAUFT",
        Some(ListingAvailability::SoldOut)
    )]
    // xn--antiquitten-kaufen-stb.com: an unclassed span of the description holds the marker.
    #[case(
        r#"<h1 class="product--title" itemprop="name"> Helene Varges (1877-1946): Enzian </h1>
           <div class="product--description" itemprop="description"><p><span style="font-size: small;">Linolschnitt, 20,5 x 14 cm</span></p>
           <p><span style="font-size: small; font-style: oblique; font-weight: bold;">+++ verkauft / sold +++</span></p>
           <p><span style="font-size: small;">an wen sie ihre Arbeiten verkaufte.</span></p></div>"#,
        "span[style*='oblique']",
        SanitizeKey::StateKeepPrefix,
        "(?i)verkauft",
        "verkauft",
        Some(ListingAvailability::SoldOut)
    )]
    // senger-bamberg.de: the marker on a line of its own inside the paragraph.
    #[case(
        r#"<div class="col-sm-3"><h1>Alexander von Humboldt</h2> <h2 style='letter-spacing:0px;'>Filippo Biganzoli<br/></h2>
           <p>(1823 – Mailand – 1894)<br /> <br />
VERKAUFT<br /> <br />
Mailand, um 1873<br />
Carraramarmor</p></div>"#,
        "div.col-sm-3 p",
        SanitizeKey::StateKeepLine,
        "VERKAUFT",
        "VERKAUFT",
        Some(ListingAvailability::SoldOut)
    )]
    // antiquitaeten-koenig-soest.de: the page title ends with the marker.
    #[case(
        r#"<h1 class="zak-page-title">
				Art-Déco Anrichte, Makassar, Schwarzlack, Frankreich um 1930 &#8211; Nicht mehr verfügbar &#8211;
			</h1>"#,
        "h1.zak-page-title",
        SanitizeKey::StateKeepSuffix,
        "Nicht mehr verfügbar",
        "Nicht mehr verfügbar",
        Some(ListingAvailability::Unavailable)
    )]
    fn should_extract_only_the_sold_marker_as_state_when_the_schema_keeps_it(
        #[case] body: &str,
        #[case] state_selector: &str,
        #[case] key: SanitizeKey,
        #[case] pattern: &str,
        #[case] state: &str,
        #[case] availability: Option<ListingAvailability>,
    ) {
        let schema = ProductCssSelectorSchema {
            source_listing_id: None,
            state: Some(text_rule(state_selector)),
            sanitize: Sanitize::from([(key, vec![pattern.to_owned()])]),
            ..minimal_schema("<ignored>").1
        };
        assert_eq!(
            Ok(()),
            schema.validate_rules().map_err(|error| error.to_string())
        );

        let sold = schema
            .apply(&Html::parse_document(&format!(
                "<html><body>{body}</body></html>"
            )))
            .unwrap();

        assert_eq!(Some(state), sold.state());
        assert_eq!(
            availability,
            crate::scraper::availability_text::resolved_availability(state)
        );
    }

    /// An available item's heading holds no marker: the `state` is left out rather than read as
    /// the whole heading, and the title still anchors the schema.
    #[test]
    fn should_leave_the_state_out_when_its_element_holds_no_kept_marker() {
        let html = Html::parse_document(
            r#"<html><body>
                <h1><span>Biedermeier chair, cherry</span></h1><span class="price">€ 1.200</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: None,
            price: Some(text_rule("span.price")),
            state: Some(text_rule("h1")),
            sanitize: Sanitize::from([
                (SanitizeKey::TitlePrefix, vec![r"SOLD\s*–".to_owned()]),
                (SanitizeKey::StateKeepPrefix, vec!["SOLD".to_owned()]),
            ]),
            ..minimal_schema("<ignored>").1
        };

        let available = schema.apply(&html).unwrap();

        assert_eq!(None, available.state);
        assert_eq!(Some("Biedermeier chair, cherry"), available.title());
    }

    /// burbriantiek.nl: the description ends with the shop's name, after a notice removed as a
    /// text.
    #[test]
    fn should_cut_a_description_suffix_after_removing_its_texts() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">2742301</span><h1>Antieke kast</h1><span id="state">ok</span>
                <p class="desc">Antieke kast in hout. Verzending in overleg mogelijk. | Burbri</p>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            sanitize: Sanitize::from([
                (
                    SanitizeKey::Description,
                    vec!["Verzending in overleg mogelijk.".to_owned()],
                ),
                (
                    SanitizeKey::DescriptionSuffix,
                    vec![r"\|\s*Burbri".to_owned()],
                ),
            ]),
            ..minimal_schema("<ignored>").1
        };

        assert_eq!(
            vec!["Antieke kast in hout."],
            schema.apply(&html).unwrap().description
        );
    }

    #[test]
    fn should_refuse_a_schema_whose_title_affix_is_no_regex() {
        let schema = ProductCssSelectorSchema {
            sanitize: Sanitize::from([(SanitizeKey::TitleSuffix, vec![r"\((\d+\)".to_owned()])]),
            ..minimal_schema("<ignored>").1
        };
        assert!(matches!(
            schema.validate_rules(),
            Err(ExtractionError::InvalidSanitizeText { field, .. }) if field == "title_suffix"
        ));
    }

    #[test]
    fn should_store_a_schema_without_sanitize_texts_as_before() {
        let schema = minimal_schema("<ignored>").1;
        let stored = serde_json::to_value(&schema).unwrap();
        assert!(stored.get("sanitize").is_none());

        let with_texts = ProductCssSelectorSchema {
            sanitize: Sanitize::from([(
                SanitizeKey::Description,
                vec!["Versand weltweit möglich.".to_owned()],
            )]),
            ..schema
        };
        let stored = serde_json::to_value(&with_texts).unwrap();
        assert_eq!(
            serde_json::json!({"description": ["Versand weltweit möglich."]}),
            stored["sanitize"]
        );
        assert_eq!(
            with_texts,
            serde_json::from_value::<ProductCssSelectorSchema>(stored).unwrap()
        );
    }

    #[test]
    fn should_refuse_a_schema_whose_sanitize_text_is_too_short() {
        let schema = ProductCssSelectorSchema {
            sanitize: Sanitize::from([(SanitizeKey::Description, vec!["Versand".to_owned()])]),
            ..minimal_schema("<ignored>").1
        };
        assert!(matches!(
            schema.validate_rules(),
            Err(ExtractionError::InvalidSanitizeText { .. })
        ));
    }

    /// A label rule asserts a status, so it belongs on `state` only and must name one the
    /// availability normalization resolves; a line rule never reads the identity, whose value
    /// must not depend on line layout.
    #[rstest::rstest]
    #[case::label_on_state("state", label_rule("verkauft"), true)]
    #[case::sold_in_french("state", label_rule("vendu"), true)]
    #[case::unresolved_label("state", label_rule("wert verkauft"), false)]
    #[case::label_off_state("price", label_rule("sold"), false)]
    #[case::label_as_raw_attribute("rawCondition", label_rule("sold"), false)]
    #[case::line_on_price("price", line_rule("CHF"), true)]
    #[case::line_on_identity("source_listing_id", line_rule("Nr"), false)]
    #[case::line_on_images("images", line_rule("jpg"), false)]
    fn should_take_the_line_and_label_kinds_only_where_they_fit(
        #[case] field: &str,
        #[case] rule: ExtractionRule,
        #[case] accepted: bool,
    ) {
        let mut schema = minimal_schema("<ignored>").1;
        match field {
            "state" => schema.state = Some(rule),
            "price" => schema.price = Some(rule),
            "source_listing_id" => schema.source_listing_id = Some(rule),
            "images" => schema.images = Some(rule),
            key => {
                schema.raw_attributes.insert(key.to_owned(), rule);
            }
        }

        let result = schema.validate_rules();

        assert_eq!(result.is_ok(), accepted, "{field}: {result:?}");
        if !accepted {
            assert!(
                matches!(result, Err(ExtractionError::InvalidKind { .. })),
                "{result:?}"
            );
        }
    }

    fn label_rule(label: &str) -> ExtractionRule {
        ExtractionRule {
            selector: "div.verkauft".into(),
            additional_selectors: vec![],
            extract: ExtractionKind::LabelWhenPresent {
                label: label.into(),
            },
            cardinality: ExtractionCardinality::First,
        }
    }

    fn line_rule(containing: &str) -> ExtractionRule {
        ExtractionRule {
            selector: "p".into(),
            additional_selectors: vec![],
            extract: ExtractionKind::TextLine {
                containing: containing.into(),
            },
            cardinality: ExtractionCardinality::First,
        }
    }

    #[test]
    fn should_keep_equal_raw_attribute_text_from_separate_elements_once_in_order() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
                <span class="material">Walnut</span>
                <span class="material">Brass</span>
                <span class="material">Walnut</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            raw_attributes: [("rawMaterial".to_string(), text_rule_all(".material"))].into(),
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(
            result.raw_attributes.get("rawMaterial"),
            Some(&vec!["Walnut".to_string(), "Brass".to_string()])
        );
    }

    #[test]
    fn should_keep_duplicate_images_as_raw_evidence() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="a.jpg"><img src="a.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            images: Some(attr_rule_all("img", "src")),
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(result.images, vec!["a.jpg", "a.jpg"]);
    }

    #[test]
    fn should_collect_images_from_additional_selectors_in_order() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img class="main" src="main.jpg">
                <img class="thumb" src="thumb1.jpg">
                <img class="thumb" src="thumb2.jpg">
            </body></html>"#,
        );
        let images_rule = ExtractionRule {
            selector: CssSelector::from("img.main"),
            additional_selectors: vec![CssSelector::from("img.thumb")],
            extract: ExtractionKind::Attribute {
                name: HtmlAttributeName::from("src"),
            },
            cardinality: ExtractionCardinality::All,
        };
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(images_rule),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.images, vec!["main.jpg", "thumb1.jpg", "thumb2.jpg"]);
    }

    // -------------------------------------------------------------------------
    // Optional product ID
    // -------------------------------------------------------------------------

    #[test]
    fn should_return_empty_source_listing_id_when_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body><h1>T</h1><span id="state">ok</span><img src="x.jpg"></body></html>"#,
        );
        let (_, schema) = minimal_schema("<ignored>");
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            ..schema
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.source_listing_id, "");
    }

    #[test]
    fn should_return_empty_source_listing_id_when_rule_is_absent() {
        let html = Html::parse_document(product_html());
        let (_, schema) = minimal_schema("<ignored>");
        let schema = ProductCssSelectorSchema {
            source_listing_id: None,
            ..schema
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.source_listing_id, "");
    }

    /// An identity element whose text a `<br>` and a block child split, as a label such
    /// as "Ref:<br>11614" renders on a product page.
    mod identity_text_across_line_breaks {
        use super::*;

        const PAGE: &str = r#"<html><body><div id="product-id">Ref:<br>11614<p>A</p></div><h1>Pair of Windsor Chairs<br>English, c.1830</h1><span id="state">Available</span><img src="/a.jpg"></body></html>"#;

        #[test]
        fn should_join_the_identity_as_written_while_other_text_fields_separate_lines() {
            let (html, schema) = minimal_schema(PAGE);
            let schema = ProductCssSelectorSchema {
                description: Some(text_rule_all("#product-id")),
                ..schema
            };

            let result = schema.apply(&html).unwrap();

            assert_eq!(result.source_listing_id, "Ref:11614A");
            assert_eq!(result.description, vec!["Ref:\n11614\nA"]);
            assert_eq!(
                result.title.as_deref(),
                Some("Pair of Windsor Chairs\nEnglish, c.1830")
            );
        }
    }

    /// An identity rule takes its first non-blank item whatever its cardinality.
    mod blank_identity_items {
        use super::*;

        fn schema_with_identity(identity: ExtractionRule) -> ProductCssSelectorSchema {
            ProductCssSelectorSchema {
                source_listing_id: Some(identity),
                ..required_only_schema()
            }
        }

        #[test]
        fn should_take_the_next_identity_item_of_an_all_rule_whose_first_item_is_blank() {
            let html = Html::parse_document(
                r#"<html><body><span class="sku"> </span><span class="sku">AB  12</span><h1>T</h1><span id="state">ok</span><img src="x.jpg"></body></html>"#,
            );

            let result = schema_with_identity(text_rule_all(".sku"))
                .apply(&html)
                .unwrap();

            assert_eq!(result.source_listing_id, "AB  12");
        }

        #[test]
        fn should_extract_a_blank_identity_when_every_item_of_an_all_rule_is_blank() {
            let html = Html::parse_document(
                r#"<html><body><span class="sku" data-sku=" "></span><h1>T</h1><span id="state">ok</span><img src="x.jpg"></body></html>"#,
            );

            let result = schema_with_identity(attr_rule_all(".sku", "data-sku"))
                .apply(&html)
                .unwrap();

            // As written, like the blank a `first` rule yields; the blank check reports it.
            assert_eq!(result.source_listing_id, " ");
        }
    }

    // -------------------------------------------------------------------------
    // Error cases: mandatory fields
    // -------------------------------------------------------------------------

    #[test]
    fn should_return_err_title_when_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><span id="state">ok</span><img src="x.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let err = schema.apply(&html).unwrap_err();
        assert!(
            matches!(err, ApplySchemaError::Title(_)),
            "unexpected variant: {err}"
        );
    }

    /// A state the page does not show is left out, so the listing keeps its availability.
    #[test]
    fn should_extract_no_state_when_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span class="price">£120</span>
                <img src="x.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: Some(text_rule("span.price")),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.state, None);
        assert_eq!(result.title.as_deref(), Some("T"));
    }

    #[test]
    fn should_extract_no_images_when_bare_image_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert!(result.images.is_empty());
    }

    /// A title element without text is a page that shows no title: the page is captured with
    /// the rest of its extraction. A state element without text leaves the state out.
    mod empty_element {
        use super::*;

        fn untitled_page(state_html: &str) -> Html {
            Html::parse_document(&format!(
                r#"<html><body>
                    <span id="product-id">1208922</span>
                    <div class="item-title"><h1 class="item-title" itemprop="name"></h1></div>
                    {state_html}
                    <img src="/galleries/chandelier-820256-nl-middle.jpg">
                </body></html>"#
            ))
        }

        fn schema() -> ProductCssSelectorSchema {
            ProductCssSelectorSchema {
                title: Some(text_rule("h1.item-title")),
                ..required_only_schema()
            }
        }

        #[test]
        fn should_extract_a_blank_title_with_the_other_fields_when_the_title_element_is_empty() {
            let html = untitled_page(r#"<span id="state">Request for more info</span>"#);

            let result = schema()
                .apply(&html)
                .unwrap_or_else(|err| panic!("an empty title element must not fail apply: {err}"));

            assert_eq!(result.title.as_deref(), Some(""));
            assert_eq!(result.state.as_deref(), Some("Request for more info"));
            assert_eq!(result.source_listing_id, "1208922");
            assert_eq!(
                result.images,
                ["/galleries/chandelier-820256-nl-middle.jpg"]
            );
        }

        #[test]
        fn should_extract_a_blank_state_when_the_state_element_is_empty() {
            let html = Html::parse_document(
                r#"<html><body>
                    <span id="product-id">X</span><h1>T</h1><span id="state"> </span>
                    <span class="price">£120</span><img src="x.jpg">
                </body></html>"#,
            );
            let schema = ProductCssSelectorSchema {
                price: Some(text_rule("span.price")),
                ..required_only_schema()
            };

            let result = schema
                .apply(&html)
                .unwrap_or_else(|err| panic!("an empty state element must not fail apply: {err}"));

            assert_eq!(result.state, None);
        }

        /// A title rule with cardinality `all` whose first element is empty still names the
        /// item when a later element does, so the page is not taken for an untitled one.
        #[test]
        fn should_take_the_first_non_blank_title_of_an_all_rule_whose_first_element_is_empty() {
            let html = untitled_page(
                r#"<span id="state">ok</span><h2 class="item-title">Pair of Chairs</h2>"#,
            );
            let schema = ProductCssSelectorSchema {
                title: Some(text_rule_all("h1.item-title, h2.item-title")),
                ..schema()
            };

            let result = schema
                .apply(&html)
                .unwrap_or_else(|err| panic!("a titled page must apply: {err}"));

            assert_eq!(result.title.as_deref(), Some("Pair of Chairs"));
        }

        #[test]
        fn should_extract_a_blank_title_when_every_element_of_an_all_rule_is_empty() {
            let html = untitled_page(r#"<span id="state">ok</span><h2 class="item-title"> </h2>"#);
            let schema = ProductCssSelectorSchema {
                title: Some(text_rule_all("h1.item-title, h2.item-title")),
                ..schema()
            };

            let result = schema
                .apply(&html)
                .unwrap_or_else(|err| panic!("an untitled page must apply: {err}"));

            assert_eq!(result.title.as_deref(), Some(""));
        }

        /// A page on which the schema finds the title element empty and nothing else that says
        /// what the page offers is no page the schema fits.
        #[test]
        fn should_not_fit_a_page_that_shows_no_title_state_price_or_description() {
            let html = untitled_page("");

            let err = schema().apply(&html).unwrap_err();

            assert!(
                matches!(err, ApplySchemaError::NoProductContent),
                "unexpected variant: {err}"
            );
        }

        /// A removal notice that keeps the item's name shows a title but nothing a product page
        /// offers, so the schema does not fit it and the removal-page check judges it instead.
        #[test]
        fn should_not_fit_a_page_that_shows_only_a_title() {
            let html = Html::parse_document(
                r#"<html><body><main><h1>Biedermeier Chair</h1>
                    <p class="notice">This item is no longer available</p></main></body></html>"#,
            );

            let err = required_only_schema().apply(&html).unwrap_err();

            assert!(
                matches!(err, ApplySchemaError::NoProductContent),
                "unexpected variant: {err}"
            );
        }

        /// Some shops show no name for any item, such as AVK Militaria's empty `<h1>`: the
        /// description, the price and the cart action make the product page.
        #[test]
        fn should_capture_a_page_whose_title_element_is_always_empty() {
            let html = Html::parse_document(
                r#"<html><body><h1></h1>
                    <p class="desc">a picture of rotterdam after the bombing</p>
                    <span class="price">10.00 EUR</span><button>Add to basket</button>
                </body></html>"#,
            );
            let schema = ProductCssSelectorSchema {
                source_listing_id: None,
                title: Some(text_rule("h1")),
                description: Some(text_rule_all("p.desc")),
                price: Some(text_rule("span.price")),
                state: Some(text_rule("button")),
                images: None,
                ..required_only_schema()
            };

            let result = schema
                .apply(&html)
                .unwrap_or_else(|err| panic!("a page without a name must apply: {err}"));

            assert_eq!(result.title(), None);
            assert_eq!(result.price.as_deref(), Some("10.00 EUR"));
            assert_eq!(result.state(), Some("Add to basket"));
        }

        #[test]
        fn should_leave_the_price_empty_when_its_element_is_empty() {
            let html = untitled_page(r#"<span id="state">ok</span><span class="price"> </span>"#);
            let schema = ProductCssSelectorSchema {
                price: Some(text_rule("span.price")),
                ..schema()
            };

            let result = schema
                .apply(&html)
                .unwrap_or_else(|err| panic!("an empty optional element must not fail: {err}"));

            assert_eq!(result.price, None);
        }
    }

    // -------------------------------------------------------------------------
    // Optional fields fail softly (rule present but selector matches nothing)
    // -------------------------------------------------------------------------

    /// A schema with only the required rules configured, so each test below adds
    /// exactly the optional rule it exercises.
    fn required_only_schema() -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    }

    /// A product page that carries every required element but no description,
    /// price or estimate markup.
    fn page_without_optional_elements() -> Html {
        Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="x.jpg">
            </body></html>"#,
        )
    }

    #[test]
    fn should_leave_description_empty_when_rule_present_but_selector_matches_nothing() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            ..required_only_schema()
        };

        let result = schema
            .apply(&html)
            .unwrap_or_else(|err| panic!("optional miss must not fail the page: {err}"));

        assert_eq!(result.title.as_deref(), Some("T"));
        assert_eq!(result.state.as_deref(), Some("ok"));
        assert!(result.description.is_empty());
    }

    #[test]
    fn should_leave_price_empty_when_rule_present_but_selector_matches_nothing() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            price: Some(text_rule("span.price")),
            ..required_only_schema()
        };

        let result = schema
            .apply(&html)
            .unwrap_or_else(|err| panic!("optional miss must not fail the page: {err}"));

        assert_eq!(result.title.as_deref(), Some("T"));
        assert_eq!(result.price, None);
    }

    #[test]
    fn should_leave_price_estimates_empty_when_rules_present_but_selectors_match_nothing() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            price_estimate_min: Some(text_rule("#est-min")),
            price_estimate_max: Some(text_rule("#est-max")),
            ..required_only_schema()
        };

        let result = schema
            .apply(&html)
            .unwrap_or_else(|err| panic!("optional miss must not fail the page: {err}"));

        assert_eq!(result.price_estimate_min, None);
        assert_eq!(result.price_estimate_max, None);
    }

    /// The title rule anchors the schema: a title selector that finds no element fails the
    /// page, whatever the other rules miss.
    #[test]
    fn should_still_fail_closed_when_the_title_rule_matches_nothing_beside_optional_miss() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            title: Some(text_rule("#missing-title")),
            ..required_only_schema()
        };

        let err = schema.apply(&html).unwrap_err();

        assert!(
            matches!(err, ApplySchemaError::Title(_)),
            "unexpected variant: {err}"
        );
    }

    /// A sold page leaves its price out, and many listings their description: neither miss is
    /// a warning.
    #[test]
    fn should_log_description_and_price_misses_at_debug() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            description: Some(text_rule_all("p.desc")),
            price: Some(text_rule("span.price")),
            ..required_only_schema()
        };

        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        schema
            .extract(&html)
            .unwrap_or_else(|err| panic!("optional misses must not fail the page: {err}"));

        let misses = events
            .all()
            .iter()
            .map(|logged| (logged.level, logged.field("field").map(str::to_owned)))
            .collect::<Vec<_>>();
        assert_eq!(
            misses,
            vec![
                (tracing::Level::DEBUG, Some("description".to_owned())),
                (tracing::Level::DEBUG, Some("price".to_owned())),
            ]
        );
    }

    #[test]
    fn should_count_only_the_extracted_fields_the_page_filled() {
        let product = RawExtractedProduct {
            source_listing_id: "SKU-1".to_owned(),
            title: Some("Chair".to_owned()),
            description: vec![String::new(), "  ".to_owned()],
            price: Some("100 EUR".to_owned()),
            price_estimate_min: Some(String::new()),
            price_estimate_max: None,
            state: Some("In Stock".to_owned()),
            images: vec!["/chair.jpg".to_owned()],
            raw_attributes: BTreeMap::from([
                ("material".to_owned(), vec!["oak".to_owned()]),
                ("maker".to_owned(), vec![String::new()]),
            ]),
        };

        // Identity, title, price, state, images and the one filled attribute.
        assert_eq!(product.present_field_count(), 6);
    }

    #[test]
    fn should_keep_every_optional_miss_when_a_required_rule_fails() {
        let html = page_without_optional_elements();
        // `title` is the first required rule, ahead of every optional rule but the identity.
        let schema = ProductCssSelectorSchema {
            title: Some(text_rule("h1.missing")),
            description: Some(text_rule_all("p.desc")),
            price: Some(text_rule("span.price")),
            ..required_only_schema()
        };

        let (events, _guard) = crate::test_support::logged_events::LoggedEvents::capture();
        let application = schema.extract_keeping_misses(&html);

        let err = application.outcome.unwrap_err();
        assert_eq!(err.field(), "title");
        assert_eq!(
            application.optional_misses.to_string(),
            "description: no element matched selector `p.desc` (or any additional selectors); \
             price: no element matched selector `span.price` (or any additional selectors)"
        );
        assert!(events.all().is_empty(), "the caller logs the kept misses");
    }

    // -------------------------------------------------------------------------
    // Error cases: invalid selectors bubble up as the correct variant
    // -------------------------------------------------------------------------

    #[rstest]
    #[case("source_listing_id")]
    #[case("title")]
    #[case("state")]
    #[case("images")]
    fn should_return_invalid_selector_error_for_mandatory_field_when_selector_is_malformed(
        #[case] field: &str,
    ) {
        let html = Html::parse_document(product_html());
        let bad = text_rule("!!! invalid !!!");
        let good_id = text_rule("#product-id");
        let good_h1 = text_rule("h1");
        let good_state = text_rule("#state");
        let good_img = attr_rule_all("img", "src");

        let schema = match field {
            "source_listing_id" => ProductCssSelectorSchema {
                source_listing_id: Some(bad),
                title: Some(good_h1),
                description: None,
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: Some(good_state),
                images: Some(good_img),
                raw_attributes: Default::default(),
                sanitize: Default::default(),
            },
            "title" => ProductCssSelectorSchema {
                source_listing_id: Some(good_id),
                title: Some(bad),
                description: None,
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: Some(good_state),
                images: Some(good_img),
                raw_attributes: Default::default(),
                sanitize: Default::default(),
            },
            "state" => ProductCssSelectorSchema {
                source_listing_id: Some(good_id),
                title: Some(good_h1),
                description: None,
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: Some(bad),
                images: Some(good_img),
                raw_attributes: Default::default(),
                sanitize: Default::default(),
            },
            "images" => ProductCssSelectorSchema {
                source_listing_id: Some(good_id),
                title: Some(good_h1),
                description: None,
                price: None,
                price_estimate_min: None,
                price_estimate_max: None,
                state: Some(good_state),
                images: Some(bad),
                raw_attributes: Default::default(),
                sanitize: Default::default(),
            },
            _ => unreachable!(),
        };

        let err = schema.apply(&html).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains(field),
            "error message should name the field; got: {msg}"
        );
    }

    // -------------------------------------------------------------------------
    // Error message quality
    // -------------------------------------------------------------------------

    #[test]
    fn should_include_field_name_in_error_message_for_source_listing_id() {
        let html = Html::parse_document(product_html());
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("!!! invalid !!!")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        // We only care that the error exists and mentions the field name.
        let err = schema.apply(&html).unwrap_err();
        assert!(err.to_string().contains("source_listing_id"), "{err}");
    }

    #[test]
    fn should_include_field_name_in_error_message_for_price() {
        let html = page_without_optional_elements();
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: Some(text_rule("!!! invalid !!!")),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let err = schema.apply(&html).unwrap_err();
        assert!(err.to_string().contains("price"), "{err}");
    }

    // -------------------------------------------------------------------------
    // Attribute extraction
    // -------------------------------------------------------------------------

    #[test]
    fn should_extract_image_srcs_via_attribute_rule_for_all_cardinality() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <div class="gallery">
                    <img src="a.jpg"><img src="b.jpg"><img src="c.jpg">
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("div.gallery img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();
        assert_eq!(result.images, vec!["a.jpg", "b.jpg", "c.jpg"]);
    }

    /// The only matched `<img>` has no `src`, so no element yields a value; an `<img>` is
    /// image markup rather than a gallery placeholder, and no empty image container
    /// exists.
    #[test]
    fn should_return_err_images_when_img_element_missing_src_attribute() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img alt="no-src">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let err = schema.apply(&html).unwrap_err();
        assert!(
            matches!(
                &err,
                ApplySchemaError::Images(ExtractionError::MissingAttribute { attribute, .. })
                    if attribute == "src"
            ),
            "unexpected variant: {err}"
        );
    }

    /// The `images` rule skips gallery elements without a value whatever its kind
    /// (#2099): an attribute rule skips an `<img>` without its attribute.
    #[test]
    fn should_skip_gallery_img_without_the_attribute_of_an_attribute_images_rule() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <div class="gallery">
                    <img src="a.jpg"><img alt="no-src"><img src="c.jpg">
                </div>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("div.gallery img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(result.images, vec!["a.jpg", "c.jpg"]);
    }

    #[test]
    fn should_extract_first_image_candidate_from_ordered_image_url_group() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="/thumb-100x100.jpg" data-large_image="/full-800x600.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(ExtractionRule {
                selector: CssSelector::from("img"),
                additional_selectors: vec![],
                extract: ExtractionKind::ImageUrl,
                cardinality: ExtractionCardinality::All,
            }),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0], "/full-800x600.jpg");
    }

    #[test]
    fn should_keep_image_url_candidate_groups_and_count_skipped_elements_when_extracting() {
        let html = Html::parse_document(
            r#"<html><body>
                <span id="product-id">X</span><h1>T</h1><span id="state">ok</span>
                <img src="/thumb-100x100.jpg" data-large_image="/full-800x600.jpg">
                <img alt="placeholder">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            images: Some(ExtractionRule {
                selector: CssSelector::from("img"),
                additional_selectors: vec![],
                extract: ExtractionKind::ImageUrl,
                cardinality: ExtractionCardinality::All,
            }),
            ..required_only_schema()
        };

        let extraction = schema.extract(&html).unwrap();
        let applied = schema.apply(&html).unwrap();

        assert_eq!(
            extraction.raw.images,
            vec![format!(
                "/full-800x600.jpg{IMAGE_CANDIDATE_SEPARATOR}/thumb-100x100.jpg"
            )]
        );
        assert_eq!(extraction.skipped_image_elements, 1);
        assert_eq!(
            applied,
            RawExtractedProduct {
                images: vec!["/full-800x600.jpg".to_string()],
                ..extraction.raw
            }
        );
    }

    // -------------------------------------------------------------------------
    // Realistic full-page scenario
    // -------------------------------------------------------------------------

    #[test]
    fn should_extract_complete_product_when_full_schema_applied_to_realistic_page() {
        let html = Html::parse_document(product_html());
        let result = full_schema().apply(&html).unwrap();

        assert_eq!(result.source_listing_id, "SKU-42");
        assert_eq!(result.title.as_deref(), Some("Biedermeier Chair"));
        assert_eq!(
            result.description,
            vec!["A beautiful antique chair", "Circa 1830, walnut wood"]
        );
        assert_eq!(result.price, Some("€ 1.200".to_string()));
        assert_eq!(result.price_estimate_min, None);
        assert_eq!(result.price_estimate_max, None);
        assert_eq!(result.state.as_deref(), Some("In Stock"));
        assert_eq!(
            result.images,
            vec!["/images/chair-front.jpg", "/images/chair-side.jpg"]
        );
    }

    #[test]
    fn should_extract_product_without_optional_fields_when_minimal_schema_applied() {
        let html = Html::parse_document(
            r#"<!DOCTYPE html><html><body>
                <span id="product-id">ITEM-1</span>
                <h1>Vintage Vase</h1>
                <span id="state">sold</span>
                <img src="vase.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        };
        let result = schema.apply(&html).unwrap();

        assert_eq!(result.source_listing_id, "ITEM-1");
        assert_eq!(result.title.as_deref(), Some("Vintage Vase"));
        assert!(result.description.is_empty());
        assert_eq!(result.price, None);
        assert_eq!(result.price_estimate_min, None);
        assert_eq!(result.price_estimate_max, None);
        assert_eq!(result.state.as_deref(), Some("sold"));
        assert_eq!(result.images, vec!["vase.jpg"]);
    }

    #[test]
    fn should_extract_raw_attributes_when_rules_present() {
        let html = Html::parse_document(
            r#"<html><body>
              <h1>Chair</h1>
              <span id="state">Available</span>
              <img src="/chair.jpg">
              <p class="shipping">Shipping takes four to six weeks</p>
              <p class="condition">Good condition with restored polish</p>
              <p class="material">Walnut and brass</p>
              <p class="year">Circa 1830</p>
              <p class="period">Biedermeier period</p>
              <p class="category">Furniture / Seating</p>
              <p class="tags">antique, chair, seating</p>
              <p class="measurements">H 90 cm x W 45 cm x D 50 cm</p>
              <span class="height">90 cm</span>
              <span class="width">45 cm</span>
              <span class="depth">50 cm</span>
              <span class="diameter">30 cm</span>
              <span class="weight">12 kg</span>
              <p class="origin">Southern Germany</p>
              <span class="country">Germany</span>
              <span class="region">Bavaria</span>
              <span class="artist">Marta Maas-Fjetterstrom</span>
              <span class="maker">Chuanlhong Ceramic</span>
              <span class="designer">Eileen Gray</span>
              <span class="brand">Knoll</span>
              <span class="signature">Signed lower right</span>
              <p class="creator-note">School of Antwerp attribution</p>
              <span class="blank">   </span>
            </body></html>"#,
        );
        let mut raw_attributes = BTreeMap::new();
        raw_attributes.insert("rawShipment".to_string(), text_rule_all(".shipping"));
        raw_attributes.insert("rawShipmentNote".to_string(), text_rule_all(".blank"));
        raw_attributes.insert("rawCondition".to_string(), text_rule_all(".condition"));
        raw_attributes.insert("rawMaterial".to_string(), text_rule_all(".material"));
        raw_attributes.insert("rawYear".to_string(), text_rule_all(".year"));
        raw_attributes.insert("rawPeriod".to_string(), text_rule_all(".period"));
        raw_attributes.insert("rawCategoryPath".to_string(), text_rule_all(".category"));
        raw_attributes.insert("rawTags".to_string(), text_rule_all(".tags"));
        raw_attributes.insert(
            "rawMeasurements".to_string(),
            text_rule_all(".measurements"),
        );
        raw_attributes.insert("rawHeight".to_string(), text_rule_all(".height"));
        raw_attributes.insert("rawWidth".to_string(), text_rule_all(".width"));
        raw_attributes.insert("rawDepth".to_string(), text_rule_all(".depth"));
        raw_attributes.insert("rawDiameter".to_string(), text_rule_all(".diameter"));
        raw_attributes.insert("rawWeight".to_string(), text_rule_all(".weight"));
        raw_attributes.insert("rawOrigin".to_string(), text_rule_all(".origin"));
        raw_attributes.insert("rawCountry".to_string(), text_rule_all(".country"));
        raw_attributes.insert("rawRegion".to_string(), text_rule_all(".region"));
        raw_attributes.insert("rawArtistName".to_string(), text_rule_all(".artist"));
        raw_attributes.insert("rawMakerName".to_string(), text_rule_all(".maker"));
        raw_attributes.insert("rawDesignerName".to_string(), text_rule_all(".designer"));
        raw_attributes.insert("rawBrandName".to_string(), text_rule_all(".brand"));
        raw_attributes.insert("rawSignature".to_string(), text_rule_all(".signature"));
        raw_attributes.insert("rawCreatorNote".to_string(), text_rule_all(".creator-note"));
        raw_attributes.insert(
            "rawOriginNote".to_string(),
            text_rule_all(".missing-origin-note"),
        );
        let schema = ProductCssSelectorSchema {
            raw_attributes,
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(
            result.raw_attributes.get("rawShipment"),
            Some(&vec!["Shipping takes four to six weeks".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawCondition"),
            Some(&vec!["Good condition with restored polish".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawMaterial"),
            Some(&vec!["Walnut and brass".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawYear"),
            Some(&vec!["Circa 1830".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawPeriod"),
            Some(&vec!["Biedermeier period".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawCategoryPath"),
            Some(&vec!["Furniture / Seating".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawTags"),
            Some(&vec!["antique, chair, seating".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawMeasurements"),
            Some(&vec!["H 90 cm x W 45 cm x D 50 cm".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawHeight"),
            Some(&vec!["90 cm".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawWidth"),
            Some(&vec!["45 cm".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawDepth"),
            Some(&vec!["50 cm".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawDiameter"),
            Some(&vec!["30 cm".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawWeight"),
            Some(&vec!["12 kg".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawOrigin"),
            Some(&vec!["Southern Germany".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawCountry"),
            Some(&vec!["Germany".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawRegion"),
            Some(&vec!["Bavaria".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawArtistName"),
            Some(&vec!["Marta Maas-Fjetterstrom".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawMakerName"),
            Some(&vec!["Chuanlhong Ceramic".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawDesignerName"),
            Some(&vec!["Eileen Gray".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawBrandName"),
            Some(&vec!["Knoll".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawSignature"),
            Some(&vec!["Signed lower right".to_string()])
        );
        assert_eq!(
            result.raw_attributes.get("rawCreatorNote"),
            Some(&vec!["School of Antwerp attribution".to_string()])
        );
        assert!(!result.raw_attributes.contains_key("rawShipmentNote"));
        assert!(!result.raw_attributes.contains_key("rawOriginNote"));
    }

    /// An attribute rule whose every match is blank yields its blank for the optional
    /// `description`, `price` and raw attributes too, with either cardinality, so the blank
    /// check reports it, while the page still applies.
    #[rstest::rstest]
    #[case::first(attr_rule)]
    #[case::all(attr_rule_all)]
    fn should_extract_the_blank_of_attribute_description_and_raw_attribute_rules(
        #[case] attr_rule: fn(&str, &str) -> ExtractionRule,
    ) {
        let html = Html::parse_document(
            r#"<html><head><meta name="description" content="  "><meta name="description" content=""></head><body>
              <span id="product-id">X</span><h1>Chair</h1><span id="state">ok</span>
              <img src="/chair.jpg">
              <span class="year" data-year="&nbsp;"></span>
              <span class="material" data-material="Oak"></span>
              <span class="price" data-price=" "></span>
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            description: Some(attr_rule("meta[name='description']", "content")),
            price: Some(attr_rule(".price", "data-price")),
            raw_attributes: [
                ("rawYear".to_string(), attr_rule(".year", "data-year")),
                (
                    "rawMaterial".to_string(),
                    attr_rule(".material", "data-material"),
                ),
            ]
            .into(),
            ..required_only_schema()
        };

        let result = schema.apply(&html).unwrap();

        assert_eq!(result.description, vec![""]);
        assert_eq!(result.price.as_deref(), Some(""));
        assert_eq!(
            result.raw_attributes,
            BTreeMap::from([
                ("rawMaterial".to_string(), vec!["Oak".to_string()]),
                ("rawYear".to_string(), vec![String::new()]),
            ])
        );
        let findings = PlausibilityFindings::of(&result, &PageTitleSlots::of(&html));
        assert_eq!(
            findings.as_slice(),
            [
                PlausibilityFinding {
                    field: PlausibilityField::Description,
                    check: PlausibilityCheck::Blank,
                },
                PlausibilityFinding {
                    field: PlausibilityField::Price,
                    check: PlausibilityCheck::Blank,
                },
                PlausibilityFinding {
                    field: PlausibilityField::RawAttribute("rawYear".to_string()),
                    check: PlausibilityCheck::Blank,
                },
            ]
        );
        assert!(!findings.rejects_candidate());
    }

    #[test]
    fn should_ignore_missing_raw_attribute_rule_when_selector_matches_nothing() {
        let html = Html::parse_document(
            r#"<html><body>
              <h1>Chair</h1>
              <span id="state">Available</span>
              <img src="/chair.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            raw_attributes: [
                (
                    "rawMaterial".to_string(),
                    text_rule_all(".missing-material"),
                ),
                ("rawPeriod".to_string(), text_rule_all(".missing-period")),
                (
                    "rawArtistName".to_string(),
                    text_rule_all(".missing-artist"),
                ),
            ]
            .into(),
            ..minimal_schema("<ignored>").1
        };

        let result = schema.apply(&html).unwrap();

        assert!(result.raw_attributes.is_empty());
    }

    #[test]
    fn should_return_err_raw_attribute_when_selector_is_malformed() {
        let html = Html::parse_document(
            r#"<html><body>
              <h1>Chair</h1>
              <span id="state">Available</span>
              <img src="/chair.jpg">
            </body></html>"#,
        );
        let schema = ProductCssSelectorSchema {
            raw_attributes: [("rawMaterial".to_string(), text_rule_all("!!! invalid !!!"))].into(),
            ..minimal_schema("<ignored>").1
        };

        let err = schema.apply(&html).unwrap_err();

        assert!(
            matches!(err, ApplySchemaError::RawAttribute { ref field, .. } if field == "rawMaterial"),
            "unexpected variant: {err}"
        );
    }

    #[test]
    fn should_list_only_unregistered_raw_attribute_keys_in_key_order() {
        let schema = ProductCssSelectorSchema {
            raw_attributes: [
                ("rawShipment".to_string(), text_rule(".shipping")),
                ("rawZed".to_string(), text_rule(".zed")),
                ("rawFoo".to_string(), text_rule(".foo")),
            ]
            .into(),
            ..full_schema()
        };

        assert_eq!(
            schema.unregistered_raw_attribute_keys().collect::<Vec<_>>(),
            vec!["rawFoo", "rawZed"]
        );
    }

    // ─── raw state capture and JSON-LD offers ─────────────────────────

    const STATE_TEXT_PAGE: &str = r#"<html><body><span id="product-id">1</span><h1>Chair</h1>
        <input id="state" type="submit" value="Secure this piece"><img src="/a.jpg"></body></html>"#;

    #[test]
    fn should_capture_the_state_text_raw() {
        let (_, mut schema) = minimal_schema("");
        schema.state.as_mut().unwrap().extract = ExtractionKind::AttributeOrText {
            name: "value".into(),
        };
        let extraction = schema
            .extract(&Html::parse_document(STATE_TEXT_PAGE))
            .unwrap();
        assert_eq!(extraction.raw.state.as_deref(), Some("Secure this piece"));
    }

    fn json_ld_schema() -> ProductCssSelectorSchema {
        use crate::scraper::css_selector::rule::JsonLdOfferProperty;
        let (_, mut schema) = minimal_schema("");
        let script = r#"script[type="application/ld+json"]"#;
        schema.state.as_mut().unwrap().selector = script.into();
        schema.state.as_mut().unwrap().extract = ExtractionKind::JsonLdOffer {
            property: JsonLdOfferProperty::Availability,
        };
        let mut price = schema.title.clone().unwrap();
        price.selector = script.into();
        price.extract = ExtractionKind::JsonLdOffer {
            property: JsonLdOfferProperty::Price,
        };
        schema.price = Some(price);
        schema
    }

    fn json_ld_page(offer: &str) -> Html {
        Html::parse_document(&format!(
            r#"<html><head><script type="application/ld+json">{{"@type":"Product","offers":{offer}}}</script></head>
            <body><span id="product-id">1</span><h1>Chair</h1><img src="/a.jpg"></body></html>"#
        ))
    }

    #[test]
    fn should_take_state_and_price_with_its_currency_from_json_ld() {
        let page = json_ld_page(
            r#"{"price":"1850.00","priceCurrency":"USD","availability":"https://schema.org/InStock"}"#,
        );
        let raw = json_ld_schema().extract(&page).unwrap().raw;
        assert_eq!(raw.state.as_deref(), Some("https://schema.org/InStock"));
        assert_eq!(raw.price.as_deref(), Some("1850.00 USD"));
        assert!(
            PlausibilityFindings::of(&raw, &PageTitleSlots::of(&page))
                .as_slice()
                .is_empty()
        );
    }

    #[test]
    fn should_capture_no_price_for_a_zero_json_ld_offer_price() {
        // Shopify publishes `0.00` for a price-on-request item; the page shows no price.
        let page = json_ld_page(
            r#"{"price":"0.00","priceCurrency":"GBP","availability":"https://schema.org/InStock"}"#,
        );
        let raw = json_ld_schema().extract(&page).unwrap().raw;
        assert_eq!(raw.state.as_deref(), Some("https://schema.org/InStock"));
        assert_eq!(raw.price, None);
    }

    /// A blank JSON-LD availability is no value, like a blank element's text: the state is left
    /// out and the listing keeps its availability.
    #[test]
    fn should_leave_out_a_blank_json_ld_value_like_any_other() {
        let page = json_ld_page(r#"{"price":"1850.00","availability":" "}"#);
        let raw = json_ld_schema().extract(&page).unwrap().raw;
        assert_eq!(raw.state, None);
        assert_eq!(raw.price.as_deref(), Some("1850.00"));
    }
}
