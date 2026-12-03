use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::scraper::css_selector::rule::ExtractionError;
use crate::scraper::css_selector::sanitize::Sanitize;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SchemaLlmEvaluationDecision {
    Approve,
    NeedsHumanReview,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SchemaLlmEvaluationConfidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SchemaLlmEvaluation {
    pub decision: SchemaLlmEvaluationDecision,
    pub confidence: SchemaLlmEvaluationConfidence,
    #[serde(default)]
    pub approved_by_llm: bool,
    pub summary: String,
    #[serde(default)]
    pub risks: Vec<String>,
}

impl SchemaLlmEvaluation {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            decision: SchemaLlmEvaluationDecision::NeedsHumanReview,
            confidence: SchemaLlmEvaluationConfidence::Low,
            approved_by_llm: false,
            summary: reason.clone(),
            risks: vec![reason],
        }
    }

    pub fn is_high_confidence_approval(&self) -> bool {
        self.decision == SchemaLlmEvaluationDecision::Approve
            && self.confidence == SchemaLlmEvaluationConfidence::High
    }

    pub fn with_approved_by_llm(mut self, approved_by_llm: bool) -> Self {
        self.approved_by_llm = approved_by_llm;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedProductSchemas {
    pub schemas: Vec<ProductCssSelectorSchema>,
    pub evaluation: SchemaLlmEvaluation,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GeneratedSingleSchema {
    ProductListing {
        schema: Box<ProductCssSelectorSchema>,
        evaluation: SchemaLlmEvaluation,
    },
    Removed {
        schema: RemovedPageSchema,
        evaluation: SchemaLlmEvaluation,
    },
    NotProduct {
        reason: String,
        evaluation: SchemaLlmEvaluation,
    },
}

impl GeneratedSingleSchema {
    pub fn evaluation(&self) -> &SchemaLlmEvaluation {
        match self {
            GeneratedSingleSchema::ProductListing { evaluation, .. }
            | GeneratedSingleSchema::Removed { evaluation, .. }
            | GeneratedSingleSchema::NotProduct { evaluation, .. } => evaluation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SinglePageKind {
    #[serde(rename = "product")]
    ProductListing,
    Removed,
    NotProduct,
}

/// Semantic validation failure of a structured schema-generation response.
///
/// Each variant names the offending field and value so retry feedback and logs stay
/// precise without echoing the prompt, the HTML, or the full response.
#[derive(Debug, thiserror::Error)]
pub(super) enum ProductListingSchemaResponseValidationError {
    #[error("field `schemas` was empty; at least one product schema is required")]
    InitialEmptySchemas,
    #[error("field `schemas[{schema_index}]` contained an invalid extraction rule: {source}")]
    InvalidProductSchemaRule {
        schema_index: usize,
        #[source]
        source: ExtractionError,
    },
    #[error(
        "raw attribute keys outside the configured raw attribute keys: {}; use a configured key or omit the rule",
        unregistered_key_fields(.keys)
    )]
    UnregisteredRawAttributeKeys {
        keys: Vec<UnregisteredRawAttributeKey>,
    },
    #[error(
        "field `schemas[{schema_index}].{field}` uses rule type `{kind}`, which is not offered here; use one of the offered types"
    )]
    AuthorOnlyRuleKind {
        schema_index: usize,
        field: String,
        kind: &'static str,
    },
    #[error(
        "field `schemas` must contain exactly one schema for page_kind `product`, got {schema_count}"
    )]
    SingleProductSchemaCount { schema_count: usize },
    #[error(
        "field `schemas` must be empty for page_kind `removed`, got {schema_count} product schemas"
    )]
    RemovedContainsProductSchemas { schema_count: usize },
    #[error("field `removed_schema` is required for page_kind `removed` but was null")]
    RemovedMissingSchema,
    #[error(
        "field `schemas` must be empty for page_kind `not_product`, got {schema_count} product schemas"
    )]
    NotProductContainsProductSchemas { schema_count: usize },
    #[error("field `removed_schema` was invalid: {detail}")]
    InvalidRemovedSchema { detail: String },
}

impl ProductListingSchemaResponseValidationError {
    pub(super) const fn feedback_code(&self) -> &'static str {
        match self {
            Self::InitialEmptySchemas => "initial_empty_schemas",
            Self::InvalidProductSchemaRule { .. } => "invalid_product_schema_rule",
            Self::UnregisteredRawAttributeKeys { .. } => "unregistered_raw_attribute_key",
            Self::AuthorOnlyRuleKind { .. } => "author_only_rule_kind",
            Self::SingleProductSchemaCount { .. } => "single_product_schema_count",
            Self::RemovedContainsProductSchemas { .. } => "removed_contains_product_schemas",
            Self::RemovedMissingSchema => "removed_missing_schema",
            Self::NotProductContainsProductSchemas { .. } => "not_product_contains_product_schemas",
            Self::InvalidRemovedSchema { .. } => "invalid_removed_schema",
        }
    }
}

/// Validates the rules of generated schemas and refuses the author-only rule kinds and raw
/// attribute keys outside the registry, as a console edit does the keys. A refusal goes back to
/// the model as correction feedback rather than dropping the key, so a mis-keyed value is re-keyed or omitted by the model
/// instead of silently lost, and a schema never goes live or into review unchecked.
fn validate_generated_schemas(
    schemas: &[ProductCssSelectorSchema],
) -> Result<(), ProductListingSchemaResponseValidationError> {
    ProductCssSelectorSchema::validate_all_indexed(schemas).map_err(|(schema_index, source)| {
        ProductListingSchemaResponseValidationError::InvalidProductSchemaRule {
            schema_index,
            source,
        }
    })?;
    refuse_author_only_rule_kinds(schemas)?;
    refuse_unregistered_raw_attribute_keys(schemas)
}

/// Refuses a rule kind the generator is not offered, so a model that returns one anyway gets
/// correction feedback instead of a schema only the agent mode's author may write.
fn refuse_author_only_rule_kinds(
    schemas: &[ProductCssSelectorSchema],
) -> Result<(), ProductListingSchemaResponseValidationError> {
    schemas
        .iter()
        .enumerate()
        .try_for_each(|(schema_index, schema)| {
            schema
                .rules()
                .try_for_each(|(field, rule)| match rule.extract.author_only_name() {
                    Some(kind) => Err(
                        ProductListingSchemaResponseValidationError::AuthorOnlyRuleKind {
                            schema_index,
                            field,
                            kind,
                        },
                    ),
                    None => Ok(()),
                })
        })
}

/// A raw attribute key outside the registry and the index of the generated schema holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnregisteredRawAttributeKey {
    schema_index: usize,
    key: String,
}

fn unregistered_key_fields(keys: &[UnregisteredRawAttributeKey]) -> String {
    keys.iter()
        .map(|UnregisteredRawAttributeKey { schema_index, key }| {
            format!("`schemas[{schema_index}].raw_attributes.{key}`")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Names every unregistered key at once, so one correction round can fix them all.
fn refuse_unregistered_raw_attribute_keys(
    schemas: &[ProductCssSelectorSchema],
) -> Result<(), ProductListingSchemaResponseValidationError> {
    let keys: Vec<UnregisteredRawAttributeKey> = schemas
        .iter()
        .enumerate()
        .flat_map(|(schema_index, schema)| {
            schema
                .unregistered_raw_attribute_keys()
                .map(move |key| UnregisteredRawAttributeKey {
                    schema_index,
                    key: key.to_owned(),
                })
        })
        .collect();
    if keys.is_empty() {
        Ok(())
    } else {
        Err(ProductListingSchemaResponseValidationError::UnregisteredRawAttributeKeys { keys })
    }
}

fn evaluation_from_response(
    confidence: SchemaLlmEvaluationConfidence,
    summary: String,
    risks: Vec<String>,
) -> SchemaLlmEvaluation {
    let decision = if confidence == SchemaLlmEvaluationConfidence::High {
        SchemaLlmEvaluationDecision::Approve
    } else {
        SchemaLlmEvaluationDecision::NeedsHumanReview
    };

    SchemaLlmEvaluation {
        decision,
        confidence,
        approved_by_llm: false,
        summary,
        risks,
    }
}

/// Structured response of the initial, multi-sample schema generation request.
///
/// Every sample is expected to be a product page, so this contract deliberately offers
/// no page classification: the model can only answer with product schemas. A sample the
/// model considers non-product is excluded from schema coverage and reported in `risks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ProductListingSchemasGenerationResponse {
    #[serde(default)]
    schemas: Vec<ProductCssSelectorSchema>,
    confidence: SchemaLlmEvaluationConfidence,
    summary: String,
    #[serde(default)]
    risks: Vec<String>,
}

impl ProductListingSchemasGenerationResponse {
    pub(super) fn try_into_initial(
        mut self,
    ) -> Result<GeneratedProductSchemas, ProductListingSchemaResponseValidationError> {
        without_sanitize(&mut self.schemas);
        if self.schemas.is_empty() {
            return Err(ProductListingSchemaResponseValidationError::InitialEmptySchemas);
        }
        validate_generated_schemas(&self.schemas)?;
        let evaluation = evaluation_from_response(self.confidence, self.summary, self.risks);
        Ok(GeneratedProductSchemas {
            schemas: self.schemas,
            evaluation,
        })
    }
}

/// Structured response of the single-page fresh generation request, which classifies
/// the page as product, removed, or not_product.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct ProductListingSchemaGenerationResponse {
    #[serde(default)]
    page_kind: Option<SinglePageKind>,
    #[serde(default)]
    schemas: Vec<ProductCssSelectorSchema>,
    #[serde(default)]
    removed_schema: Option<RemovedPageSchema>,
    #[serde(default)]
    reason: Option<String>,
    confidence: SchemaLlmEvaluationConfidence,
    summary: String,
    #[serde(default)]
    risks: Vec<String>,
}

impl ProductListingSchemaGenerationResponse {
    pub(super) fn try_into_single(
        mut self,
    ) -> Result<GeneratedSingleSchema, ProductListingSchemaResponseValidationError> {
        without_sanitize(&mut self.schemas);
        let evaluation = evaluation_from_response(self.confidence, self.summary, self.risks);
        let schema_count = self.schemas.len();
        match self.page_kind.unwrap_or(SinglePageKind::ProductListing) {
            SinglePageKind::ProductListing => {
                let Ok([schema]) = <[ProductCssSelectorSchema; 1]>::try_from(self.schemas) else {
                    return Err(
                        ProductListingSchemaResponseValidationError::SingleProductSchemaCount {
                            schema_count,
                        },
                    );
                };
                validate_generated_schemas(std::slice::from_ref(&schema))?;
                Ok(GeneratedSingleSchema::ProductListing {
                    schema: Box::new(schema),
                    evaluation,
                })
            }
            SinglePageKind::Removed => {
                if schema_count != 0 {
                    return Err(
                        ProductListingSchemaResponseValidationError::RemovedContainsProductSchemas {
                            schema_count,
                        },
                    );
                }
                let Some(schema) = self.removed_schema else {
                    return Err(ProductListingSchemaResponseValidationError::RemovedMissingSchema);
                };
                if let Err(detail) = schema.validate() {
                    return Err(
                        ProductListingSchemaResponseValidationError::InvalidRemovedSchema {
                            detail,
                        },
                    );
                }
                Ok(GeneratedSingleSchema::Removed { schema, evaluation })
            }
            SinglePageKind::NotProduct => {
                if schema_count != 0 {
                    return Err(
                        ProductListingSchemaResponseValidationError::NotProductContainsProductSchemas {
                            schema_count,
                        },
                    );
                }
                Ok(GeneratedSingleSchema::NotProduct {
                    reason: self.reason.unwrap_or_else(|| "not product page".to_owned()),
                    evaluation,
                })
            }
        }
    }
}

pub(super) fn product_schema_generation_response_json_schema() -> String {
    generator_json_schema(schema_for!(ProductListingSchemasGenerationResponse))
}

/// The rule kinds only the agent mode's author writes, from what it reads on the pages: the
/// `auto` mode's generator is not offered them.
const AUTHOR_ONLY_RULE_KINDS: [&str; 2] = ["text_line", "label_when_present"];

/// A JSON schema as the generator sees it, without the product schema's `sanitize` and the
/// author-only rule kinds: only the agent mode's author lists sanitize texts and writes those
/// kinds, never the `auto` mode's generator.
pub(super) fn generator_json_schema(schema: schemars::Schema) -> String {
    let mut schema = serde_json::to_value(schema).unwrap_or_default();
    drop_author_only_properties(&mut schema);
    serde_json::to_string_pretty(&schema)
        .unwrap_or_else(|_| "Failed to generate response schema".to_owned())
}

fn drop_author_only_properties(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(Value::Array(variants)) = object.get_mut("oneOf") {
                variants.retain(|variant| {
                    !variant["properties"]["type"]["const"]
                        .as_str()
                        .is_some_and(|kind| AUTHOR_ONLY_RULE_KINDS.contains(&kind))
                });
            }
            if let Some(Value::Object(properties)) = object.get_mut("properties") {
                properties.remove("sanitize");
            }
            if let Some(Value::Object(definitions)) = object.get_mut("$defs") {
                definitions.remove("Sanitize");
                definitions.remove("SanitizedField");
            }
            object.values_mut().for_each(drop_author_only_properties);
        }
        Value::Array(values) => values.iter_mut().for_each(drop_author_only_properties),
        _ => {}
    }
}

/// Generated schemas never carry `sanitize`, even when the model returns one anyway.
fn without_sanitize(schemas: &mut [ProductCssSelectorSchema]) {
    for schema in schemas {
        schema.sanitize = Sanitize::default();
    }
}

#[cfg(test)]
pub(super) fn parse_product_schemas_response(
    raw: &str,
) -> Result<GeneratedProductSchemas, serde_json::Error> {
    let response = serde_json::from_str::<ProductListingSchemasGenerationResponse>(raw)?;
    response.try_into_initial().map_err(invalid_data)
}

pub(super) fn single_schema_generation_response_json_schema() -> String {
    generator_json_schema(schema_for!(ProductListingSchemaGenerationResponse))
}

#[cfg(test)]
pub(super) fn parse_single_schema_response(
    raw: &str,
) -> Result<GeneratedSingleSchema, serde_json::Error> {
    let response = serde_json::from_str::<ProductListingSchemaGenerationResponse>(raw)?;
    response.try_into_single().map_err(invalid_data)
}

#[cfg(test)]
fn invalid_data(error: ProductListingSchemaResponseValidationError) -> serde_json::Error {
    serde_json::Error::io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        error.to_string(),
    ))
}

pub fn strip_markdown_json_embedding(s: &str) -> &str {
    s.trim()
        .strip_prefix("```json")
        .unwrap_or(s)
        .strip_suffix("```")
        .unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::ExtractionRule;

    fn required_fields(schema: &serde_json::Value) -> Vec<&str> {
        schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect()
    }

    /// Every product-schema field is optional, so generation may leave out a field the pages do
    /// not show.
    #[test]
    fn should_generate_only_optional_product_schema_fields_for_vertex() {
        let schema: serde_json::Value =
            serde_json::from_str(&product_schema_generation_response_json_schema())
                .unwrap_or_else(|error| panic!("response schema should serialize: {error}"));
        let defs = schema["$defs"]
            .as_object()
            .unwrap_or_else(|| panic!("response schema should contain definitions"));
        let product = defs
            .get("ProductCssSelectorSchema")
            .unwrap_or_else(|| panic!("product schema definition should exist"));
        let required = required_fields(product);

        for field in [
            "source_listing_id",
            "title",
            "description",
            "price",
            "state",
            "images",
        ] {
            assert!(!required.contains(&field), "{field} should be optional");
        }

        let rule = defs
            .get("ExtractionRule")
            .unwrap_or_else(|| panic!("extraction rule definition should exist"));
        let rule_required = required_fields(rule);
        assert!(rule_required.contains(&"selector"));
        assert!(!rule_required.contains(&"additional_selectors"));
        assert!(!rule_required.contains(&"cardinality"));

        let variants = rule["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("extraction kind should retain oneOf variants"));
        assert!(
            variants
                .iter()
                .all(|variant| { required_fields(variant).contains(&"type") })
        );
    }

    #[test]
    fn should_inspect_raw_flattened_extraction_rule_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(ExtractionRule))
            .unwrap_or_else(|error| panic!("extraction rule schema should serialize: {error}"));
        let rule = schema["$defs"].get("ExtractionRule").unwrap_or(&schema);

        assert!(required_fields(rule).contains(&"selector"));
        let variants = rule["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("flattened extraction kind should be represented by oneOf"));
        assert_eq!(variants.len(), 8);
        assert!(
            variants
                .iter()
                .all(|variant| required_fields(variant).contains(&"type"))
        );
        assert!(variants.iter().any(|variant| {
            let required = required_fields(variant);
            required.contains(&"type") && required.contains(&"name")
        }));

        let types = variants
            .iter()
            .filter_map(|variant| variant["properties"]["type"]["const"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            types,
            vec![
                "text",
                "attribute",
                "attribute_or_text",
                "json_ld_offer",
                "json_ld_product",
                "image_url",
                "text_line",
                "label_when_present"
            ]
        );
    }

    #[test]
    fn should_not_offer_the_author_only_rule_kinds_to_the_generator() {
        let offered = product_schema_generation_response_json_schema();

        assert!(offered.contains("\"attribute_or_text\""));
        for kind in AUTHOR_ONLY_RULE_KINDS {
            assert!(!offered.contains(&format!("\"{kind}\"")), "{kind}");
        }
    }

    fn complete_rule(selector: &str, extraction_type: &str) -> serde_json::Value {
        let mut rule = serde_json::json!({
            "selector": selector,
            "type": extraction_type,
        });
        if extraction_type == "attribute" {
            rule["name"] = serde_json::Value::String("data-id".to_owned());
        }
        rule
    }

    #[test]
    fn should_keep_extraction_rule_discriminator_required_during_local_validation() {
        assert!(
            serde_json::from_value::<ExtractionRule>(serde_json::json!({
                "selector": ".gallery img"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<ExtractionRule>(complete_rule(".gallery img", "image_url"))
                .is_ok()
        );
        assert!(
            serde_json::from_value::<ExtractionRule>(complete_rule(".description", "text")).is_ok()
        );
        assert!(
            serde_json::from_value::<ExtractionRule>(complete_rule(
                "[data-product-id]",
                "attribute"
            ))
            .is_ok()
        );
        assert!(
            serde_json::from_value::<ExtractionRule>(serde_json::json!({
                "selector": "[data-product-id]",
                "type": "attribute"
            }))
            .is_err()
        );
    }

    #[test]
    fn should_validate_optional_product_rules_when_present() {
        let mut product = serde_json::json!({
            "title": complete_rule("h1", "text"),
            "state": complete_rule(".state", "text"),
            "images": complete_rule(".gallery img", "image_url"),
        });
        assert!(serde_json::from_value::<ProductCssSelectorSchema>(product.clone()).is_ok());

        product["description"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<ProductCssSelectorSchema>(product.clone()).is_ok());

        product["description"] = serde_json::json!({"selector": ".description"});
        assert!(serde_json::from_value::<ProductCssSelectorSchema>(product).is_err());
    }

    fn valid_product_schema_json() -> serde_json::Value {
        serde_json::json!({
            "title": complete_rule("h1", "text"),
            "state": complete_rule(".state", "text"),
            "images": complete_rule(".gallery img", "image_url"),
        })
    }

    #[test]
    fn should_not_offer_page_classification_fields_in_initial_response_schema() {
        let schema: serde_json::Value =
            serde_json::from_str(&product_schema_generation_response_json_schema())
                .unwrap_or_else(|error| panic!("response schema should serialize: {error}"));
        let properties = schema["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("response schema should contain properties"));

        for field in ["page_kind", "removed_schema", "reason"] {
            assert!(
                !properties.contains_key(field),
                "initial response schema must not offer `{field}`"
            );
        }
        for field in ["schemas", "confidence", "summary", "risks"] {
            assert!(
                properties.contains_key(field),
                "`{field}` should be offered"
            );
        }
    }

    #[test]
    fn should_accept_initial_response_that_also_classifies_the_batch() {
        // Regression for #1902: the model answered the multi-page generation request with
        // a page classification because the shared response schema offered one.
        let payload = serde_json::json!({
            "page_kind": "not_product",
            "reason": "one sample looks like a sold listing",
            "schemas": [valid_product_schema_json()],
            "confidence": "MEDIUM",
            "summary": "schema for the product samples",
            "risks": ["sample 4 excluded"]
        })
        .to_string();

        let generated = parse_product_schemas_response(&payload)
            .unwrap_or_else(|error| panic!("initial response should be accepted: {error}"));

        assert_eq!(generated.schemas.len(), 1);
        assert_eq!(
            generated.evaluation.confidence,
            SchemaLlmEvaluationConfidence::Medium
        );
    }

    #[test]
    fn should_deserialize_complete_product_schema_generation_response() {
        let response = serde_json::json!({
            "schemas": [{
                "title": complete_rule("h1", "text"),
                "state": complete_rule(".state", "text"),
                "images": complete_rule(".gallery img", "image_url"),
                "description": null
            }],
            "confidence": "HIGH",
            "summary": "Complete product schema"
        });
        assert!(serde_json::from_value::<ProductListingSchemaGenerationResponse>(response).is_ok());
    }

    fn product_schema_json_with_raw_attribute(key: &str) -> serde_json::Value {
        let mut schema = valid_product_schema_json();
        schema["raw_attributes"] = serde_json::json!({ key: complete_rule(".detail", "text") });
        schema
    }

    fn initial_response(
        schemas: Vec<serde_json::Value>,
    ) -> ProductListingSchemasGenerationResponse {
        serde_json::from_value(serde_json::json!({
            "schemas": schemas,
            "confidence": "HIGH",
            "summary": "generated schemas"
        }))
        .unwrap_or_else(|error| panic!("initial response should deserialize: {error}"))
    }

    fn unregistered(schema_index: usize, key: &str) -> UnregisteredRawAttributeKey {
        UnregisteredRawAttributeKey {
            schema_index,
            key: key.to_owned(),
        }
    }

    #[test]
    fn should_refuse_initial_response_naming_every_unregistered_raw_attribute_key() {
        let mut second = product_schema_json_with_raw_attribute("rawFoo");
        second["raw_attributes"]["rawBar"] = complete_rule(".bar", "text");
        let response = initial_response(vec![
            product_schema_json_with_raw_attribute("rawShipment"),
            second,
            product_schema_json_with_raw_attribute("rawBaz"),
        ]);

        let error = response
            .try_into_initial()
            .err()
            .unwrap_or_else(|| panic!("unregistered raw attribute keys should be refused"));

        assert!(matches!(
            &error,
            ProductListingSchemaResponseValidationError::UnregisteredRawAttributeKeys { keys }
                if keys == &[unregistered(1, "rawBar"), unregistered(1, "rawFoo"), unregistered(2, "rawBaz")]
        ));
        assert_eq!(error.feedback_code(), "unregistered_raw_attribute_key");
        assert!(error.to_string().contains(
            "`schemas[1].raw_attributes.rawBar`, `schemas[1].raw_attributes.rawFoo`, `schemas[2].raw_attributes.rawBaz`"
        ));
    }

    /// A model that returns an author-only rule kind anyway gets correction feedback naming the
    /// field, so the kind never reaches a generated schema.
    #[test]
    fn should_refuse_initial_response_using_an_author_only_rule_kind() {
        let mut schema = valid_product_schema_json();
        schema["state"] = serde_json::json!({
            "selector": "div.wert.verkauft",
            "type": "label_when_present",
            "label": "sold",
        });

        let error = initial_response(vec![schema])
            .try_into_initial()
            .err()
            .unwrap_or_else(|| panic!("an author-only rule kind should be refused"));

        assert_eq!(error.feedback_code(), "author_only_rule_kind");
        assert!(
            error
                .to_string()
                .starts_with("field `schemas[0].state` uses rule type `label_when_present`"),
            "{error}"
        );
    }

    #[test]
    fn should_accept_initial_response_when_every_raw_attribute_key_is_registered() {
        let response =
            initial_response(vec![product_schema_json_with_raw_attribute("rawShipment")]);

        let generated = response
            .try_into_initial()
            .unwrap_or_else(|error| panic!("registered raw attribute keys should pass: {error}"));

        assert!(
            generated.schemas[0]
                .raw_attributes
                .contains_key("rawShipment")
        );
    }

    #[test]
    fn should_refuse_single_product_response_when_its_schema_holds_an_unregistered_raw_attribute_key()
     {
        let response: ProductListingSchemaGenerationResponse =
            serde_json::from_value(serde_json::json!({
                "page_kind": "product",
                "schemas": [product_schema_json_with_raw_attribute("rawFoo")],
                "confidence": "HIGH",
                "summary": "generated schema"
            }))
            .unwrap_or_else(|error| panic!("single response should deserialize: {error}"));

        assert!(matches!(
            response.try_into_single(),
            Err(ProductListingSchemaResponseValidationError::UnregisteredRawAttributeKeys { keys })
                if keys == [unregistered(0, "rawFoo")]
        ));
    }

    #[test]
    fn should_never_offer_or_keep_sanitize_in_generated_schemas() {
        for schema in [
            product_schema_generation_response_json_schema(),
            single_schema_generation_response_json_schema(),
            generator_json_schema(schema_for!(ProductCssSelectorSchema)),
        ] {
            assert!(!schema.contains("\"sanitize\""), "{schema}");
            assert!(!schema.contains("Sanitize"), "{schema}");
        }
        let generated = parse_product_schemas_response(
            r#"{"schemas":[{"title":{"selector":"h1","type":"text"},"sanitize":{"description":["Free shipping worldwide."]}}],"confidence":"HIGH","summary":"ok"}"#,
        )
        .unwrap();
        assert!(generated.schemas[0].sanitize.is_empty());
    }
}
