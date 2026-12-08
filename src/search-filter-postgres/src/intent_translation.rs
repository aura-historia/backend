//! Storage of the internal English translation of a filter's semantic intent and its match
//! requirements, kept beside the filter's embedding and never in its user-visible `search`.

use crate::mapping::product_search_from_json;
use application::error::box_error;
use domain_primitives::query::text_query::TextQuery;
use product_listing_core::product_listing_search::EnhancedSearchDescription;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use search_filter_core::{
    EnglishSearchIntent, MatchRequirement, MatchRequirementText, MatchRequirements,
    RequirementEvidence, RequirementOrigin, SearchIntentFingerprint, SearchIntentTranslation,
};
use search_filter_service::ports::{
    SearchIntentTranslationRecordOutcome, SearchIntentTranslationStore,
    SearchIntentTranslationStoreError, UntranslatedSearchIntent,
    UntranslatedSearchIntentPageRequest,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;

/// `english` is null when the source text is English already. `requirements` is absent only in
/// translations prepared before requirements existed; the backfill prepares those again.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentTranslationJson {
    source_fingerprint: String,
    english: Option<EnglishIntentJson>,
    #[serde(
        default,
        deserialize_with = "present_requirements",
        skip_serializing_if = "Option::is_none"
    )]
    requirements: Option<Vec<MatchRequirementJson>>,
}

/// A present `requirements` key must hold a list. `null` would read as a legacy preparation that
/// the backfill never selects, because the backfill tests only whether the key exists.
fn present_requirements<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<MatchRequirementJson>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Vec::deserialize(deserializer).map(Some)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MatchRequirementJson {
    origin: String,
    evidence: String,
    question: String,
    satisfied_when: String,
    contradicted_when: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnglishIntentJson {
    product_queries: Vec<String>,
    enhanced_search_description: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum IntentTranslationMappingError {
    #[error("persisted search intent translation does not match its schema")]
    Deserialize(#[source] serde_json::Error),
    #[error("persisted search intent fingerprint is not a lowercase SHA-256 hex digest")]
    Fingerprint,
    #[error("persisted search intent translation is not in canonical form")]
    NonCanonicalText,
    #[error("persisted match requirement has an unknown origin or evidence code")]
    UnknownRequirementCode,
    #[error("persisted match requirements exceed their limit")]
    TooManyRequirements(#[source] search_filter_core::TooManyMatchRequirements),
}

impl IntentTranslationMappingError {
    /// A loggable label; the deserialization error itself may quote persisted text.
    pub(crate) const fn category(&self) -> &'static str {
        match self {
            Self::Deserialize(_) => "schema",
            Self::Fingerprint => "fingerprint",
            Self::NonCanonicalText => "non_canonical_text",
            Self::UnknownRequirementCode => "unknown_requirement_code",
            Self::TooManyRequirements(_) => "too_many_requirements",
        }
    }
}

pub(crate) fn intent_translation_to_json(
    translation: &SearchIntentTranslation,
) -> serde_json::Value {
    let json = IntentTranslationJson {
        source_fingerprint: hex(translation.source().as_bytes()),
        english: translation
            .english_intent()
            .map(|english| EnglishIntentJson {
                product_queries: english
                    .product_queries()
                    .iter()
                    .map(|query| query.as_ref().to_owned())
                    .collect(),
                enhanced_search_description: english
                    .enhanced_search_description()
                    .map(|description| description.as_ref().to_owned()),
            }),
        requirements: translation.requirements().map(|requirements| {
            requirements
                .as_slice()
                .iter()
                .map(|requirement| MatchRequirementJson {
                    origin: requirement.origin().as_str().to_owned(),
                    evidence: requirement.evidence().as_str().to_owned(),
                    question: requirement.question().as_ref().to_owned(),
                    satisfied_when: requirement.satisfied_when().as_ref().to_owned(),
                    contradicted_when: requirement.contradicted_when().as_ref().to_owned(),
                })
                .collect()
        }),
    };
    serde_json::to_value(json).unwrap_or_else(|_| unreachable!("string-only JSON serializes"))
}

/// Fails closed: text a newtype would trim, truncate or reject is invalid state, not a translation.
pub(crate) fn intent_translation_from_json(
    value: serde_json::Value,
) -> Result<SearchIntentTranslation, IntentTranslationMappingError> {
    let json: IntentTranslationJson =
        serde_json::from_value(value).map_err(IntentTranslationMappingError::Deserialize)?;
    let source = SearchIntentFingerprint::from_bytes(
        parse_hex(&json.source_fingerprint).ok_or(IntentTranslationMappingError::Fingerprint)?,
    );
    let english = json
        .english
        .map(|english| {
            let product_queries = english
                .product_queries
                .iter()
                .map(|query| canonical(query, TextQuery::<1>::try_from(query.as_str()).ok()))
                .collect::<Result<Vec<_>, _>>()?;
            let enhanced_search_description = english
                .enhanced_search_description
                .as_deref()
                .map(|text| canonical(text, EnhancedSearchDescription::try_from(text).ok()))
                .transpose()?;
            Ok(EnglishSearchIntent::new(
                product_queries,
                enhanced_search_description,
            ))
        })
        .transpose()?;
    let requirements = json
        .requirements
        .map(match_requirements_from_json)
        .transpose()?;
    Ok(SearchIntentTranslation::rehydrate(
        source,
        english,
        requirements,
    ))
}

fn match_requirements_from_json(
    requirements: Vec<MatchRequirementJson>,
) -> Result<MatchRequirements, IntentTranslationMappingError> {
    let requirements = requirements
        .into_iter()
        .map(|requirement| {
            let text = |value: &str| canonical(value, MatchRequirementText::try_from(value).ok());
            Ok(MatchRequirement::new(
                RequirementOrigin::from_code(&requirement.origin)
                    .ok_or(IntentTranslationMappingError::UnknownRequirementCode)?,
                RequirementEvidence::from_code(&requirement.evidence)
                    .ok_or(IntentTranslationMappingError::UnknownRequirementCode)?,
                text(&requirement.question)?,
                text(&requirement.satisfied_when)?,
                text(&requirement.contradicted_when)?,
            ))
        })
        .collect::<Result<Vec<_>, IntentTranslationMappingError>>()?;
    MatchRequirements::new(requirements).map_err(IntentTranslationMappingError::TooManyRequirements)
}

fn canonical<T: AsRef<str>>(
    persisted: &str,
    parsed: Option<T>,
) -> Result<T, IntentTranslationMappingError> {
    parsed
        .filter(|value| value.as_ref() == persisted)
        .ok_or(IntentTranslationMappingError::NonCanonicalText)
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_hex(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

#[derive(Clone)]
pub struct SqlxSearchIntentTranslationStore {
    pool: PgPool,
}

impl SqlxSearchIntentTranslationStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct UntranslatedRow {
    user_search_filter_id: uuid::Uuid,
    version: i64,
    search: serde_json::Value,
}

#[async_trait::async_trait]
impl SearchIntentTranslationStore for SqlxSearchIntentTranslationStore {
    async fn find_untranslated_page(
        &self,
        request: UntranslatedSearchIntentPageRequest,
    ) -> Result<Vec<UntranslatedSearchIntent>, SearchIntentTranslationStoreError> {
        let limit = i64::try_from(request.page_size).map_err(|source| {
            SearchIntentTranslationStoreError::ReadFailed {
                source: box_error(source),
            }
        })?;
        sqlx::query_as::<_, UntranslatedRow>(
            r#"
            SELECT user_search_filter_id, version, search
            FROM search_filters
            WHERE state = 'ACTIVE' AND (intent_translation IS NULL OR NOT intent_translation ? 'requirements')
                AND (enhanced_search_description IS NOT NULL OR EXISTS (
                    SELECT 1 FROM jsonb_array_elements_text(search->'product_listing_query') AS query(text)
                    WHERE btrim(query.text) <> ''
                ))
                AND (intent_translation_attempted IS NULL OR intent_translation_attempted < $1)
            ORDER BY intent_translation_attempted ASC NULLS FIRST, user_search_filter_id ASC
            LIMIT $2
            "#,
        )
        .bind(request.attempted_before)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|source| SearchIntentTranslationStoreError::ReadFailed {
            source: box_error(source),
        })?
        .into_iter()
        .map(|row| {
            let invalid = |source| SearchIntentTranslationStoreError::InvalidPersistedState {
                source,
            };
            Ok(UntranslatedSearchIntent {
                search_filter_id: UserSearchFilterId::try_from(row.user_search_filter_id)
                    .map_err(|source| invalid(box_error(source)))?,
                version: row.version,
                search: product_search_from_json(row.search)
                    .map_err(|source| invalid(box_error(source)))?,
            })
        })
        .collect()
    }

    async fn record(
        &self,
        search_filter_id: UserSearchFilterId,
        expected_version: i64,
        translation: &SearchIntentTranslation,
    ) -> Result<SearchIntentTranslationRecordOutcome, SearchIntentTranslationStoreError> {
        // Internal state: neither `version` nor `updated` advances, so a frozen run stays valid.
        // Only a filter still without a translation, or with one prepared before requirements
        // existed, is written; a concurrent write of the current preparation wins. Success
        // forgets an earlier failed attempt, so a later need to prepare again is not a failure.
        let result = sqlx::query(
            "UPDATE search_filters SET intent_translation = $3, intent_translation_attempted = NULL WHERE user_search_filter_id = $1 AND version = $2 AND (intent_translation IS NULL OR NOT intent_translation ? 'requirements')",
        )
        .bind(search_filter_id.into_uuid())
        .bind(expected_version)
        .bind(intent_translation_to_json(translation))
        .execute(&self.pool)
        .await
        .map_err(|source| SearchIntentTranslationStoreError::WriteFailed {
            source: box_error(source),
        })?;
        Ok(if result.rows_affected() == 1 {
            SearchIntentTranslationRecordOutcome::Recorded
        } else {
            SearchIntentTranslationRecordOutcome::FilterChanged
        })
    }

    async fn record_failed_attempt(
        &self,
        search_filter_id: UserSearchFilterId,
        attempted_at: OffsetDateTime,
    ) -> Result<(), SearchIntentTranslationStoreError> {
        sqlx::query(
            "UPDATE search_filters SET intent_translation_attempted = $2 WHERE user_search_filter_id = $1",
        )
        .bind(search_filter_id.into_uuid())
        .bind(attempted_at)
        .execute(&self.pool)
        .await
        .map_err(|source| SearchIntentTranslationStoreError::WriteFailed {
            source: box_error(source),
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use localization::Language;
    use money::Currency;
    use product_listing_core::product_listing_search::ProductListingSearch;

    fn search() -> ProductListingSearch {
        ProductListingSearch::new(Language::En, Currency::Eur)
            .with_product_listing_query("Manschettenknöpfe".try_into().unwrap())
            .with_product_listing_query("Broschen".try_into().unwrap())
            .with_enhanced_search_description("mit rotem Stein".try_into().unwrap())
    }

    fn requirements() -> MatchRequirements {
        let text = |value: &str| MatchRequirementText::try_from(value).unwrap();
        MatchRequirements::new(vec![
            MatchRequirement::new(
                RequirementOrigin::EnhancedDescription,
                RequirementEvidence::Stated,
                text("Does the item have a red stone?"),
                text("The listing states or shows a red stone such as ruby or garnet."),
                text("The listing names a stone of another colour or no stone."),
            ),
            MatchRequirement::new(
                RequirementOrigin::BaseQueries,
                RequirementEvidence::NotContradicted,
                text("Is the item an original rather than a reproduction?"),
                text("The listing describes a period piece."),
                text("The listing calls it a reproduction or replica."),
            ),
        ])
        .unwrap()
    }

    fn translation() -> SearchIntentTranslation {
        SearchIntentTranslation::english(
            &search(),
            EnglishSearchIntent::new(
                vec![
                    "cufflinks".try_into().unwrap(),
                    "brooches".try_into().unwrap(),
                ],
                Some("with a red stone".try_into().unwrap()),
            ),
            requirements(),
        )
        .unwrap()
    }

    fn already_english() -> SearchIntentTranslation {
        SearchIntentTranslation::already_english(&search(), MatchRequirements::none()).unwrap()
    }

    #[test]
    fn should_round_trip_translations_and_the_already_english_marker() {
        let legacy =
            SearchIntentTranslation::rehydrate(SearchIntentFingerprint::of(&search()), None, None);
        for translation in [translation(), already_english(), legacy] {
            let json = intent_translation_to_json(&translation);

            assert_eq!(translation, intent_translation_from_json(json).unwrap());
        }
    }

    #[test]
    fn should_persist_the_documented_shape() {
        let json = intent_translation_to_json(&translation());

        assert_eq!(
            serde_json::json!(["cufflinks", "brooches"]),
            json["english"]["product_queries"]
        );
        assert_eq!(
            "with a red stone",
            json["english"]["enhanced_search_description"]
        );
        assert_eq!(64, json["source_fingerprint"].as_str().unwrap().len());
        assert_eq!(
            serde_json::json!({
                "origin": "ENHANCED_DESCRIPTION",
                "evidence": "STATED",
                "question": "Does the item have a red stone?",
                "satisfied_when": "The listing states or shows a red stone such as ruby or garnet.",
                "contradicted_when": "The listing names a stone of another colour or no stone.",
            }),
            json["requirements"][0]
        );
        assert_eq!("NOT_CONTRADICTED", json["requirements"][1]["evidence"]);
        let marker = intent_translation_to_json(&already_english());
        assert!(marker["english"].is_null());
        assert_eq!(serde_json::json!([]), marker["requirements"]);
    }

    #[test]
    fn should_read_translations_prepared_before_requirements_as_legacy() {
        let mut json = intent_translation_to_json(&translation());
        json.as_object_mut().unwrap().remove("requirements");

        let legacy = intent_translation_from_json(json.clone()).unwrap();

        assert_eq!(None, legacy.requirements());
        assert!(
            intent_translation_to_json(&legacy)
                .get("requirements")
                .is_none(),
            "a legacy translation stays recognisable for the backfill"
        );
    }

    #[test]
    fn should_fail_closed_on_invalid_persisted_translations() {
        let valid = intent_translation_to_json(&translation());
        let mutations: [fn(&mut serde_json::Value); 15] = [
            |json| json["source_fingerprint"] = "abc".into(),
            |json| json["source_fingerprint"] = "G".repeat(64).into(),
            |json| json["source_fingerprint"] = "A".repeat(64).into(),
            |json| json["english"]["product_queries"][0] = "".into(),
            |json| json["english"]["product_queries"][0] = "x".repeat(300).into(),
            |json| json["english"]["enhanced_search_description"] = "   ".into(),
            |json| json["unexpected"] = true.into(),
            |json| json["requirements"][0]["origin"] = "enhanced_description".into(),
            |json| json["requirements"][0]["evidence"] = "IMPLIED".into(),
            |json| json["requirements"][0]["question"] = " Padded? ".into(),
            |json| json["requirements"][0]["satisfied_when"] = "x".repeat(601).into(),
            |json| json["requirements"][0]["note"] = "ok".into(),
            |json| json["requirements"] = "none".into(),
            |json| json["requirements"] = serde_json::Value::Null,
            |json| {
                let first = json["requirements"][0].clone();
                json["requirements"] = serde_json::Value::Array(vec![first; 6]);
            },
        ];
        for mutate in mutations {
            let mut json = valid.clone();
            mutate(&mut json);

            assert!(
                intent_translation_from_json(json.clone()).is_err(),
                "{json}"
            );
        }
    }
}
