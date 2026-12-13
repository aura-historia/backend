//! Manual, opt-in provider benchmark of requirement checks. Ordinary validation never calls a
//! live model; `docs/durable-worker-runbook.md` describes how to run it.
//!
//! Every case is classified twice through the production request builder: once with the
//! group's prepared English intent and no requirements, as before requirement checks, and once
//! with its prepared requirements. The report keeps each case's scores so thresholds can be
//! calibrated offline, and summarises both arms over a grid of thresholds.

use super::batching::benchmark::{fixture_product, fixture_search, nullable_text, required_text};
use super::{
    MatchIntent, REQUIREMENT_THRESHOLD, SHOULD_SHOW_THRESHOLD_WITH_REQUIREMENTS,
    applied_should_show_threshold, decide, match_scores, product_match_request,
};
use classifier_model::{
    ClassificationBatchOptions, ClassificationRequest, ClassifierModel, CloudflareClassifierConfig,
    CloudflareClassifierModel, CloudflareModel, Probability,
};
use product_listing_core::product_listing_search::{
    EnhancedSearchDescription, ProductListingSearch,
};
use search_filter_core::{
    EnglishSearchIntent, MatchRequirement, MatchRequirementText, MatchRequirements,
    RequirementEvidence, RequirementOrigin, SearchIntentTranslation,
};
use serde_json::{Value, json};
use std::num::NonZeroUsize;

const BASELINE_THRESHOLDS: [f64; 6] = [0.5, 0.6, 0.7, 0.8, 0.85, 0.9];
const GATED_SHOULD_SHOW_THRESHOLDS: [f64; 6] = [0.2, 0.3, 0.4, 0.5, 0.6, 0.7];
const REQUIREMENT_THRESHOLDS: [f64; 4] = [0.3, 0.4, 0.5, 0.6];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    /// The prepared English intent without requirements: matching before requirement checks.
    Baseline,
    Checks,
}

impl Arm {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Checks => "checks",
        }
    }
}

struct Case {
    id: String,
    dataset: String,
    group: String,
    label: bool,
    requested_images: usize,
    /// One request per distinct arm request: without an applicable requirement, the checks arm
    /// sends exactly the baseline request, so one classification answers both.
    requests: Vec<(Vec<Arm>, ClassificationRequest)>,
}

/// The prepared translation of a group, rebuilt through the domain constructors so a
/// preparation production would reject cannot be benchmarked.
fn prepared_translation(
    search: &ProductListingSearch,
    prepared: &Value,
    arm: Arm,
) -> Option<SearchIntentTranslation> {
    if !prepared["failure"].is_null() {
        return None;
    }
    let requirements = match arm {
        Arm::Baseline => MatchRequirements::none(),
        Arm::Checks => prepared_requirements(&prepared["requirements"]),
    };
    let translation = match &prepared["english"] {
        Value::Null => SearchIntentTranslation::already_english(search, requirements),
        english => SearchIntentTranslation::english(
            search,
            EnglishSearchIntent::new(
                english["base_queries"]
                    .as_array()
                    .expect("prepared base queries")
                    .iter()
                    .map(|query| {
                        query
                            .as_str()
                            .expect("prepared query")
                            .try_into()
                            .expect("valid prepared query")
                    })
                    .collect(),
                nullable_text(english, "enhanced_description").map(|text| {
                    EnhancedSearchDescription::try_from(text).expect("valid prepared description")
                }),
            ),
            requirements,
        ),
    };
    Some(translation.expect("prepared translation fits its search"))
}

fn prepared_requirements(requirements: &Value) -> MatchRequirements {
    let text = |requirement: &Value, name: &str| {
        MatchRequirementText::try_from(required_text(requirement, name))
            .expect("valid prepared requirement text")
    };
    MatchRequirements::new(
        requirements
            .as_array()
            .expect("prepared requirements")
            .iter()
            .map(|requirement| {
                MatchRequirement::new(
                    RequirementOrigin::from_code(required_text(requirement, "origin"))
                        .expect("requirement origin"),
                    RequirementEvidence::from_code(required_text(requirement, "evidence"))
                        .expect("requirement evidence"),
                    text(requirement, "question"),
                    text(requirement, "satisfied_when"),
                    text(requirement, "contradicted_when"),
                )
            })
            .collect(),
    )
    .expect("at most five prepared requirements")
}

fn cases(
    manifest: &Value,
    prepared: &Value,
    arms: &[Arm],
    report_groups: &mut Vec<Value>,
) -> Vec<Case> {
    let dataset = required_text(manifest, "dataset_revision").to_owned();
    let mut cases = Vec::new();
    for group in manifest["groups"].as_array().expect("fixture groups") {
        let group_id = required_text(group, "id");
        let key = format!("{dataset}/{group_id}");
        let (search, policy) = fixture_search(group);
        let preparation = prepared
            .get(&key)
            .unwrap_or_else(|| panic!("no prepared intent for {key}"));
        let translations = arms
            .iter()
            .map(|arm| (*arm, prepared_translation(&search, preparation, *arm)))
            .collect::<Vec<_>>();
        let applied = translations
            .iter()
            .find(|(arm, _)| *arm == Arm::Checks)
            .and_then(|(_, translation)| translation.as_ref())
            .map_or(0, |translation| {
                MatchIntent::resolve(&search, Some(translation))
                    .expect("prepared translation fits its search")
                    .requirements_under(policy)
                    .count()
            });
        report_groups.push(json!({
            "key": key, "evidence_policy": policy.as_str(),
            "preparation_ms": preparation["duration_ms"], "preparation_failure": preparation["failure"],
            "requirements": preparation["requirements"], "applied_requirement_count": applied,
        }));
        for case in group["cases"].as_array().expect("labelled cases") {
            let id = required_text(case, "id").to_owned();
            let label = case
                .get("human_match")
                .or_else(|| case.get("expected_match"))
                .and_then(Value::as_bool)
                .expect("expected match decision");
            let product = fixture_product(case, search.language);
            let mut requests: Vec<(Vec<Arm>, ClassificationRequest)> = Vec::new();
            for (arm, translation) in &translations {
                let intent = MatchIntent::resolve(&search, translation.as_ref())
                    .expect("prepared translation fits its search");
                let mut request = product_match_request(&product, intent, policy);
                request.correlation_id = Some(format!("benchmark:{id}"));
                match requests.iter_mut().find(|(_, sent)| *sent == request) {
                    Some((arms, _)) => arms.push(*arm),
                    None => requests.push((vec![*arm], request)),
                }
            }
            cases.push(Case {
                id,
                dataset: dataset.clone(),
                group: key.clone(),
                label,
                requested_images: requests[0].1.image_urls.len(),
                requests,
            });
        }
    }
    cases
}

/// One arm's scores for one case, or why it has none.
fn arm_result(
    result: &Result<
        classifier_model::ClassificationResponse,
        classifier_model::ClassificationError,
    >,
    requirement_count: usize,
) -> Value {
    let configured = Probability::new(0.7).expect("configured threshold");
    let threshold = applied_should_show_threshold(requirement_count, configured);
    let (decision, _) = decide(result, requirement_count, threshold);
    match result {
        Ok(response) => match match_scores(response, requirement_count) {
            Ok(scores) => json!({
                "should_show": scores.should_show.map(Probability::get),
                "requirements": scores.requirements.iter().map(|score| score.get()).collect::<Vec<_>>(),
                "sent_images": response.diagnostics.sent_image_count,
                "duration_ms": response.diagnostics.duration_millis,
                "image_omission": response.diagnostics.image_omission_reason.map(|reason| reason.as_str()),
                "deployed_match": matches!(decision, super::ProductListingMatchEvaluationOutcome::Matched),
            }),
            Err(error) => json!({ "failure": error.category() }),
        },
        Err(error) => json!({ "failure": error.category() }),
    }
}

#[derive(Default)]
struct Confusion {
    true_positive: usize,
    false_positive: usize,
    false_negative: usize,
    true_negative: usize,
}

impl Confusion {
    fn add(&mut self, label: bool, matched: bool) {
        match (label, matched) {
            (true, true) => self.true_positive += 1,
            (false, true) => self.false_positive += 1,
            (true, false) => self.false_negative += 1,
            (false, false) => self.true_negative += 1,
        }
    }

    fn json(&self) -> Value {
        let ratio = |part: usize, whole: usize| (whole > 0).then(|| part as f64 / whole as f64);
        json!({
            "tp": self.true_positive, "fp": self.false_positive,
            "fn": self.false_negative, "tn": self.true_negative,
            "precision": ratio(self.true_positive, self.true_positive + self.false_positive),
            "recall": ratio(self.true_positive, self.true_positive + self.false_negative),
        })
    }
}

/// Cases where every arm resolved with all requested images, so the arms compare like for like.
fn comparable(case: &Value) -> bool {
    let requested = case["requested_images"].as_u64();
    ["baseline", "checks"].iter().all(|arm| {
        case.get(*arm).is_none_or(|result| {
            result["failure"].is_null() && result["sent_images"].as_u64() == requested
        })
    })
}

fn summary(cases: &[Value], scope: impl Fn(&Value) -> bool) -> Value {
    let cases = cases
        .iter()
        .filter(|case| scope(case) && comparable(case))
        .collect::<Vec<_>>();
    let sweep = |arm: &str, matched: &dyn Fn(&Value) -> bool| {
        let mut confusion = Confusion::default();
        for case in &cases {
            if let Some(result) = case.get(arm) {
                confusion.add(case["label"].as_bool().unwrap_or_default(), matched(result));
            }
        }
        confusion.json()
    };
    let should_show = |result: &Value| result["should_show"].as_f64().unwrap_or_default();
    let requirements_hold = |result: &Value, threshold: f64| {
        result["requirements"].as_array().is_some_and(|scores| {
            scores
                .iter()
                .all(|score| score.as_f64().unwrap_or_default() >= threshold)
        })
    };
    json!({
        "comparable_cases": cases.len(),
        "baseline": BASELINE_THRESHOLDS.iter().map(|threshold| json!({
            "should_show_threshold": threshold,
            "result": sweep("baseline", &|result| should_show(result) >= *threshold),
        })).collect::<Vec<_>>(),
        "checks": GATED_SHOULD_SHOW_THRESHOLDS.iter().flat_map(|show| REQUIREMENT_THRESHOLDS.iter().map(move |requirement| (*show, *requirement))).map(|(show, requirement)| json!({
            "should_show_threshold": show, "requirement_threshold": requirement,
            "result": sweep("checks", &|result| {
                let gated = result["requirements"].as_array().is_some_and(|scores| !scores.is_empty());
                if gated {
                    should_show(result) >= show && requirements_hold(result, requirement)
                } else {
                    should_show(result) >= 0.7
                }
            }),
        })).collect::<Vec<_>>(),
        "deployed": {
            "baseline": sweep("baseline", &|result| result["deployed_match"].as_bool().unwrap_or_default()),
            "checks": sweep("checks", &|result| result["deployed_match"].as_bool().unwrap_or_default()),
        },
    })
}

fn environment(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn read_json(path: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("readable JSON file")).expect("JSON")
}

#[tokio::test]
#[ignore = "manual provider benchmark; requires explicit opt-in and a benchmark account"]
async fn saved_search_requirement_checks_benchmark() {
    assert_eq!(environment("AURA_BENCH_ALLOW_PROVIDER"), "1");
    let prepared = read_json(&environment("AURA_BENCH_PREPARED"));
    let arms = environment("AURA_BENCH_ARMS")
        .split(',')
        .map(|arm| match arm.trim() {
            "baseline" => Arm::Baseline,
            "checks" => Arm::Checks,
            other => panic!("unknown arm {other}"),
        })
        .collect::<Vec<_>>();
    let mut report_groups = Vec::new();
    let mut fixtures = Vec::new();
    let mut labels = Vec::new();
    for path in environment("AURA_BENCH_FIXTURES").split(',') {
        let manifest = read_json(path.trim());
        labels.push(json!({
            "dataset_revision": manifest["dataset_revision"],
            "label_provenance": manifest["label_provenance"],
        }));
        fixtures.extend(cases(&manifest, &prepared, &arms, &mut report_groups));
    }
    let calls = fixtures
        .iter()
        .map(|case| case.requests.len())
        .sum::<usize>();
    let max_calls = environment("AURA_BENCH_MAX_CALLS")
        .parse::<usize>()
        .expect("call budget");
    assert!(
        calls <= max_calls,
        "{calls} classifications exceed the budget of {max_calls}"
    );
    let concurrency = std::env::var("AURA_BENCH_CONCURRENCY")
        .ok()
        .map_or(4, |value| value.parse().expect("concurrency"));
    let model_name: CloudflareModel = std::env::var("AURA_BENCH_CLASSIFIER_MODEL")
        .unwrap_or_else(|_| "clef-2".to_owned())
        .parse()
        .expect("supported classifier model");
    let model = CloudflareClassifierModel::new(
        CloudflareClassifierConfig::new(
            environment("AURA_BENCH_CLOUDFLARE_ACCOUNT_ID"),
            environment("AURA_BENCH_CLOUDFLARE_API_TOKEN"),
            model_name,
        )
        .expect("benchmark provider config"),
    )
    .expect("benchmark provider");
    let requests = fixtures
        .iter()
        .flat_map(|case| case.requests.iter().map(|(_, request)| request.clone()))
        .collect::<Vec<_>>();
    let results = model
        .classify_batch(
            requests,
            ClassificationBatchOptions::new(NonZeroUsize::new(concurrency).expect("concurrency")),
        )
        .await;
    assert_eq!(calls, results.len(), "one result per classification");
    let mut results = results.into_iter();
    let case_reports = fixtures
        .iter()
        .map(|case| {
            let mut report = json!({
                "id": case.id, "dataset": case.dataset, "group": case.group,
                "label": case.label, "requested_images": case.requested_images,
            });
            for (arms, request) in &case.requests {
                let result = results.next().expect("result per request");
                for arm in arms {
                    report[arm.as_str()] = arm_result(&result, request.questions.len() - 1);
                }
            }
            report
        })
        .collect::<Vec<_>>();
    let datasets = labels
        .iter()
        .map(|label| {
            let revision = label["dataset_revision"].clone();
            json!({
                "dataset_revision": revision, "label_provenance": label["label_provenance"],
                "summary": summary(&case_reports, |case| case["dataset"] == revision),
            })
        })
        .collect::<Vec<_>>();
    let report = json!({
        "model": model_name.as_str(),
        "prompt_version": super::MATCH_PROMPT_VERSION,
        "configured_should_show_threshold": 0.7,
        "deployed_should_show_threshold_with_requirements": SHOULD_SHOW_THRESHOLD_WITH_REQUIREMENTS,
        "deployed_requirement_threshold": REQUIREMENT_THRESHOLD,
        "classifications": calls,
        "groups": report_groups,
        "datasets": datasets,
        "overall": summary(&case_reports, |_| true),
        "cases": case_reports,
    });
    std::fs::write(
        environment("AURA_BENCH_REPORT"),
        serde_json::to_vec_pretty(&report).expect("report JSON"),
    )
    .expect("write benchmark report");
}
