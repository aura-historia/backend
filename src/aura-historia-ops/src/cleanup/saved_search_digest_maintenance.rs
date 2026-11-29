//! The maintenance step that finalizes ready saved-search digest groups that no completed
//! selection finalized.

use super::Step;
use notification_service::saved_search_digest::MaintainSavedSearchDigestsUseCase;
use platform_process::FailureDiagnostic;
use serde_json::json;
use std::time::Instant;

const NAME: &str = "savedSearchDigestMaintenance";

pub(super) async fn run_saved_search_digest_maintenance(
    maintenance: &dyn MaintainSavedSearchDigestsUseCase,
    limit: usize,
) -> Step {
    let started_at = Instant::now();
    match maintenance.execute(limit).await {
        Ok(report) => Step::new(
            NAME,
            true,
            json!({
                "outcome": "success",
                "groupsFinalized": report.groups_finalized,
                "digestsCreated": report.digests_created,
                "matchesEnrolled": report.matches_enrolled,
            }),
        ),
        Err(error) => {
            let failure = FailureDiagnostic::postgres("saved_search_digest_maintenance", &error);
            tracing::warn!(
                event = "backend_cleanup.saved_search_digest_maintenance.completed",
                outcome = "failure",
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::failed(NAME)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::{SENTINEL, failure_diagnostic};
    use application::transaction::TransactionError;
    use notification_service::saved_search_digest::{
        SavedSearchDigestError, SavedSearchDigestMaintenanceReport,
    };
    use test_api::CapturedLogs;

    struct FailingDigestMaintenance;

    #[async_trait::async_trait]
    impl MaintainSavedSearchDigestsUseCase for FailingDigestMaintenance {
        async fn execute(
            &self,
            _: usize,
        ) -> Result<SavedSearchDigestMaintenanceReport, SavedSearchDigestError> {
            Err(SavedSearchDigestError {
                source: Box::new(TransactionError::CommitFailed(Box::new(sqlx::Error::Io(
                    std::io::Error::other(SENTINEL),
                )))),
            })
        }
    }

    #[tokio::test]
    async fn should_record_a_failed_saved_search_digest_maintenance_without_its_cause() {
        let (logs, guard) = CapturedLogs::start();

        let step = run_saved_search_digest_maintenance(&FailingDigestMaintenance, 10).await;
        drop(guard);

        assert!(!step.succeeded);
        assert_eq!(
            json!({"stage": "saved_search_digest_maintenance", "dependency": "postgres",
                "error_category": "io"}),
            failure_diagnostic(
                &logs,
                "backend_cleanup.saved_search_digest_maintenance.completed"
            )
        );
        assert!(!logs.text().contains("SENTINEL"));
    }
}
