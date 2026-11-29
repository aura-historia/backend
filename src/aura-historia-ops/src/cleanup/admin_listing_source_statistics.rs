//! The maintenance step that recalculates the per-ListingSource statistics of the admin
//! listing-source overview.

use super::Step;
use admin_overview_service::{
    RefreshAdminListingSourceStatisticsError, RefreshAdminListingSourceStatisticsUseCase,
};
use platform_process::{Dependency, FailureDiagnostic};
use serde_json::json;
use std::time::Instant;

const NAME: &str = "adminListingSourceStatisticsRefresh";
const EVENT: &str = "backend_cleanup.admin_listing_source_statistics.refreshed";

/// The use case recalculates only once the stored calculation is due, so most runs skip the
/// full aggregate.
pub(super) async fn run_admin_listing_source_statistics_refresh(
    refresh: &dyn RefreshAdminListingSourceStatisticsUseCase,
) -> Step {
    let started_at = Instant::now();
    match refresh.execute().await {
        Ok(None) => {
            tracing::info!(
                event = EVENT,
                outcome = "current",
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(NAME, true, json!({"outcome": "current"}))
        }
        Ok(Some(refresh)) => {
            tracing::info!(
                event = EVENT,
                outcome = "success",
                sources = refresh.sources,
                listings = refresh.listings,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(
                NAME,
                true,
                json!({
                    "outcome": "success",
                    "sources": refresh.sources,
                    "listings": refresh.listings,
                }),
            )
        }
        Err(error) => {
            let failure = refresh_failure(&error);
            tracing::warn!(
                event = EVENT,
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

fn refresh_failure(error: &RefreshAdminListingSourceStatisticsError) -> FailureDiagnostic {
    use RefreshAdminListingSourceStatisticsError as E;
    match error {
        E::RefresherTemporarilyUnavailable { .. } => {
            FailureDiagnostic::postgres("statistics_calculation", error)
        }
        E::RefresherInvalidReadModel { .. } => FailureDiagnostic::new(
            "statistics_calculation",
            Dependency::Postgres,
            "invalid_read_model",
            None,
        ),
        E::BeginTransaction { .. } => FailureDiagnostic::postgres("statistics_begin", error),
        E::CommitTransaction { .. } => FailureDiagnostic::postgres("statistics_commit", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use admin_overview_service::use_cases::refresh_admin_listing_source_statistics::AdminListingSourceStatisticsRefresh;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_api::CapturedLogs;

    const SENTINEL: &str = "SENTINEL_PAYLOAD_TOKEN_person@example.com";

    struct RecordingRefresh {
        calls: AtomicUsize,
        due: bool,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl RefreshAdminListingSourceStatisticsUseCase for RecordingRefresh {
        async fn execute(
            &self,
        ) -> Result<
            Option<AdminListingSourceStatisticsRefresh>,
            RefreshAdminListingSourceStatisticsError,
        > {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(
                    RefreshAdminListingSourceStatisticsError::RefresherTemporarilyUnavailable {
                        source: Box::new(sqlx::Error::Io(std::io::Error::other(SENTINEL))),
                    },
                );
            }
            Ok(self.due.then(|| AdminListingSourceStatisticsRefresh {
                as_of: std::time::SystemTime::UNIX_EPOCH.into(),
                sources: 2,
                listings: 5,
            }))
        }
    }

    fn refresh(due: bool, fail: bool) -> RecordingRefresh {
        RecordingRefresh {
            calls: AtomicUsize::new(0),
            due,
            fail,
        }
    }

    #[tokio::test]
    async fn should_fail_the_step_only_for_a_failed_statistics_refresh() {
        for (due, fail, outcome) in [
            (true, false, "success"),
            (false, false, "current"),
            (true, true, "failure"),
        ] {
            let refresh = refresh(due, fail);

            let step = run_admin_listing_source_statistics_refresh(&refresh).await;

            assert_eq!(fail, !step.succeeded);
            assert_eq!(Some(outcome), step.report["outcome"].as_str());
            assert_eq!(1, refresh.calls.load(Ordering::Relaxed));
        }
    }

    #[tokio::test]
    async fn should_record_the_failed_statistics_refresh_stage_without_its_cause() {
        let refresh = refresh(true, true);
        let (logs, guard) = CapturedLogs::start();

        let step = run_admin_listing_source_statistics_refresh(&refresh).await;
        drop(guard);

        assert!(!step.succeeded);
        let events = logs.events_where("event", EVENT);
        assert_eq!(1, events.len());
        assert_eq!(
            Some(&json!("statistics_calculation")),
            events[0].get("stage")
        );
        assert_eq!(Some(&json!("postgres")), events[0].get("dependency"));
        assert_eq!(Some(&json!("io")), events[0].get("error_category"));
        assert!(!logs.text().contains("SENTINEL"));
        assert!(!step.report.to_string().contains("SENTINEL"));
    }
}
