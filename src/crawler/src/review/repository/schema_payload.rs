use crate::scraper::css_selector::product_schema::{
    ProductCssSelectorSchema, validate_rule_for_field,
};
use crate::scraper::css_selector::removed_page_schema::{
    RemovedPageSchema, rebase_reviewed_removed_page_schemas,
};
use crate::scraper::css_selector::rule::{ExtractionError, ExtractionRule};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

use super::ReviewRepositoryError;
use serde::{Deserialize, Deserializer, Serialize};

/// Why a product-schema candidate is refused, named for the reviewer who has to repair it.
#[derive(Debug, thiserror::Error)]
pub enum ProductSchemaCandidateFailure {
    #[error("the candidate does not decode: {0}")]
    Undecodable(#[source] serde_json::Error),
    #[error("the candidate holds no schema")]
    NoSchema,
    /// `source` names the rule's selector and why it is invalid.
    #[error("schema {schema_index}, field `{field}`: {source}")]
    InvalidRule {
        schema_index: usize,
        /// The field's name on the wire, a raw attribute as `raw_attributes.<key>`.
        field: String,
        #[source]
        source: ExtractionError,
    },
}

/// The candidate a product-schema review holds, as its `candidate_payload` stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProductSchemaReviewCandidate {
    pub(super) schemas: Vec<ProductCssSelectorSchema>,
    /// The ListingSource's removed-page templates as the reviewer would have them: the review
    /// opens with the stored ones, and approval replaces the stored list with this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) removed_page_schemas: Vec<RemovedPageSchema>,
}

impl ProductSchemaReviewCandidate {
    /// Decodes and validates a candidate payload, templates included, as approval needs it.
    pub(super) fn parse(
        candidate_payload: &serde_json::Value,
    ) -> Result<Self, ReviewRepositoryError> {
        let candidate = Self::read(candidate_payload)?;
        validate_removed_page_schemas(&candidate.removed_page_schemas)?;
        Ok(candidate)
    }

    /// Decodes a candidate to show, evaluate or edit it, validating its schemas but not its
    /// removed-page templates: the review opens with the ListingSource's stored templates, and
    /// one that today's validation rejects must stay visible for the reviewer to fix or retire,
    /// without blocking edits that leave it as it is. Approving the candidate, or saving changed
    /// templates, still refuses it.
    pub(super) fn read(
        candidate_payload: &serde_json::Value,
    ) -> Result<Self, ReviewRepositoryError> {
        let candidate = Self::decode_stored(candidate_payload)
            .map_err(ProductSchemaCandidateFailure::Undecodable)?;
        validate_product_schemas(&candidate.schemas)?;
        Ok(candidate)
    }

    /// Why the stored `candidate_payload` fails what [`Self::parse`] checks before approval, `None`
    /// once it passes: it does not decode, holds no schema, a schema has an invalid rule, or a
    /// removed-page template fails validation.
    pub(super) fn validation_failure(candidate_payload: &serde_json::Value) -> Option<String> {
        Self::parse(candidate_payload)
            .err()
            .map(|error| match error {
                ReviewRepositoryError::RefusedProductSchemaCandidate(failure) => {
                    failure.to_string()
                }
                other => other.to_string(),
            })
    }

    pub(super) fn new(
        schemas: &[ProductCssSelectorSchema],
        removed_page_schemas: Vec<RemovedPageSchema>,
    ) -> Self {
        Self {
            schemas: schemas.to_vec(),
            removed_page_schemas,
        }
    }

    /// Decodes a stored candidate without validating it, to compare it with the live schemas or
    /// to apply an edit to it: a candidate that today's validation rejects is still a fact about
    /// what was approved or what the reviewer has so far.
    pub(super) fn decode_stored(
        candidate_payload: &serde_json::Value,
    ) -> Result<Self, serde_json::Error> {
        serde_json::from_value::<Self>(candidate_payload.clone())
    }

    /// This candidate holding `schemas` instead of its own.
    pub(super) fn with_schemas(self, schemas: Vec<ProductCssSelectorSchema>) -> Self {
        Self { schemas, ..self }
    }

    pub(super) fn to_payload(&self) -> Result<serde_json::Value, ReviewRepositoryError> {
        Ok(serde_json::to_value(self)?)
    }

    /// SHA-256 of this candidate's schemas and removed-page templates, equal for equal
    /// candidates: their serialization keeps field order and sorts raw attribute keys.
    pub(super) fn fingerprint(&self) -> Result<String, ReviewRepositoryError> {
        Ok(Sha256::digest(serde_json::to_vec(self)?)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// The product-schema configuration approving this reviewed candidate makes live: its schemas
    /// as they are, and its removed-page templates rebased onto the changes other writers made to
    /// the `stored` list since the review read it as `base`. The live matrix evaluates exactly
    /// this, and approval stores exactly this.
    pub(super) fn going_live(
        &self,
        base: &[RemovedPageSchema],
        stored: &[RemovedPageSchema],
    ) -> Self {
        Self {
            schemas: self.schemas.clone(),
            removed_page_schemas: rebase_reviewed_removed_page_schemas(
                base,
                self.removed_page_schemas.clone(),
                stored,
            ),
        }
    }
}

/// A reviewer's edit of a product-schema review's candidate, as `POST
/// /api/reviews/{id}/candidate` sends it: the schemas that replace the candidate's and, when the
/// key is present, the removed-page templates that replace its templates.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProductSchemaCandidateEdit {
    schemas: Vec<ProductCssSelectorSchema>,
    /// Left out, the candidate keeps its templates, so an edit of the schemas alone never
    /// retires them; an empty list retires every one.
    #[serde(default, deserialize_with = "present")]
    removed_page_schemas: Option<Vec<RemovedPageSchema>>,
}

impl ProductSchemaCandidateEdit {
    /// Decodes an edit and validates its schemas.
    pub(super) fn parse(payload: &serde_json::Value) -> Result<Self, ReviewRepositoryError> {
        let edit = serde_json::from_value::<Self>(payload.clone())
            .map_err(ProductSchemaCandidateFailure::Undecodable)?;
        validate_product_schemas(&edit.schemas)?;
        Ok(edit)
    }

    /// The candidate this edit makes of `current`: the edit's schemas, and its templates when
    /// it carries a list that differs from `current`'s, validated; otherwise `current`'s
    /// templates as they are, so one that today's validation rejects refuses approval but not an
    /// edit that leaves it alone. The schemas may introduce only registered raw attribute keys.
    pub(super) fn apply_to(
        self,
        current: &ProductSchemaReviewCandidate,
    ) -> Result<ProductSchemaReviewCandidate, ReviewRepositoryError> {
        refuse_unregistered_raw_attribute_keys(&current.schemas, &self.schemas)?;
        let removed_page_schemas = match self.removed_page_schemas {
            Some(templates) if templates != current.removed_page_schemas => {
                validate_removed_page_schemas(&templates)?;
                templates
            }
            _ => current.removed_page_schemas.clone(),
        };
        Ok(ProductSchemaReviewCandidate {
            schemas: self.schemas,
            removed_page_schemas,
        })
    }
}

/// Decodes a key that is present, so an explicit `null` is refused like any other malformed
/// value instead of reading as a left-out key.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Validates the rules of every schema, as [`ProductCssSelectorSchema::validate_rules`] does,
/// including the kinds each field takes, and names the first invalid rule by its schema and field.
pub(super) fn validate_product_schemas(
    schemas: &[ProductCssSelectorSchema],
) -> Result<(), ProductSchemaCandidateFailure> {
    if schemas.is_empty() {
        return Err(ProductSchemaCandidateFailure::NoSchema);
    }
    schemas
        .iter()
        .enumerate()
        .try_for_each(|(schema_index, schema)| {
            SchemaField::rules_of(schema).try_for_each(|(field, rule)| {
                let field = field.to_string();
                validate_rule_for_field(&field, rule).map_err(|source| {
                    ProductSchemaCandidateFailure::InvalidRule {
                        schema_index,
                        field,
                        source,
                    }
                })
            })?;
            match schema.sanitize.invalid() {
                Some(invalid) => Err(ProductSchemaCandidateFailure::InvalidRule {
                    schema_index,
                    field: format!("sanitize.{}", invalid.field.as_str()),
                    source: invalid.into(),
                }),
                None => Ok(()),
            }
        })
}

/// Validates removed-page templates against the contract a generated template meets.
fn validate_removed_page_schemas(
    removed_page_schemas: &[RemovedPageSchema],
) -> Result<(), ReviewRepositoryError> {
    removed_page_schemas
        .iter()
        .enumerate()
        .try_for_each(|(index, schema)| {
            schema
                .validate()
                .map_err(|reason| ReviewRepositoryError::InvalidRemovedPageTemplate {
                    index,
                    reason,
                })
        })
}

/// Whether the stored candidate of an approved review is the ListingSource's `live` schema list,
/// the condition for editing the live list through that review. A stored candidate that no longer
/// decodes is not provably the live list, and no list is live before the first approval.
pub(super) fn holds_live_schemas(
    stored_candidate_payload: &serde_json::Value,
    live: Option<&[ProductCssSelectorSchema]>,
) -> bool {
    live.is_some_and(|live| {
        ProductSchemaReviewCandidate::decode_stored(stored_candidate_payload)
            .is_ok_and(|stored| stored.schemas == live)
    })
}

/// The candidate in `candidate_payload` with `field` of the schema at `schema_index` set to
/// `rule`, its schemas validated and introducing only registered raw attribute keys. Its
/// removed-page templates pass through as they are.
pub(super) fn update_schema_field_payload(
    candidate_payload: &serde_json::Value,
    schema_index: usize,
    field: &str,
    rule: Option<ExtractionRule>,
) -> Result<ProductSchemaReviewCandidate, ReviewRepositoryError> {
    let candidate = ProductSchemaReviewCandidate::read(candidate_payload)?;
    let mut schemas = candidate.schemas.clone();
    let Some(schema) = schemas.get_mut(schema_index) else {
        return Err(ReviewRepositoryError::InvalidSchemaField(format!(
            "schema index {schema_index}"
        )));
    };

    SchemaField::parse(field)?.set_rule(schema, rule)?;
    validate_product_schemas(&schemas)?;
    refuse_unregistered_raw_attribute_keys(&candidate.schemas, &schemas)?;
    Ok(candidate.with_schemas(schemas))
}

/// Refuses `edited` schemas that introduce a raw attribute key outside the registry. A key one of
/// the `current` schemas already holds, such as one generated before the registry named its keys,
/// stays editable and removable.
fn refuse_unregistered_raw_attribute_keys(
    current: &[ProductCssSelectorSchema],
    edited: &[ProductCssSelectorSchema],
) -> Result<(), ReviewRepositoryError> {
    let current_keys: BTreeSet<&str> = current
        .iter()
        .flat_map(|schema| schema.raw_attributes.keys().map(String::as_str))
        .collect();
    match edited
        .iter()
        .flat_map(ProductCssSelectorSchema::unregistered_raw_attribute_keys)
        .find(|key| !current_keys.contains(key))
    {
        Some(key) => Err(ReviewRepositoryError::UnregisteredRawAttributeKey(
            key.to_owned(),
        )),
        None => Ok(()),
    }
}

/// A rule of a product schema that a field edit sets or deletes, named on the wire by the
/// schema's JSON key, a raw attribute as `raw_attributes.<key>`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SchemaField {
    SourceListingId,
    Title,
    Description,
    Price,
    PriceEstimateMin,
    PriceEstimateMax,
    State,
    Images,
    RawAttribute(String),
}

const RAW_ATTRIBUTE_FIELD_PREFIX: &str = "raw_attributes.";

impl SchemaField {
    /// The rules `schema` holds, each with its field.
    fn rules_of(
        schema: &ProductCssSelectorSchema,
    ) -> impl Iterator<Item = (Self, &ExtractionRule)> {
        [
            (Self::SourceListingId, schema.source_listing_id.as_ref()),
            (Self::Title, schema.title.as_ref()),
            (Self::Description, schema.description.as_ref()),
            (Self::Price, schema.price.as_ref()),
            (Self::PriceEstimateMin, schema.price_estimate_min.as_ref()),
            (Self::PriceEstimateMax, schema.price_estimate_max.as_ref()),
            (Self::State, schema.state.as_ref()),
            (Self::Images, schema.images.as_ref()),
        ]
        .into_iter()
        .filter_map(|(field, rule)| rule.map(|rule| (field, rule)))
        .chain(
            schema
                .raw_attributes
                .iter()
                .map(|(key, rule)| (Self::RawAttribute(key.clone()), rule)),
        )
    }

    fn parse(field: &str) -> Result<Self, ReviewRepositoryError> {
        if let Some(key) = field.strip_prefix(RAW_ATTRIBUTE_FIELD_PREFIX) {
            if key.is_empty() || key.trim() != key {
                return Err(ReviewRepositoryError::InvalidSchemaField(field.into()));
            }
            return Ok(Self::RawAttribute(key.to_owned()));
        }
        Ok(match field {
            "source_listing_id" => Self::SourceListingId,
            "title" => Self::Title,
            "description" => Self::Description,
            "price" => Self::Price,
            "price_estimate_min" => Self::PriceEstimateMin,
            "price_estimate_max" => Self::PriceEstimateMax,
            "state" => Self::State,
            "images" => Self::Images,
            other => return Err(ReviewRepositoryError::InvalidSchemaField(other.into())),
        })
    }

    /// Sets this field of `schema` to `rule`, or deletes it when `rule` is `None`.
    fn set_rule(
        &self,
        schema: &mut ProductCssSelectorSchema,
        rule: Option<ExtractionRule>,
    ) -> Result<(), ReviewRepositoryError> {
        match self {
            Self::SourceListingId => schema.source_listing_id = rule,
            Self::Title => schema.title = rule,
            Self::Description => schema.description = rule,
            Self::Price => schema.price = rule,
            Self::PriceEstimateMin => schema.price_estimate_min = rule,
            Self::PriceEstimateMax => schema.price_estimate_max = rule,
            Self::State => schema.state = rule,
            Self::Images => schema.images = rule,
            Self::RawAttribute(key) => match rule {
                Some(rule) => {
                    schema.raw_attributes.insert(key.clone(), rule);
                }
                None => {
                    schema.raw_attributes.remove(key);
                }
            },
        }
        Ok(())
    }
}

/// The field's name on the wire: the schema's JSON key, a raw attribute as
/// `raw_attributes.<key>`.
impl std::fmt::Display for SchemaField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::SourceListingId => "source_listing_id",
            Self::Title => "title",
            Self::Description => "description",
            Self::Price => "price",
            Self::PriceEstimateMin => "price_estimate_min",
            Self::PriceEstimateMax => "price_estimate_max",
            Self::State => "state",
            Self::Images => "images",
            Self::RawAttribute(key) => return write!(f, "{RAW_ATTRIBUTE_FIELD_PREFIX}{key}"),
        };
        f.write_str(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::{
        CssSelector, ExtractionCardinality, ExtractionKind, ExtractionRule,
    };

    fn text_rule(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        }
    }

    fn image_rule(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Attribute { name: "src".into() },
            cardinality: ExtractionCardinality::All,
        }
    }

    fn schema(title_selector: &str) -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("#product-id")),
            title: Some(text_rule(title_selector)),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("#state")),
            images: Some(image_rule("img")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    }

    #[test]
    fn rejects_missing_empty_and_unknown_product_schema_candidate_fields() {
        for payload in [
            serde_json::json!({}),
            serde_json::json!({ "schemas": [] }),
            serde_json::json!({ "schemas": [], "unexpected": true }),
        ] {
            assert!(matches!(
                ProductSchemaReviewCandidate::parse(&payload),
                Err(ReviewRepositoryError::RefusedProductSchemaCandidate(_))
            ));
        }
    }

    fn removed_page_template(selector: &str, regex: &str) -> serde_json::Value {
        serde_json::json!({ "selector": selector, "regex": regex })
    }

    #[test]
    fn should_parse_a_candidate_with_a_removed_page_template_and_keep_it_through_field_edits() {
        let payload = serde_json::json!({
            "schemas": [schema("h1.product")],
            "removed_page_schemas": [removed_page_template(".notice", "no longer available")],
        });

        let edited = update_schema_field_payload(&payload, 0, "price", Some(text_rule(".price")))
            .expect("field edit keeps a valid candidate");

        assert_eq!(edited.removed_page_schemas.len(), 1);
        assert_eq!(
            edited
                .to_payload()
                .ok()
                .map(|payload| payload["removed_page_schemas"].clone()),
            Some(payload["removed_page_schemas"].clone())
        );
    }

    #[test]
    fn should_store_a_candidate_without_templates_in_its_previous_shape() {
        let payload = serde_json::json!({ "schemas": [schema("h1.product")] });

        let candidate = ProductSchemaReviewCandidate::parse(&payload).expect("valid candidate");

        assert_eq!(candidate.to_payload().ok(), Some(payload));
    }

    #[test]
    fn should_reject_a_removed_page_template_the_generated_contract_rejects() {
        for (index, template) in [
            removed_page_template(".notice", ".*"),
            removed_page_template("[", "no longer available"),
            serde_json::json!({ "selector": ".notice" }),
            serde_json::json!({ "selector": ".notice", "text": "sold", "regex": "sold" }),
        ]
        .into_iter()
        .enumerate()
        {
            let payload = serde_json::json!({
                "schemas": [schema("h1.product")],
                "removed_page_schemas": [template],
            });

            assert!(
                matches!(
                    ProductSchemaReviewCandidate::parse(&payload),
                    Err(ReviewRepositoryError::InvalidRemovedPageTemplate { index: 0, .. })
                ),
                "template {index} must be rejected"
            );
        }
    }

    /// A candidate holding `templates`, decoded the way an edit reads the stored candidate.
    fn current_candidate(templates: serde_json::Value) -> ProductSchemaReviewCandidate {
        ProductSchemaReviewCandidate::read(&serde_json::json!({
            "schemas": [schema("h1.product")],
            "removed_page_schemas": templates,
        }))
        .expect("readable candidate")
    }

    fn edit(payload: serde_json::Value) -> ProductSchemaCandidateEdit {
        ProductSchemaCandidateEdit::parse(&payload).expect("valid edit")
    }

    #[test]
    fn should_keep_the_current_templates_when_an_edit_leaves_them_out() {
        let current =
            current_candidate(serde_json::json!([removed_page_template(".notice", ".*")]));

        let edited = edit(serde_json::json!({ "schemas": [schema("h1.edited")] }))
            .apply_to(&current)
            .expect("an edit of the schemas alone keeps the templates unvalidated");

        assert_eq!(edited.schemas, vec![schema("h1.edited")]);
        assert_eq!(edited.removed_page_schemas, current.removed_page_schemas);
    }

    #[test]
    fn should_retire_every_template_when_an_edit_sends_an_empty_list() {
        let current = current_candidate(serde_json::json!([removed_page_template(
            ".notice",
            "no longer available"
        )]));

        let edited = edit(serde_json::json!({
            "schemas": [schema("h1.product")],
            "removed_page_schemas": [],
        }))
        .apply_to(&current)
        .expect("an empty list is a valid replacement");

        assert!(edited.removed_page_schemas.is_empty());
    }

    #[test]
    fn should_validate_templates_only_when_an_edit_changes_them() {
        let rejected = removed_page_template(".notice", ".*");
        let current = current_candidate(serde_json::json!([rejected.clone()]));

        let unchanged = edit(serde_json::json!({
            "schemas": [schema("h1.edited")],
            "removed_page_schemas": [rejected.clone()],
        }))
        .apply_to(&current);
        let changed = edit(serde_json::json!({
            "schemas": [schema("h1.product")],
            "removed_page_schemas": [rejected, removed_page_template(".notice", "sold")],
        }))
        .apply_to(&current);

        assert!(
            matches!(unchanged, Ok(candidate) if candidate.removed_page_schemas == current.removed_page_schemas)
        );
        assert!(matches!(
            changed,
            Err(ReviewRepositoryError::InvalidRemovedPageTemplate { index: 0, .. })
        ));
    }

    #[test]
    fn should_refuse_an_edit_with_null_templates_or_invalid_schemas() {
        for payload in [
            serde_json::json!({ "schemas": [schema("h1.product")], "removed_page_schemas": null }),
            serde_json::json!({ "schemas": [] }),
            serde_json::json!({ "schemas": [schema("[")] }),
            serde_json::json!({ "schemas": [schema("h1.product")], "unexpected": true }),
        ] {
            assert!(
                matches!(
                    ProductSchemaCandidateEdit::parse(&payload),
                    Err(ReviewRepositoryError::RefusedProductSchemaCandidate(_))
                ),
                "{payload} must be refused"
            );
        }
    }

    #[test]
    fn should_keep_a_template_validation_rejects_through_a_field_edit() {
        let payload = serde_json::json!({
            "schemas": [schema("h1.product")],
            "removed_page_schemas": [removed_page_template(".notice", ".*")],
        });

        let edited = update_schema_field_payload(&payload, 0, "price", Some(text_rule(".price")))
            .expect("a field edit leaves the templates alone");

        assert_eq!(
            edited
                .to_payload()
                .ok()
                .map(|payload| payload["removed_page_schemas"].clone()),
            Some(payload["removed_page_schemas"].clone())
        );
    }

    #[test]
    fn parses_non_empty_product_schema_candidate() {
        let payload = serde_json::json!({ "schemas": [schema("h1.product")] });

        let parsed = ProductSchemaReviewCandidate::parse(&payload);

        assert!(matches!(parsed, Ok(candidate) if candidate.schemas.len() == 1));
    }

    #[test]
    fn rejects_invalid_primary_and_additional_css_selectors() {
        let invalid_primary = serde_json::json!({ "schemas": [schema("[")] });
        let mut invalid_additional_schema = schema("h1.product");
        invalid_additional_schema
            .title
            .as_mut()
            .unwrap()
            .additional_selectors
            .push(CssSelector::from("["));
        let invalid_additional = serde_json::json!({ "schemas": [invalid_additional_schema] });

        for payload in [invalid_primary, invalid_additional] {
            assert!(matches!(
                ProductSchemaReviewCandidate::parse(&payload),
                Err(ReviewRepositoryError::RefusedProductSchemaCandidate(_))
            ));
        }
    }

    /// A refused schema names the schema, the field on the wire, the selector and why it fails.
    #[test]
    fn should_name_the_schema_field_and_selector_of_an_invalid_rule() {
        let mut invalid_additional = schema("h1.product");
        invalid_additional.price = Some(ExtractionRule {
            additional_selectors: vec![CssSelector::from("[")],
            ..text_rule(".price")
        });
        let invalid_raw_attribute = with_raw_attribute(schema("h1.product"), "rawMaterial", "a[");
        let mut invalid_sanitize = schema("h1.product");
        invalid_sanitize.sanitize = crate::scraper::css_selector::sanitize::Sanitize::from([(
            crate::scraper::css_selector::sanitize::SanitizedField::Description,
            vec!["Versand".to_owned()],
        )]);
        let cases = [
            (
                vec![schema("h1.product"), schema("h1[")],
                "invalid ProductSchema review candidate: schema 1, field `title`: invalid CSS selector `h1[`:",
            ),
            (
                vec![invalid_additional],
                "invalid ProductSchema review candidate: schema 0, field `price`: invalid CSS selector `[`:",
            ),
            (
                vec![invalid_raw_attribute],
                "invalid ProductSchema review candidate: schema 0, field `raw_attributes.rawMaterial`: invalid CSS selector `a[`:",
            ),
            (
                vec![invalid_sanitize],
                "invalid ProductSchema review candidate: schema 0, field `sanitize.description`: sanitize text `Versand` of `description` is unusable:",
            ),
        ];

        for (schemas, expected) in cases {
            let payload = serde_json::json!({ "schemas": schemas });
            let refusals = [
                ProductSchemaCandidateEdit::parse(&payload).map(|_| ()),
                ProductSchemaReviewCandidate::parse(&payload).map(|_| ()),
            ];

            for refusal in refusals {
                let message = refusal.map_err(|error| error.to_string());
                assert!(
                    message
                        .as_ref()
                        .is_err_and(|message| message.starts_with(expected)),
                    "{message:?} must start with {expected}"
                );
            }
        }
    }

    /// A field edit that makes a rule invalid is refused with the field it edited.
    #[test]
    fn should_name_the_edited_field_when_a_field_edit_makes_its_rule_invalid() {
        let error = update_schema_field_payload(
            &serde_json::json!({ "schemas": [schema("h1.product")] }),
            0,
            "raw_attributes.rawMaterial",
            Some(text_rule("a[")),
        )
        .map(|_| ())
        .map_err(|error| error.to_string());

        assert!(
            error.as_ref().is_err_and(|message| message.starts_with(
                "invalid ProductSchema review candidate: schema 0, field `raw_attributes.rawMaterial`: invalid CSS selector `a[`:"
            )),
            "{error:?}"
        );
    }

    /// A field edit is held to the kinds each field takes, as a generated schema is: a presence
    /// label outside `state` or a line read on the identity is refused with the edited field, and
    /// a presence label on `state` is staged.
    #[test]
    fn should_refuse_a_field_edit_whose_kind_the_field_does_not_take() {
        let payload = serde_json::json!({ "schemas": [schema("h1.product")] });
        let rule = |extract: serde_json::Value| -> ExtractionRule {
            let mut rule = serde_json::json!({ "selector": "div.wert.verkauft" });
            rule.as_object_mut()
                .expect("object")
                .extend(extract.as_object().expect("object").clone());
            serde_json::from_value(rule).expect("rule decodes")
        };
        let label = || rule(serde_json::json!({ "type": "label_when_present", "label": "sold" }));
        let line = || rule(serde_json::json!({ "type": "text_line", "containing": "CHF" }));
        let refusal = |field: &str, rule: ExtractionRule| {
            update_schema_field_payload(&payload, 0, field, Some(rule))
                .map(|_| ())
                .map_err(|error| error.to_string())
        };

        for (field, rule) in [
            ("price", label()),
            ("raw_attributes.rawCondition", label()),
            ("source_listing_id", line()),
            ("images", line()),
        ] {
            let error = refusal(field, rule);
            assert!(
                error
                    .as_ref()
                    .is_err_and(|message| message.starts_with(&format!(
                        "invalid ProductSchema review candidate: schema 0, field `{field}`:"
                    ))),
                "{field}: {error:?}"
            );
        }
        assert_eq!(refusal("state", label()), Ok(()));
    }

    /// An edit that does not decode is refused with what serde could not decode, such as an
    /// unknown key, and an empty edit with that it holds no schema.
    #[test]
    fn should_say_why_an_edit_does_not_decode_or_holds_no_schema() {
        let unknown_key = ProductSchemaCandidateEdit::parse(
            &serde_json::json!({ "schemas": [schema("h1.product")], "unexpected": true }),
        )
        .map(|_| ())
        .map_err(|error| error.to_string());
        let empty = ProductSchemaCandidateEdit::parse(&serde_json::json!({ "schemas": [] }))
            .map(|_| ())
            .map_err(|error| error.to_string());

        assert!(
            unknown_key.as_ref().is_err_and(|message| message.starts_with(
                "invalid ProductSchema review candidate: the candidate does not decode: unknown field `unexpected`"
            )),
            "{unknown_key:?}"
        );
        assert_eq!(
            empty,
            Err("invalid ProductSchema review candidate: the candidate holds no schema".to_owned())
        );
    }

    #[test]
    fn update_schema_rule_deletes_optional_rule() {
        let mut schema = schema("h1.template-a");
        schema.price = Some(text_rule(".price"));

        let candidate = update_schema_field_payload(
            &serde_json::json!({ "schemas": [schema] }),
            0,
            "price",
            None,
        )
        .expect("optional price rule can be deleted");

        assert!(candidate.schemas[0].price.is_none());
    }

    /// Every field is optional, the title among them.
    #[test]
    fn update_schema_rule_deletes_the_title_rule() {
        let schema = schema("h1.template-a");

        let candidate = update_schema_field_payload(
            &serde_json::json!({ "schemas": [schema] }),
            0,
            "title",
            None,
        )
        .expect("the title rule can be deleted");

        assert!(candidate.schemas[0].title.is_none());
    }

    #[test]
    fn update_schema_field_payload_rejects_invalid_new_rule() {
        let err = update_schema_field_payload(
            &serde_json::json!({ "schemas": [schema("h1.template-a")] }),
            0,
            "title",
            Some(text_rule("[")),
        )
        .unwrap_err();

        assert!(matches!(
            err,
            ReviewRepositoryError::RefusedProductSchemaCandidate(_)
        ));
    }

    #[test]
    fn update_schema_field_payload_rejects_empty_schema_payload() {
        let err =
            update_schema_field_payload(&serde_json::json!({ "schemas": [] }), 0, "price", None)
                .unwrap_err();

        assert!(matches!(
            err,
            ReviewRepositoryError::RefusedProductSchemaCandidate(_)
        ));
    }

    fn with_raw_attribute(
        mut schema: ProductCssSelectorSchema,
        key: &str,
        selector: &str,
    ) -> ProductCssSelectorSchema {
        schema
            .raw_attributes
            .insert(key.to_owned(), text_rule(selector));
        schema
    }

    #[test]
    fn should_set_and_delete_a_raw_attribute_rule_when_the_field_names_its_key() {
        let payload = serde_json::json!({ "schemas": [schema("h1.product")] });

        let added = update_schema_field_payload(
            &payload,
            0,
            "raw_attributes.rawMaterial",
            Some(text_rule(".material")),
        )
        .expect("a registered key can be added");
        let deleted = update_schema_field_payload(
            &added.to_payload().expect("serializable candidate"),
            0,
            "raw_attributes.rawMaterial",
            None,
        )
        .expect("a raw attribute rule can be deleted");

        assert_eq!(
            added.schemas[0].raw_attributes.get("rawMaterial"),
            Some(&text_rule(".material"))
        );
        assert!(deleted.schemas[0].raw_attributes.is_empty());
    }

    #[test]
    fn should_refuse_a_raw_attribute_field_without_a_key() {
        for field in [
            "raw_attributes.",
            "raw_attributes. rawMaterial",
            "raw_attributes",
        ] {
            let result = update_schema_field_payload(
                &serde_json::json!({ "schemas": [schema("h1.product")] }),
                0,
                field,
                Some(text_rule(".material")),
            );

            assert!(
                matches!(result, Err(ReviewRepositoryError::InvalidSchemaField(_))),
                "{field} must be refused"
            );
        }
    }

    #[test]
    fn should_refuse_a_field_edit_that_adds_an_unregistered_raw_attribute_key() {
        let result = update_schema_field_payload(
            &serde_json::json!({ "schemas": [schema("h1.product")] }),
            0,
            "raw_attributes.rawFoo",
            Some(text_rule(".foo")),
        );

        assert!(matches!(
            result,
            Err(ReviewRepositoryError::UnregisteredRawAttributeKey(key)) if key == "rawFoo"
        ));
    }

    #[test]
    fn should_keep_an_unregistered_raw_attribute_key_editable_when_the_candidate_holds_it() {
        let payload = serde_json::json!({
            "schemas": [with_raw_attribute(schema("h1.product"), "rawLegacy", ".legacy"), schema("h1.sold")],
        });

        let edited = update_schema_field_payload(
            &payload,
            1,
            "raw_attributes.rawLegacy",
            Some(text_rule(".legacy-sold")),
        )
        .expect("a key the candidate holds stays editable");
        let deleted = update_schema_field_payload(&payload, 0, "raw_attributes.rawLegacy", None)
            .expect("a key the candidate holds stays removable");

        assert_eq!(
            edited.schemas[1].raw_attributes.get("rawLegacy"),
            Some(&text_rule(".legacy-sold"))
        );
        assert!(deleted.schemas[0].raw_attributes.is_empty());
    }

    #[test]
    fn should_refuse_a_candidate_edit_that_introduces_an_unregistered_raw_attribute_key() {
        let current = ProductSchemaReviewCandidate::read(&serde_json::json!({
            "schemas": [with_raw_attribute(schema("h1.product"), "rawLegacy", ".legacy")],
        }))
        .expect("readable candidate");

        let kept = edit(serde_json::json!({
            "schemas": [
                with_raw_attribute(schema("h1.product"), "rawLegacy", ".legacy"),
                with_raw_attribute(schema("h1.sold"), "rawCondition", ".condition"),
            ],
        }))
        .apply_to(&current);
        let introduced = edit(serde_json::json!({
            "schemas": [with_raw_attribute(schema("h1.product"), "rawInvented", ".invented")],
        }))
        .apply_to(&current);

        assert!(matches!(kept, Ok(candidate) if candidate.schemas.len() == 2));
        assert!(matches!(
            introduced,
            Err(ReviewRepositoryError::UnregisteredRawAttributeKey(key)) if key == "rawInvented"
        ));
    }

    #[test]
    fn should_hold_the_live_schemas_only_when_the_stored_candidate_is_the_live_list() {
        let stored = serde_json::json!({ "schemas": [schema("h1.product")] });
        let live = [schema("h1.product")];
        let changed = [schema("h1.product"), schema("h1.sold")];

        assert!(holds_live_schemas(&stored, Some(&live)));
        assert!(!holds_live_schemas(&stored, Some(&changed)));
        assert!(!holds_live_schemas(&stored, None));
        assert!(!holds_live_schemas(
            &serde_json::json!({ "schemas": [], "unexpected": true }),
            Some(&live)
        ));
    }

    /// A stored candidate names a validation failure exactly when approval's [`parse`] refuses
    /// it, and says what fails.
    ///
    /// [`parse`]: ProductSchemaReviewCandidate::parse
    #[test]
    fn should_name_the_validation_failure_of_exactly_the_candidates_approval_refuses() {
        let mut invalid_rule = schema("h1.product");
        invalid_rule.title = Some(text_rule("["));
        let cases = [
            (
                serde_json::json!({ "schemas": [schema("h1.product")] }),
                None,
            ),
            (
                serde_json::json!({ "schemas": [] }),
                Some("the candidate holds no schema"),
            ),
            (
                serde_json::json!({ "schemas": [schema("h1.product")], "unexpected": true }),
                Some("the candidate does not decode"),
            ),
            (
                serde_json::json!({ "schemas": [schema("h1.product"), invalid_rule] }),
                Some("schema 1, field `title`: invalid CSS selector `[`:"),
            ),
            (
                serde_json::json!({
                    "schemas": [schema("h1.product")],
                    "removed_page_schemas": [{ "selector": "p.notice", "regex": ".*" }],
                }),
                Some("invalid removed-page template 0:"),
            ),
        ];

        for (payload, expected) in cases {
            let failure = ProductSchemaReviewCandidate::validation_failure(&payload);
            assert_eq!(
                failure.is_some(),
                ProductSchemaReviewCandidate::parse(&payload).is_err(),
                "{payload}"
            );
            match expected {
                None => assert_eq!(failure, None, "{payload}"),
                Some(prefix) => assert!(
                    failure
                        .as_deref()
                        .is_some_and(|failure| failure.starts_with(prefix)),
                    "{payload}: {failure:?}"
                ),
            }
        }
    }
}
