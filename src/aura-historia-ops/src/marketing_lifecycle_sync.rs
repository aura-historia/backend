//! Keeps Loops' lifecycle contact properties current for users with marketing consent, and
//! clears them for users who lost it ([contract](../../../docs/marketing-consent.md#lifecycle-properties)).
//! A host timer runs it every 15 minutes; work a run leaves is done by the next.

use crate::OpsError;
use platform_process::config::{optional, required};
use serde_json::{Value, json};
use std::{num::NonZeroU16, time::Duration};
use user_loops::{LoopsMarketingLifecyclePropertyWriter, LoopsNewsletterConfig};
use user_postgres::{SqlxMarketingLifecyclePushLedger, SqlxMarketingLifecycleSnapshotReader};
use user_service::use_cases::{
    MarketingLifecycleSyncLimits, MarketingLifecycleSyncReport, MarketingLifecycleSyncStop,
    SyncMarketingLifecyclePropertiesHandler, SyncMarketingLifecyclePropertiesUseCase,
};

const COMMAND: &str = "marketing-lifecycle-sync";
const DEFAULT_LOOPS_API_BASE_URL: &str = "https://app.loops.so/api";
const LIMITS: MarketingLifecycleSyncLimits = MarketingLifecycleSyncLimits {
    batch_size: NonZeroU16::new(100).expect("positive"),
    // At two requests per contact and three per second, about eleven minutes of a 15-minute slot.
    max_provider_contacts: 1_000,
};
/// Three requests per second leave most of Loops' ten per second for the API and the worker,
/// whose consent writes are not paced.
const REQUEST_INTERVAL: Duration = Duration::from_millis(334);

/// The run left work for the next one because the provider or some contacts failed.
#[derive(Debug, thiserror::Error)]
#[error(
    "lifecycle properties left for the next run: {failed} contacts failed, provider stop: {provider_stop}"
)]
struct Unfinished {
    failed: u32,
    provider_stop: &'static str,
}

pub(crate) async fn run() -> Result<Value, OpsError> {
    let writer = LoopsMarketingLifecyclePropertyWriter::new(loops_config()?, REQUEST_INTERVAL)
        .map_err(|error| OpsError::failed(COMMAND, error))?;
    let pool = crate::pool().await?;
    let sync = SyncMarketingLifecyclePropertiesHandler::new(
        SqlxMarketingLifecycleSnapshotReader::new(pool.clone()),
        SqlxMarketingLifecyclePushLedger::new(pool),
        writer,
    );
    let report = sync
        .execute(LIMITS)
        .await
        .map_err(|error| OpsError::failed(COMMAND, error))?;
    outcome(report)
}

fn loops_config() -> Result<LoopsNewsletterConfig, OpsError> {
    let config = |error: platform_process::config::ConfigError| OpsError::Config(error.into());
    LoopsNewsletterConfig::new(
        required("LOOPS_API_KEY").map_err(config)?,
        required("LOOPS_NEWSLETTER_LIST_ID").map_err(config)?,
        optional("LOOPS_API_BASE_URL", DEFAULT_LOOPS_API_BASE_URL.to_owned()).map_err(config)?,
    )
    .map_err(|error| OpsError::Config(error.into()))
}

/// The counts of a run, which hold no contact data. A run that reached its contact limit
/// succeeded; one with failed contacts or a provider stop fails after logging its counts.
fn outcome(report: MarketingLifecycleSyncReport) -> Result<Value, OpsError> {
    let counts = json!({
        "pushed": report.pushed,
        "unchanged": report.unchanged,
        "skippedMissingContact": report.skipped_missing_contact,
        "skippedOtherContact": report.skipped_other_contact,
        "cleared": report.cleared,
        "forgottenWithoutWrite": report.forgotten_without_write,
        "failed": report.failed,
        "stopped": report.stopped.map(stop_name),
    });
    if report.is_success() {
        return Ok(json!({ "outcome": "success", "contacts": counts }));
    }
    tracing::warn!(event = "ops.marketing_lifecycle_sync.unfinished", contacts = %counts);
    Err(OpsError::failed(
        COMMAND,
        Unfinished {
            failed: report.failed,
            provider_stop: match report.stopped {
                Some(MarketingLifecycleSyncStop::Provider(error)) => error.diagnostic_category(),
                _ => "none",
            },
        },
    ))
}

fn stop_name(stop: MarketingLifecycleSyncStop) -> &'static str {
    match stop {
        MarketingLifecycleSyncStop::ContactLimit => "contact_limit",
        MarketingLifecycleSyncStop::Provider(error) => error.diagnostic_category(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use user_service::ports::MarketingLifecyclePropertyError;

    #[test]
    fn should_report_the_counts_of_a_run_that_reached_its_contact_limit() {
        let report = MarketingLifecycleSyncReport {
            pushed: 3,
            cleared: 1,
            stopped: Some(MarketingLifecycleSyncStop::ContactLimit),
            ..MarketingLifecycleSyncReport::default()
        };

        let value = outcome(report).unwrap();

        assert_eq!(json!("success"), value["outcome"]);
        assert_eq!(json!(3), value["contacts"]["pushed"]);
        assert_eq!(json!(1), value["contacts"]["cleared"]);
        assert_eq!(json!("contact_limit"), value["contacts"]["stopped"]);
    }

    #[test]
    fn should_fail_a_run_the_provider_stopped_or_with_failed_contacts() {
        for report in [
            MarketingLifecycleSyncReport {
                stopped: Some(MarketingLifecycleSyncStop::Provider(
                    MarketingLifecyclePropertyError::Throttled { status: Some(429) },
                )),
                ..MarketingLifecycleSyncReport::default()
            },
            MarketingLifecycleSyncReport {
                failed: 2,
                ..MarketingLifecycleSyncReport::default()
            },
        ] {
            let Err(OpsError::Failed { command, .. }) = outcome(report) else {
                panic!("an unfinished run fails");
            };
            assert_eq!(COMMAND, command);
        }
    }
}
