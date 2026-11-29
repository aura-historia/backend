//! The maintenance step that generates saved-search notifications whose wake-up was lost.

use super::Step;
use platform_process::FailureDiagnostic;
use search_filter_service::use_cases::RecoverSavedSearchNotificationsUseCase;
use serde_json::json;
use std::time::Instant;

const NAME: &str = "savedSearchNotificationRecovery";

/// Each failed selection is deferred by the use case and recorded here once; any failure fails
/// the step.
pub(super) async fn run_saved_search_notification_recovery(
    recovery: &dyn RecoverSavedSearchNotificationsUseCase,
    limit: usize,
) -> Step {
    let started_at = Instant::now();
    let report = match recovery.execute(limit).await {
        Ok(report) => report,
        Err(error) => {
            let failure = FailureDiagnostic::postgres("saved_search_notification_read", &error);
            tracing::warn!(
                event = "backend_cleanup.saved_search_notification_recovery.completed",
                outcome = "failure",
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
                duration_ms = started_at.elapsed().as_millis(),
            );
            return Step::failed(NAME);
        }
    };
    for failed in &report.failures {
        let failure = FailureDiagnostic::from_kind(
            failed.error.failure_stage(),
            failed.error.failure_kind(),
            None,
            &failed.error,
        );
        tracing::warn!(
            event = "backend_cleanup.saved_search_notification.recovery_failed",
            user_id = %failed.user_id,
            search_filter_id = %failed.search_filter_id,
            stage = failure.stage(),
            dependency = failure.dependency(),
            error_category = failure.category(),
            sqlstate = failure.sqlstate(),
        );
    }
    if let Some(error) = &report.defer_failure {
        let failure = FailureDiagnostic::postgres("saved_search_notification_defer", error);
        tracing::warn!(
            event = "backend_cleanup.saved_search_notification_recovery.completed",
            outcome = "failure",
            recovered = report.recovered,
            failed = report.failures.len(),
            stage = failure.stage(),
            dependency = failure.dependency(),
            error_category = failure.category(),
            sqlstate = failure.sqlstate(),
            duration_ms = started_at.elapsed().as_millis(),
        );
        return Step::new(
            NAME,
            false,
            json!({"outcome": "failure", "recovered": report.recovered,
                "failed": report.failures.len()}),
        );
    }
    let outcome = if report.failures.is_empty() {
        "success"
    } else {
        "incomplete"
    };
    tracing::info!(
        event = "backend_cleanup.saved_search_notification_recovery.completed",
        outcome,
        recovered = report.recovered,
        failed = report.failures.len(),
        duration_ms = started_at.elapsed().as_millis(),
    );
    Step::new(
        NAME,
        report.failures.is_empty(),
        json!({"outcome": outcome, "recovered": report.recovered,
            "failed": report.failures.len()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::{SENTINEL, failure_diagnostic};
    use search_filter_core::user_search_filter_id::UserSearchFilterId;
    use search_filter_service::use_cases::{
        GenerateSearchFilterMatchNotificationError, SavedSearchNotificationRecoveryError,
        SavedSearchNotificationRecoveryFailure, SavedSearchNotificationRecoveryReport,
    };
    use test_api::CapturedLogs;
    use user_core::user_id::UserId;

    struct PartialNotificationRecovery;

    #[async_trait::async_trait]
    impl RecoverSavedSearchNotificationsUseCase for PartialNotificationRecovery {
        async fn execute(
            &self,
            _: usize,
        ) -> Result<SavedSearchNotificationRecoveryReport, SavedSearchNotificationRecoveryError>
        {
            Ok(SavedSearchNotificationRecoveryReport {
                recovered: 1,
                failures: vec![SavedSearchNotificationRecoveryFailure {
                    user_id: UserId::new(),
                    search_filter_id: UserSearchFilterId::new(),
                    error:
                        GenerateSearchFilterMatchNotificationError::UserTierEntitlementsLockFailed {
                            source: Box::new(sqlx::Error::PoolTimedOut),
                        },
                }],
                defer_failure: None,
            })
        }
    }

    struct FailingNotificationRecovery;

    #[async_trait::async_trait]
    impl RecoverSavedSearchNotificationsUseCase for FailingNotificationRecovery {
        async fn execute(
            &self,
            _: usize,
        ) -> Result<SavedSearchNotificationRecoveryReport, SavedSearchNotificationRecoveryError>
        {
            Err(SavedSearchNotificationRecoveryError {
                source: Box::new(sqlx::Error::Io(std::io::Error::other(SENTINEL))),
            })
        }
    }

    #[tokio::test]
    async fn should_record_each_failed_saved_search_selection_and_fail_the_step() {
        let (logs, guard) = CapturedLogs::start();

        let step = run_saved_search_notification_recovery(&PartialNotificationRecovery, 10).await;
        drop(guard);

        assert!(!step.succeeded);
        assert_eq!(
            json!({"outcome": "incomplete", "recovered": 1, "failed": 1}),
            step.report
        );
        assert_eq!(
            json!({"stage": "tier_entitlements_lock", "dependency": "postgres",
                "error_category": "pool_timed_out"}),
            failure_diagnostic(
                &logs,
                "backend_cleanup.saved_search_notification.recovery_failed"
            )
        );
        let completed = logs.events_where(
            "event",
            "backend_cleanup.saved_search_notification_recovery.completed",
        );
        assert_eq!(Some("incomplete"), completed[0]["outcome"].as_str());
        assert_eq!(Some(1), completed[0]["failed"].as_u64());
    }

    #[tokio::test]
    async fn should_record_a_failed_saved_search_notification_recovery_without_its_cause() {
        let (logs, guard) = CapturedLogs::start();

        let step = run_saved_search_notification_recovery(&FailingNotificationRecovery, 10).await;
        drop(guard);

        assert!(!step.succeeded);
        assert_eq!(
            json!({"stage": "saved_search_notification_read", "dependency": "postgres",
                "error_category": "io"}),
            failure_diagnostic(
                &logs,
                "backend_cleanup.saved_search_notification_recovery.completed"
            )
        );
        assert!(!logs.text().contains("SENTINEL"));
    }
}
