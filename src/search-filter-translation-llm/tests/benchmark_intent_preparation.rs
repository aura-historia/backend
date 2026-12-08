//! Manual, opt-in preparation of benchmark intents with the production translator: the English
//! intent and the match requirements of every fixture group, and how long each preparation
//! took. The requirement-check benchmark in `search-filter-service` classifies with them;
//! `docs/durable-worker-runbook.md` describes the run. Ordinary validation never calls a model.

use localization::Language;
use product_listing_core::product_listing_search::{
    EnhancedSearchDescription, ProductListingSearch,
};
use search_filter_core::SearchIntentTranslation;
use search_filter_service::ports::SearchIntentTranslator;
use search_filter_translation_llm::LargeLanguageModelSearchIntentTranslator;
use serde_json::{Value, json};
use std::time::Instant;

fn environment(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn search(group: &Value) -> ProductListingSearch {
    let language = Language::from_code(group["language"].as_str().expect("group language"))
        .expect("canonical ISO language code");
    let mut search = ProductListingSearch::new(language, money::Currency::Eur);
    for query in group["base_queries"].as_array().expect("base queries") {
        search = search.with_product_listing_query(
            query
                .as_str()
                .expect("query string")
                .try_into()
                .expect("valid base query"),
        );
    }
    if let Some(description) = group["enhanced_description"].as_str() {
        search = search.with_enhanced_search_description(
            EnhancedSearchDescription::try_from(description).expect("valid description"),
        );
    }
    search
}

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

fn prepared(translation: &SearchIntentTranslation) -> Value {
    json!({
        "english": translation.english_intent().map(|english| json!({
            "base_queries": english.product_queries().iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            "enhanced_description": english.enhanced_search_description().map(AsRef::as_ref),
        })),
        "requirements": translation.requirements().map_or_else(Vec::new, |requirements| {
            requirements.as_slice().iter().map(|requirement| json!({
                "origin": requirement.origin().as_str(),
                "evidence": requirement.evidence().as_str(),
                "question": requirement.question().as_ref(),
                "satisfied_when": requirement.satisfied_when().as_ref(),
                "contradicted_when": requirement.contradicted_when().as_ref(),
            })).collect()
        }),
        "failure": null,
    })
}

#[tokio::test]
#[ignore = "manual provider preparation; requires explicit opt-in and an Anthropic key"]
async fn prepare_benchmark_intents() {
    assert_eq!(environment("AURA_BENCH_ALLOW_PROVIDER"), "1");
    let translator = LargeLanguageModelSearchIntentTranslator::anthropic(&environment(
        "AURA_BENCH_ANTHROPIC_API_KEY",
    ))
    .expect("translator");
    let mut prepared_groups = serde_json::Map::new();
    for path in environment("AURA_BENCH_FIXTURES").split(',') {
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(path.trim()).expect("fixture file"))
                .expect("fixture JSON");
        let dataset = manifest["dataset_revision"]
            .as_str()
            .expect("dataset revision");
        for group in manifest["groups"].as_array().expect("fixture groups") {
            let key = format!("{dataset}/{}", group["id"].as_str().expect("group id"));
            let search = search(group);
            let started = Instant::now();
            let result = translator.translate(&search).await;
            let mut entry = match &result {
                Ok(translation) => prepared(translation),
                Err(error) => json!({ "failure": error.category(), "detail": error_chain(error) }),
            };
            entry["duration_ms"] = u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX)
                .into();
            prepared_groups.insert(key, entry);
        }
    }
    std::fs::write(
        environment("AURA_BENCH_PREPARED"),
        serde_json::to_vec_pretty(&Value::Object(prepared_groups)).expect("prepared JSON"),
    )
    .expect("write prepared intents");
}
