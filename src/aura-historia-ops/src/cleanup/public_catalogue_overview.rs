//! The maintenance step that recalculates the public catalogue overview.

use super::Step;
use platform_process::{Dependency, FailureDiagnostic};
use product_listing_service::use_cases::{
    RefreshPublicCatalogueOverviewError, RefreshPublicCatalogueOverviewUseCase,
};
use serde_json::json;
use std::time::Instant;

const NAME: &str = "publicCatalogueOverviewRefresh";
const EVENT: &str = "backend_cleanup.public_catalogue_overview.refreshed";

/// The use case recalculates only once the stored calculation is due, so most runs skip the
/// full aggregate.
pub(super) async fn run_public_catalogue_overview_refresh(
    refresh: &dyn RefreshPublicCatalogueOverviewUseCase,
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
                stored = refresh.stored,
                live_objects = refresh.overview.live_objects,
                sources_indexed = refresh.overview.sources_indexed,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(
                NAME,
                true,
                json!({
                    "outcome": "success",
                    "stored": refresh.stored,
                    "liveObjects": refresh.overview.live_objects,
                    "sourcesIndexed": refresh.overview.sources_indexed,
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

fn refresh_failure(error: &RefreshPublicCatalogueOverviewError) -> FailureDiagnostic {
    use RefreshPublicCatalogueOverviewError as E;
    match error {
        E::RefresherTemporarilyUnavailable { .. } => {
            FailureDiagnostic::postgres("overview_calculation", error)
        }
        E::RefresherInvalidReadModel { .. } => FailureDiagnostic::new(
            "overview_calculation",
            Dependency::Postgres,
            "invalid_read_model",
            None,
        ),
        E::BeginTransaction { .. } => FailureDiagnostic::postgres("overview_begin", error),
        E::CommitTransaction { .. } => FailureDiagnostic::postgres("overview_commit", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::{SENTINEL, failure_diagnostic};
    use product_listing_service::use_cases::{
        PublicCatalogueOverview, PublicCatalogueOverviewRefresh, SourcesIndexedByType,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_api::CapturedLogs;

    struct RecordingOverviewRefresh {
        calls: AtomicUsize,
        due: bool,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl RefreshPublicCatalogueOverviewUseCase for RecordingOverviewRefresh {
        async fn execute(
            &self,
        ) -> Result<Option<PublicCatalogueOverviewRefresh>, RefreshPublicCatalogueOverviewError>
        {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(
                    RefreshPublicCatalogueOverviewError::RefresherTemporarilyUnavailable {
                        source: Box::new(sqlx::Error::Io(std::io::Error::other(SENTINEL))),
                    },
                );
            }
            Ok(self.due.then(|| PublicCatalogueOverviewRefresh {
                overview: PublicCatalogueOverview {
                    as_of: std::time::SystemTime::UNIX_EPOCH.into(),
                    sources_indexed: 1,
                    sources_indexed_by_type: SourcesIndexedByType {
                        dealers: 1,
                        auction_houses: 0,
                        marketplaces: 0,
                        auction_platforms: 0,
                    },
                    live_objects: 2,
                    countries: 0,
                    languages: 1,
                    new_objects_last_7_days: 0,
                },
                stored: true,
            }))
        }
    }

    #[tokio::test]
    async fn should_fail_the_step_only_for_a_failed_overview_refresh() {
        for (due, fail, outcome) in [
            (true, false, "success"),
            (false, false, "current"),
            (true, true, "failure"),
        ] {
            let refresh = RecordingOverviewRefresh {
                calls: AtomicUsize::new(0),
                due,
                fail,
            };

            let step = run_public_catalogue_overview_refresh(&refresh).await;

            assert_eq!(fail, !step.succeeded);
            assert_eq!(Some(outcome), step.report["outcome"].as_str());
            assert_eq!(1, refresh.calls.load(Ordering::Relaxed));
        }
    }

    #[tokio::test]
    async fn should_record_the_failed_overview_refresh_stage_without_its_cause() {
        let refresh = RecordingOverviewRefresh {
            calls: AtomicUsize::new(0),
            due: true,
            fail: true,
        };
        let (logs, guard) = CapturedLogs::start();

        let step = run_public_catalogue_overview_refresh(&refresh).await;
        drop(guard);

        assert!(!step.succeeded);
        assert_eq!(
            json!({"stage": "overview_calculation", "dependency": "postgres",
                "error_category": "io"}),
            failure_diagnostic(&logs, "backend_cleanup.public_catalogue_overview.refreshed")
        );
        assert!(!logs.text().contains("SENTINEL"));
        assert!(!step.report.to_string().contains("SENTINEL"));
    }
}
