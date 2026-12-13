use classifier_model::{CloudflareClassifierConfig, CloudflareClassifierModel, CloudflareModel};
use fxrate_postgres::SqlxFxRateSnapshotRepositoryFactory;
use notification_postgres::SqlxSavedSearchDigestStoreFactory;
use opensearch::{
    OpenSearch,
    auth::Credentials,
    http::transport::{SingleNodeConnectionPool, TransportBuilder},
};
use platform_opensearch::transport::{CA_CERTIFICATE_ENV, InvalidCaCertificate, trust_private_ca};
use platform_postgres::{PostgresConnectError, PostgresPoolConfig, SqlxUnitOfWork};
use platform_process::postgres::{PostgresConfigError, pool_config_from_env};
use product_listing_opensearch::OpenSearchProductListingSearchReader;
use product_listing_postgres::{
    SqlxProductListingCurrentEventGuardFactory,
    SqlxProductListingSearchFilterMatchSourceReaderFactory,
};
use search_filter_postgres::{
    SqlxExistingSearchFilterMatchReader, SqlxPeriodicSearchFilterCandidateReader,
    SqlxPeriodicSearchFilterMatchingRunLock, SqlxPeriodicSearchFilterProgressFactory,
    SqlxSearchFilterMatchWriterFactory, SqlxSearchIntentTranslationStore,
};
use search_filter_service::match_classification::MatchClassificationSettings;
use search_filter_service::use_cases::{
    BackfillSearchIntentTranslationsHandler, PeriodicSearchFilterMatchingPolicy,
    RunPeriodicSearchFilterMatchingHandler, RunPeriodicSearchFilterMatchingUseCase,
    SearchIntentTranslationBackfillPolicy,
};
use search_filter_translation_llm::LargeLanguageModelSearchIntentTranslator;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

const MAX_HYBRID_SCAN_LIMIT: usize = 100;
const DEFAULT_CLASSIFIER_PROVIDER: &str = "cloudflare";
const DEFAULT_CLASSIFIER_MODEL: &str = "clef-2";
const DEFAULT_SHOULD_SHOW_THRESHOLD_BPS: u16 = 7_000;
/// One pooled connection, unless `POSTGRES_MAX_CONNECTIONS` says otherwise; the run lock holds
/// its own connection beside the pool.
const DEFAULT_POSTGRES_MAX_CONNECTIONS: u32 = 1;
/// Translations of filters saved while the translator failed, or before translations existed.
/// The cap and the time budget bound how long a translator outage can delay matching, about as
/// long as 500 attempts at the former 10 s deadline did; later runs continue.
const INTENT_TRANSLATION_BACKFILL: SearchIntentTranslationBackfillPolicy =
    SearchIntentTranslationBackfillPolicy {
        page_size: NonZeroUsize::new(100).unwrap(),
        max_translations: 500,
        concurrency: NonZeroUsize::new(4).unwrap(),
        time_budget: Duration::from_secs(20 * 60),
    };

pub async fn build_from_env()
-> Result<(Arc<dyn RunPeriodicSearchFilterMatchingUseCase>, Duration), WiringError> {
    let config = PeriodicMatchConfig::from_env()?;
    let pool = config
        .postgres
        .connect()
        .await
        .map_err(|_| PostgresConnectError::Connect)
        .map_err(WiringError::Postgres)?;
    let client = opensearch_client(&config)?;
    let evaluator = CloudflareClassifierModel::new(
        CloudflareClassifierConfig::new(
            config.cloudflare_account_id,
            config.cloudflare_api_token,
            config.classifier_model,
        )
        .map_err(|_| WiringError::ClassifierConfig)?,
    )
    .map_err(|_| WiringError::ClassifierConfig)?;
    let intent_translations = BackfillSearchIntentTranslationsHandler::new(
        SqlxSearchIntentTranslationStore::new(pool.clone()),
        LargeLanguageModelSearchIntentTranslator::anthropic(&config.anthropic_api_key)
            .map_err(WiringError::TranslatorConfig)?,
        INTENT_TRANSLATION_BACKFILL,
    );
    let handler: Arc<dyn RunPeriodicSearchFilterMatchingUseCase> = Arc::new(
        RunPeriodicSearchFilterMatchingHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxPeriodicSearchFilterMatchingRunLock::new(config.postgres),
            SqlxPeriodicSearchFilterCandidateReader::new(pool.clone()),
            SqlxFxRateSnapshotRepositoryFactory,
            OpenSearchProductListingSearchReader::new(client),
            SqlxExistingSearchFilterMatchReader::new(pool),
            SqlxProductListingSearchFilterMatchSourceReaderFactory::new(),
            evaluator,
            SqlxProductListingCurrentEventGuardFactory::new(),
            SqlxSearchFilterMatchWriterFactory,
            SqlxPeriodicSearchFilterProgressFactory,
            SqlxSavedSearchDigestStoreFactory,
            intent_translations,
            config.policy,
        )
        .map_err(WiringError::Handler)?,
    );
    Ok((handler, config.max_run_duration))
}

struct PeriodicMatchConfig {
    postgres: PostgresPoolConfig,
    endpoint: url::Url,
    auth: Option<(String, String)>,
    opensearch_private_ca: Option<String>,
    cloudflare_account_id: String,
    cloudflare_api_token: String,
    classifier_model: CloudflareModel,
    anthropic_api_key: String,

    max_run_duration: Duration,
    policy: PeriodicSearchFilterMatchingPolicy,
}
impl PeriodicMatchConfig {
    fn from_env() -> Result<Self, WiringError> {
        let stage = std::env::var("STAGE")
            .ok()
            .map(|value| value.trim().to_owned());
        let filter_page_size = nonzero("PERIODIC_MATCH_FILTER_PAGE_SIZE", 100)?;
        let hybrid_scan_limit = nonzero("PERIODIC_MATCH_HYBRID_SCAN_LIMIT", 100)?;
        let evaluation_limit = nonzero("PERIODIC_MATCH_EVALUATION_LIMIT", 50)?;
        let classification_concurrency = nonzero("PERIODIC_MATCH_CLASSIFICATION_CONCURRENCY", 8)?;
        let batch_candidates = number("PERIODIC_MATCH_BATCH_CANDIDATES", 1)?;
        let provider = std::env::var("CLASSIFIER_MODEL_PROVIDER")
            .unwrap_or_else(|_| DEFAULT_CLASSIFIER_PROVIDER.to_owned());
        if provider != "cloudflare" {
            return Err(WiringError::ClassifierConfig);
        }
        let classifier_model_name = std::env::var("CLASSIFIER_MODEL")
            .unwrap_or_else(|_| DEFAULT_CLASSIFIER_MODEL.to_owned());
        let classifier_model = CloudflareModel::from_str(classifier_model_name.trim())
            .map_err(|_| WiringError::ClassifierConfig)?;
        let classification = MatchClassificationSettings::new(
            number(
                "SEARCH_FILTER_MATCH_SHOULD_SHOW_THRESHOLD_BPS",
                DEFAULT_SHOULD_SHOW_THRESHOLD_BPS,
            )?,
            batch_candidates,
        )
        .map_err(|_| WiringError::InvalidPolicy)?;
        let max_attempts = nonzero("PERIODIC_MATCH_MAX_ATTEMPTS", 3)?;
        validate_limits(hybrid_scan_limit, evaluation_limit, max_attempts)?;
        let endpoint_raw = required("OPENSEARCH_ENDPOINT_URL")?;
        let endpoint = url::Url::parse(&endpoint_raw).map_err(WiringError::OpenSearchUrl)?;
        let auth = if matches!(stage.as_deref(), Some("local" | "test" | "ephemeral")) {
            None
        } else {
            Some((
                required("OPENSEARCH_USERNAME")?,
                required("OPENSEARCH_PASSWORD")?,
            ))
        };
        let postgres = pool_config_from_env(DEFAULT_POSTGRES_MAX_CONNECTIONS)
            .map_err(WiringError::PostgresConfig)?;

        Ok(Self {
            postgres,
            endpoint,
            auth,
            opensearch_private_ca: std::env::var(CA_CERTIFICATE_ENV).ok(),
            cloudflare_account_id: required("CLOUDFLARE_ACCOUNT_ID")?,
            cloudflare_api_token: required("CLOUDFLARE_API_TOKEN")?,
            classifier_model,
            anthropic_api_key: required("ANTHROPIC_API_KEY")?,

            max_run_duration: positive_duration("PERIODIC_MATCH_MAX_RUN_SECONDS", 7200)?,
            policy: PeriodicSearchFilterMatchingPolicy {
                filter_page_size,
                hybrid_scan_limit,
                evaluation_limit,
                classification_concurrency,
                classification_batch_candidates: classification.batch_candidates(),
                should_show_threshold: classification.should_show_threshold(),
                max_attempts,
                projection_lag: periodic_duration(
                    "PERIODIC_MATCH_PROJECTION_LAG_SECONDS",
                    number::<u64>("PERIODIC_MATCH_PROJECTION_LAG_SECONDS", 900)?,
                )?,
                replay_overlap: periodic_duration(
                    "PERIODIC_MATCH_REPLAY_OVERLAP_SECONDS",
                    number::<u64>("PERIODIC_MATCH_REPLAY_OVERLAP_SECONDS", 7200)?,
                )?,
            },
        })
    }
}
fn validate_limits(
    hybrid_scan_limit: NonZeroUsize,
    evaluation_limit: NonZeroUsize,
    max_attempts: NonZeroUsize,
) -> Result<(), WiringError> {
    if hybrid_scan_limit.get() > MAX_HYBRID_SCAN_LIMIT
        || evaluation_limit.get() > 50
        || evaluation_limit > hybrid_scan_limit
        || max_attempts.get() > 10
    {
        return Err(WiringError::InvalidPolicy);
    }
    Ok(())
}

fn required(name: &'static str) -> Result<String, WiringError> {
    std::env::var(name)
        .ok()
        .and_then(trimmed_non_empty)
        .ok_or(WiringError::MissingEnv { name })
}

fn trimmed_non_empty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn number<T>(name: &'static str, default: T) -> Result<T, WiringError>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    std::env::var(name)
        .ok()
        .map(|value| parse_number(name, &value))
        .unwrap_or(Ok(default))
}

fn parse_number<T>(name: &'static str, value: &str) -> Result<T, WiringError>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    value
        .trim()
        .parse()
        .map_err(|source| WiringError::InvalidNumber {
            name,
            source: Box::new(source),
        })
}
fn nonzero(name: &'static str, default: usize) -> Result<NonZeroUsize, WiringError> {
    NonZeroUsize::new(number(name, default)?).ok_or(WiringError::InvalidPolicy)
}

fn periodic_duration(name: &'static str, seconds: u64) -> Result<time::Duration, WiringError> {
    let seconds = i64::try_from(seconds).map_err(|source| WiringError::InvalidNumber {
        name,
        source: Box::new(source),
    })?;
    Ok(time::Duration::seconds(seconds))
}

fn positive_duration(name: &'static str, default: u64) -> Result<Duration, WiringError> {
    let seconds = NonZeroU64::new(number(name, default)?).ok_or(WiringError::InvalidPolicy)?;
    if seconds.get() > 7200 {
        return Err(WiringError::InvalidPolicy);
    }
    Ok(Duration::from_secs(seconds.get()))
}

fn opensearch_client(config: &PeriodicMatchConfig) -> Result<OpenSearch, WiringError> {
    let pool = SingleNodeConnectionPool::new(config.endpoint.clone());
    let builder = trust_private_ca(
        TransportBuilder::new(pool),
        config.opensearch_private_ca.as_deref(),
    )
    .map_err(WiringError::OpenSearchCa)?;
    let builder = match &config.auth {
        Some((username, password)) => {
            builder.auth(Credentials::Basic(username.to_owned(), password.to_owned()))
        }
        None => builder,
    };
    Ok(OpenSearch::new(builder.build().map_err(|error| {
        WiringError::OpenSearch {
            detail: error.to_string(),
        }
    })?))
}
#[derive(Debug, thiserror::Error)]
pub enum WiringError {
    #[error("missing required environment variable {name}")]
    MissingEnv { name: &'static str },
    #[error("invalid numeric environment variable {name}")]
    InvalidNumber {
        name: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("invalid periodic matching policy")]
    InvalidPolicy,
    #[error("invalid PostgreSQL configuration")]
    PostgresConfig(#[source] PostgresConfigError),
    #[error("invalid OpenSearch endpoint")]
    OpenSearchUrl(#[source] url::ParseError),
    #[error("failed to connect to PostgreSQL")]
    Postgres(#[source] PostgresConnectError),
    #[error("failed to configure OpenSearch: {detail}")]
    OpenSearch { detail: String },
    #[error("failed to configure OpenSearch's private CA")]
    OpenSearchCa(#[source] InvalidCaCertificate),
    #[error("classifier provider configuration is invalid")]
    ClassifierConfig,
    #[error("search intent translator configuration is invalid")]
    TranslatorConfig(#[source] large_language_model::LargeLanguageModelError),
    #[error("failed to build periodic matching handler")]
    Handler(#[source] search_filter_service::use_cases::RunPeriodicSearchFilterMatchingError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_enforce_two_hour_matching_cap() {
        assert_eq!(
            positive_duration("PERIODIC_MATCH_MAX_RUN_SECONDS", 7200).unwrap(),
            Duration::from_secs(7200)
        );
        assert!(matches!(
            positive_duration("PERIODIC_MATCH_MAX_RUN_SECONDS", 7201),
            Err(WiringError::InvalidPolicy)
        ));
    }

    #[test]
    fn should_enforce_hybrid_evaluation_and_attempt_limits() {
        let valid = |hybrid, evaluation, attempts| {
            validate_limits(
                NonZeroUsize::new(hybrid).unwrap(),
                NonZeroUsize::new(evaluation).unwrap(),
                NonZeroUsize::new(attempts).unwrap(),
            )
        };
        assert!(valid(100, 50, 10).is_ok());
        assert!(matches!(valid(100, 51, 1), Err(WiringError::InvalidPolicy)));
        assert!(matches!(
            valid(100, 100, 1),
            Err(WiringError::InvalidPolicy)
        ));
        assert!(matches!(valid(101, 1, 1), Err(WiringError::InvalidPolicy)));
        assert!(matches!(valid(10, 11, 1), Err(WiringError::InvalidPolicy)));
        assert!(matches!(valid(10, 10, 11), Err(WiringError::InvalidPolicy)));
    }

    #[test]
    fn should_trim_string_and_numeric_wiring_inputs() {
        assert_eq!(
            trimmed_non_empty("  value  ".to_owned()),
            Some("value".to_owned())
        );
        assert!(matches!(
            parse_number::<u16>("POSTGRES_PORT", " 5432 "),
            Ok(5432)
        ));
    }

    #[test]
    fn config_probe() {
        let Ok(expected) = std::env::var("AURA_TEST_CONFIG_EXPECT") else {
            return;
        };
        let config = PeriodicMatchConfig::from_env();
        match expected.as_str() {
            "valid-local" => {
                let config = config.expect("valid local configuration");
                assert!(config.auth.is_none());
                assert_eq!(1, config.policy.classification_batch_candidates.get());
                assert_eq!(config.endpoint.as_str(), "https://search.example.test/");
                assert_eq!(1, config.postgres.max_connections());
            }
            "valid-prod" => {
                let config = config.expect("valid production configuration");
                assert_eq!(
                    config.auth,
                    Some(("reader".to_owned(), "secret".to_owned()))
                );
            }
            "batch" => assert_eq!(
                50,
                config
                    .expect("valid text batch setting")
                    .policy
                    .classification_batch_candidates
                    .get()
            ),
            "policy" => assert!(matches!(config, Err(WiringError::InvalidPolicy))),
            "classifier" => assert!(matches!(config, Err(WiringError::ClassifierConfig))),
            "url" => assert!(matches!(config, Err(WiringError::OpenSearchUrl(_)))),
            "number" => assert!(matches!(config, Err(WiringError::InvalidNumber { .. }))),
            "postgres" => assert!(matches!(config, Err(WiringError::PostgresConfig(_)))),
            "pool" => assert_eq!(
                3,
                config.expect("valid pool size").postgres.max_connections()
            ),
            "missing" => assert!(matches!(config, Err(WiringError::MissingEnv { .. }))),
            other => panic!("unexpected configuration test case: {other}"),
        }
    }

    #[test]
    fn validates_startup_configuration_without_network_or_environment_races() {
        use std::process::Command;

        let base = [
            ("STAGE", "test"),
            ("OPENSEARCH_ENDPOINT_URL", "https://search.example.test/"),
            ("POSTGRES_HOST", "database.example.test"),
            ("POSTGRES_DATABASE", "aura"),
            ("POSTGRES_USERNAME", "user"),
            ("POSTGRES_PASSWORD", "password"),
            ("CLASSIFIER_MODEL_PROVIDER", "cloudflare"),
            ("CLOUDFLARE_ACCOUNT_ID", "account"),
            ("CLOUDFLARE_API_TOKEN", "test-token"),
            ("ANTHROPIC_API_KEY", "test-key"),
        ];
        let cases: &[(&[(&str, &str)], &str)] = &[
            (&[], "valid-local"),
            (&[("PERIODIC_MATCH_BATCH_CANDIDATES", "1")], "valid-local"),
            (&[("PERIODIC_MATCH_BATCH_CANDIDATES", "50")], "batch"),
            (&[("PERIODIC_MATCH_BATCH_CANDIDATES", "0")], "policy"),
            (&[("PERIODIC_MATCH_BATCH_CANDIDATES", "51")], "policy"),
            (&[("PERIODIC_MATCH_BATCH_CANDIDATES", "1.5")], "number"),
            (
                &[
                    ("STAGE", "prod"),
                    ("OPENSEARCH_USERNAME", "reader"),
                    ("OPENSEARCH_PASSWORD", "secret"),
                ],
                "valid-prod",
            ),
            (&[("STAGE", "prod")], "missing"),
            (&[("CLOUDFLARE_API_TOKEN", "  ")], "missing"),
            (&[("ANTHROPIC_API_KEY", "")], "missing"),
            (&[("OPENSEARCH_ENDPOINT_URL", "not-a-url")], "url"),
            (&[("POSTGRES_PORT", "65536")], "postgres"),
            (&[("POSTGRES_MAX_CONNECTIONS", "0")], "postgres"),
            (&[("POSTGRES_HOST", "")], "postgres"),
            (&[("POSTGRES_MAX_CONNECTIONS", "3")], "pool"),
            (&[("PERIODIC_MATCH_HYBRID_SCAN_LIMIT", "101")], "policy"),
            (&[("PERIODIC_MATCH_EVALUATION_LIMIT", "101")], "policy"),
            (&[("PERIODIC_MATCH_MAX_RUN_SECONDS", "0")], "policy"),
            (&[("PERIODIC_MATCH_MAX_RUN_SECONDS", "7201")], "policy"),
            (
                &[("SEARCH_FILTER_MATCH_SHOULD_SHOW_THRESHOLD_BPS", "10001")],
                "policy",
            ),
            (&[("CLASSIFIER_MODEL", "gemini")], "classifier"),
            (&[("CLASSIFIER_MODEL_PROVIDER", "jev")], "classifier"),
            (
                &[(
                    "PERIODIC_MATCH_PROJECTION_LAG_SECONDS",
                    "18446744073709551615",
                )],
                "number",
            ),
        ];
        for (overrides, expected) in cases {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .env_clear()
                .envs(base)
                .envs(overrides.iter().copied())
                .env("AURA_TEST_CONFIG_EXPECT", expected)
                .args([
                    "--exact",
                    "wiring::search_filter_periodic_match::tests::config_probe",
                ]);
            if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
                command.env("LLVM_PROFILE_FILE", profile);
            }
            let result = command.output().expect("run isolated configuration test");
            assert!(
                result.status.success(),
                "case {expected} {overrides:?}: {} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }

    #[test]
    fn should_reject_numeric_values_outside_the_target_type() {
        assert!(matches!(
            parse_number::<u16>("POSTGRES_PORT", "65536"),
            Err(WiringError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse_number::<u64>("PERIODIC_MATCH_PROJECTION_LAG_SECONDS", "-1"),
            Err(WiringError::InvalidNumber { .. })
        ));
        assert!(matches!(
            periodic_duration("PERIODIC_MATCH_PROJECTION_LAG_SECONDS", u64::MAX),
            Err(WiringError::InvalidNumber { .. })
        ));
    }
}
