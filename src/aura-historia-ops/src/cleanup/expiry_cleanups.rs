//! The bounded expiry cleanups: expired credentials and provider receipts, the consent
//! workflow, and geographic resolution maintenance.

use super::{GEOCODING_PROVIDER, Step};
use application::operation_context::{OperationContext, Principal};
use geo_service::resolution::MaintainResolutionsUseCase;
use oauth_service::ports::ExpiredCredentialCleanupError;
use oauth_service::use_cases::{
    CleanupExpiredCredentialsAndProviderReceiptsUseCase, ExpiryCleanupBatchSize,
};
use platform_process::FailureDiagnostic;
use serde_json::json;
use std::time::Instant;
use user_service::use_cases::{CleanupConsentWorkflowError, CleanupConsentWorkflowUseCase};

const CREDENTIALS: &str = "expiredCredentials";
const CONSENT: &str = "consentWorkflow";
const RESOLUTION: &str = "geographicResolution";

/// Runs each cleanup even when an earlier one failed. Each step reports its duration since the
/// first one started.
pub(super) async fn run_expiry_cleanups(
    cleanup: &(dyn CleanupExpiredCredentialsAndProviderReceiptsUseCase + Send + Sync),
    consent_cleanup: &(dyn CleanupConsentWorkflowUseCase + Send + Sync),
    resolution_maintenance: &dyn MaintainResolutionsUseCase,
    batch_size: ExpiryCleanupBatchSize,
) -> [Step; 3] {
    let started_at = Instant::now();
    [
        run_expired_credential_cleanup(cleanup, batch_size, started_at).await,
        run_consent_workflow_cleanup(consent_cleanup, batch_size, started_at).await,
        run_geographic_resolution_maintenance(resolution_maintenance, batch_size, started_at).await,
    ]
}

async fn run_expired_credential_cleanup(
    cleanup: &(dyn CleanupExpiredCredentialsAndProviderReceiptsUseCase + Send + Sync),
    batch_size: ExpiryCleanupBatchSize,
    started_at: Instant,
) -> Step {
    match cleanup.execute(batch_size).await {
        Ok(counts) => {
            tracing::info!(
                event = "backend_cleanup.expired_credentials.completed",
                outcome = "success",
                batch_size = batch_size.get(),
                access_tokens_deleted = counts.access_tokens_deleted,
                authorization_codes_deleted = counts.authorization_codes_deleted,
                third_party_exchange_codes_deleted = counts.third_party_exchange_codes_deleted,
                provider_receipts_deleted = counts.provider_receipts_deleted,
                refresh_tokens_deleted = counts.refresh_tokens_deleted,
                refresh_token_families_deleted = counts.refresh_token_families_deleted,
                oauth_connections_deleted = counts.oauth_connections_deleted,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(
                CREDENTIALS,
                true,
                json!({
                    "outcome": "success",
                    "accessTokensDeleted": counts.access_tokens_deleted,
                    "authorizationCodesDeleted": counts.authorization_codes_deleted,
                    "thirdPartyExchangeCodesDeleted": counts.third_party_exchange_codes_deleted,
                    "providerReceiptsDeleted": counts.provider_receipts_deleted,
                    "refreshTokensDeleted": counts.refresh_tokens_deleted,
                    "refreshTokenFamiliesDeleted": counts.refresh_token_families_deleted,
                    "oauthConnectionsDeleted": counts.oauth_connections_deleted,
                }),
            )
        }
        Err(error) => {
            let failure = expired_credential_failure(&error);
            tracing::warn!(
                event = "backend_cleanup.expired_credentials.completed",
                outcome = "failure",
                batch_size = batch_size.get(),
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::failed(CREDENTIALS)
        }
    }
}

async fn run_consent_workflow_cleanup(
    cleanup: &(dyn CleanupConsentWorkflowUseCase + Send + Sync),
    batch_size: ExpiryCleanupBatchSize,
    started_at: Instant,
) -> Step {
    match cleanup.execute(batch_size.get() as u16).await {
        Ok(counts) => {
            tracing::info!(
                event = "backend_cleanup.consent_workflow.completed",
                outcome = "success",
                batch_size = batch_size.get(),
                unconfirmed_challenges_deleted = counts.unconfirmed_challenges_deleted,
                confirmed_challenges_deleted = counts.confirmed_challenges_deleted,
                completed_intents_deleted = counts.completed_intents_deleted,
                webhook_receipts_deleted = counts.webhook_receipts_deleted,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(
                CONSENT,
                true,
                json!({
                    "outcome": "success",
                    "unconfirmedChallengesDeleted": counts.unconfirmed_challenges_deleted,
                    "confirmedChallengesDeleted": counts.confirmed_challenges_deleted,
                    "completedIntentsDeleted": counts.completed_intents_deleted,
                    "webhookReceiptsDeleted": counts.webhook_receipts_deleted,
                }),
            )
        }
        Err(error) => {
            let failure = consent_cleanup_failure(&error);
            tracing::warn!(
                event = "backend_cleanup.consent_workflow.completed",
                outcome = "failure",
                batch_size = batch_size.get(),
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::failed(CONSENT)
        }
    }
}

async fn run_geographic_resolution_maintenance(
    maintenance: &dyn MaintainResolutionsUseCase,
    batch_size: ExpiryCleanupBatchSize,
    started_at: Instant,
) -> Step {
    let context = OperationContext {
        principal: Principal::Service("backend-cleanup-worker".into()),
        request_id: "backend-cleanup".into(),
        correlation_id: "backend-cleanup".into(),
    };
    let geography_limit = batch_size.get().min(100) as u32;
    match maintenance.execute(&context, geography_limit).await {
        Ok(counts) => {
            tracing::info!(
                event = "backend_cleanup.geographic_resolution.completed",
                outcome = "success",
                batch_size = geography_limit,
                expired = counts.expired,
                requeued = counts.requeued,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(
                RESOLUTION,
                true,
                json!({"outcome": "success", "expired": counts.expired,
                    "requeued": counts.requeued}),
            )
        }
        Err(error) => {
            let failure = FailureDiagnostic::from_kind(
                "resolution_maintenance",
                error.failure_kind(),
                GEOCODING_PROVIDER,
                &error,
            );
            tracing::warn!(
                event = "backend_cleanup.geographic_resolution.completed",
                outcome = "failure",
                batch_size = geography_limit,
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::failed(RESOLUTION)
        }
    }
}

fn expired_credential_failure(error: &ExpiredCredentialCleanupError) -> FailureDiagnostic {
    match error {
        ExpiredCredentialCleanupError::TemporarilyUnavailable { .. } => {
            FailureDiagnostic::postgres("expired_credentials", error)
        }
    }
}

fn consent_cleanup_failure(error: &CleanupConsentWorkflowError) -> FailureDiagnostic {
    match error {
        CleanupConsentWorkflowError::TransactionFailed { target, .. }
        | CleanupConsentWorkflowError::TemporarilyUnavailable { target, .. } => {
            FailureDiagnostic::postgres(target.label(), error)
        }
        CleanupConsentWorkflowError::InvalidBatchSize => {
            FailureDiagnostic::rejected("consent_workflow", "invalid_batch_size")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::{SENTINEL, failure_diagnostic};
    use geo_service::resolution::{ResolutionError, ResolutionMaintenanceCounts};
    use oauth_service::use_cases::CleanupCounts;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_api::CapturedLogs;
    use user_service::use_cases::{ConsentWorkflowCleanupCounts, ConsentWorkflowCleanupTarget};

    fn failed(steps: &[Step]) -> bool {
        steps.iter().any(|step| !step.succeeded)
    }

    struct RecordingCleanup {
        calls: AtomicUsize,
        fail: bool,
    }

    struct RecordingConsentCleanup {
        calls: AtomicUsize,
        fail: bool,
    }

    struct RecordingGeographyCleanup {
        calls: AtomicUsize,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl MaintainResolutionsUseCase for RecordingGeographyCleanup {
        async fn execute(
            &self,
            context: &OperationContext,
            limit: u32,
        ) -> Result<ResolutionMaintenanceCounts, ResolutionError> {
            assert!(matches!(context.principal, Principal::Service(_)));
            assert_eq!(100, limit);
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(ResolutionError::Storage(Box::new(
                    sqlx::Error::PoolTimedOut,
                )));
            }
            Ok(ResolutionMaintenanceCounts {
                expired: 1,
                requeued: 2,
            })
        }
    }

    #[async_trait::async_trait]
    impl CleanupExpiredCredentialsAndProviderReceiptsUseCase for RecordingCleanup {
        async fn execute(
            &self,
            _batch_size: ExpiryCleanupBatchSize,
        ) -> Result<CleanupCounts, ExpiredCredentialCleanupError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(ExpiredCredentialCleanupError::TemporarilyUnavailable {
                    source: Box::new(sqlx::Error::Protocol(SENTINEL.to_owned())),
                });
            }
            Ok(CleanupCounts {
                access_tokens_deleted: 1,
                authorization_codes_deleted: 2,
                third_party_exchange_codes_deleted: 3,
                provider_receipts_deleted: 4,
                refresh_tokens_deleted: 5,
                refresh_token_families_deleted: 6,
                oauth_connections_deleted: 7,
            })
        }
    }

    #[async_trait::async_trait]
    impl CleanupConsentWorkflowUseCase for RecordingConsentCleanup {
        async fn execute(
            &self,
            _batch_size: u16,
        ) -> Result<ConsentWorkflowCleanupCounts, CleanupConsentWorkflowError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(CleanupConsentWorkflowError::TemporarilyUnavailable {
                    target: ConsentWorkflowCleanupTarget::WebhookReceipts,
                    source: Box::new(sqlx::Error::Tls(Box::new(std::io::Error::other(SENTINEL)))),
                });
            }
            Ok(ConsentWorkflowCleanupCounts {
                unconfirmed_challenges_deleted: 1,
                confirmed_challenges_deleted: 2,
                completed_intents_deleted: 3,
                webhook_receipts_deleted: 4,
            })
        }
    }

    fn recording(
        fail: [bool; 3],
    ) -> (
        RecordingCleanup,
        RecordingConsentCleanup,
        RecordingGeographyCleanup,
    ) {
        (
            RecordingCleanup {
                calls: AtomicUsize::new(0),
                fail: fail[0],
            },
            RecordingConsentCleanup {
                calls: AtomicUsize::new(0),
                fail: fail[1],
            },
            RecordingGeographyCleanup {
                calls: AtomicUsize::new(0),
                fail: fail[2],
            },
        )
    }

    fn assert_each_called_once(
        (cleanup, consent, geography): &(
            RecordingCleanup,
            RecordingConsentCleanup,
            RecordingGeographyCleanup,
        ),
    ) {
        assert_eq!(cleanup.calls.load(Ordering::Relaxed), 1);
        assert_eq!(consent.calls.load(Ordering::Relaxed), 1);
        assert_eq!(geography.calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn should_invoke_each_cleanup_once_per_run_and_report_its_counts() {
        let recording = recording([false; 3]);
        let batch_size = ExpiryCleanupBatchSize::try_from(100).unwrap();

        let steps = run_expiry_cleanups(&recording.0, &recording.1, &recording.2, batch_size).await;

        assert!(!failed(&steps));
        assert_each_called_once(&recording);
        assert_eq!(
            [
                "expiredCredentials",
                "consentWorkflow",
                "geographicResolution"
            ],
            steps.each_ref().map(|step| step.name)
        );
        assert_eq!(Some(7), steps[0].report["oauthConnectionsDeleted"].as_u64());
        assert_eq!(Some(4), steps[1].report["webhookReceiptsDeleted"].as_u64());
        assert_eq!(Some(2), steps[2].report["requeued"].as_u64());
    }

    #[tokio::test]
    async fn should_record_each_failed_cleanup_step_with_only_safe_cause_facts() {
        let recording = recording([true; 3]);
        let batch_size = ExpiryCleanupBatchSize::try_from(100).unwrap();
        let (logs, guard) = CapturedLogs::start();

        let steps = run_expiry_cleanups(&recording.0, &recording.1, &recording.2, batch_size).await;
        drop(guard);

        assert!(steps.iter().all(|step| !step.succeeded));
        assert_eq!(
            json!({"stage": "expired_credentials", "dependency": "postgres",
                "error_category": "protocol"}),
            failure_diagnostic(&logs, "backend_cleanup.expired_credentials.completed")
        );
        assert_eq!(
            json!({"stage": "webhook_receipts", "dependency": "postgres",
                "error_category": "tls"}),
            failure_diagnostic(&logs, "backend_cleanup.consent_workflow.completed")
        );
        assert_eq!(
            json!({"stage": "resolution_maintenance", "dependency": "postgres",
                "error_category": "pool_timed_out"}),
            failure_diagnostic(&logs, "backend_cleanup.geographic_resolution.completed")
        );
        assert!(!logs.text().contains("SENTINEL"));
    }

    #[tokio::test]
    async fn should_run_every_cleanup_step_when_any_one_fails() {
        // Geography also caps a batch size above 100.
        for (fail, batch_size) in [
            ([false, true, false], 100),
            ([true, false, false], 100),
            ([false, false, true], 1000),
        ] {
            let recording = recording(fail);
            let batch_size = ExpiryCleanupBatchSize::try_from(batch_size).unwrap();

            let steps =
                run_expiry_cleanups(&recording.0, &recording.1, &recording.2, batch_size).await;

            assert!(failed(&steps), "{fail:?}");
            assert_eq!(fail, steps.each_ref().map(|step| !step.succeeded));
            assert_each_called_once(&recording);
        }
    }
}
