//! The maintenance step that records the figures of the UTC day that ended last for the admin
//! overviews' history.

use super::Step;
use admin_overview_service::{RecordAdminDailyStatisticsError, RecordAdminDailyStatisticsUseCase};
use platform_process::{Dependency, FailureDiagnostic};
use serde_json::json;
use std::time::Instant;

const NAME: &str = "adminDailyStatisticsRecord";
const EVENT: &str = "backend_cleanup.admin_daily_statistics.recorded";

/// The use case records a day once, so every run after the first one of a day finds it
/// recorded.
pub(super) async fn run_admin_daily_statistics_record(
    record: &dyn RecordAdminDailyStatisticsUseCase,
) -> Step {
    let started_at = Instant::now();
    match record.execute().await {
        Ok(None) => {
            tracing::info!(
                event = EVENT,
                outcome = "current",
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(NAME, true, json!({"outcome": "current"}))
        }
        Ok(Some(record)) => {
            let day = record.day.to_string();
            tracing::info!(
                event = EVENT,
                outcome = "success",
                day = %day,
                duration_ms = started_at.elapsed().as_millis(),
            );
            Step::new(NAME, true, json!({"outcome": "success", "day": day}))
        }
        Err(error) => {
            let failure = record_failure(&error);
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

fn record_failure(error: &RecordAdminDailyStatisticsError) -> FailureDiagnostic {
    use RecordAdminDailyStatisticsError as E;
    match error {
        E::RecorderTemporarilyUnavailable { .. } => {
            FailureDiagnostic::postgres("daily_statistics_record", error)
        }
        E::RecorderInvalidReadModel { .. } => FailureDiagnostic::new(
            "daily_statistics_record",
            Dependency::Postgres,
            "invalid_read_model",
            None,
        ),
        E::BeginTransaction { .. } => FailureDiagnostic::postgres("daily_statistics_begin", error),
        E::CommitTransaction { .. } => {
            FailureDiagnostic::postgres("daily_statistics_commit", error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::SENTINEL;
    use admin_overview_service::AdminDailyStatisticsRecord;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_api::CapturedLogs;
    use time::{Date, Month, OffsetDateTime};

    struct RecordingRecord {
        calls: AtomicUsize,
        due: bool,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl RecordAdminDailyStatisticsUseCase for RecordingRecord {
        async fn execute(
            &self,
        ) -> Result<Option<AdminDailyStatisticsRecord>, RecordAdminDailyStatisticsError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(
                    RecordAdminDailyStatisticsError::RecorderTemporarilyUnavailable {
                        source: Box::new(sqlx::Error::Io(std::io::Error::other(SENTINEL))),
                    },
                );
            }
            let day = Date::from_calendar_date(2026, Month::December, 3)
                .unwrap_or_else(|error| panic!("invalid test day: {error}"));
            Ok(self.due.then_some(AdminDailyStatisticsRecord {
                day,
                as_of: OffsetDateTime::UNIX_EPOCH,
            }))
        }
    }

    fn record(due: bool, fail: bool) -> RecordingRecord {
        RecordingRecord {
            calls: AtomicUsize::new(0),
            due,
            fail,
        }
    }

    #[tokio::test]
    async fn should_fail_the_step_only_for_a_failed_record() {
        for (due, fail, outcome) in [
            (true, false, "success"),
            (false, false, "current"),
            (true, true, "failure"),
        ] {
            let record = record(due, fail);

            let step = run_admin_daily_statistics_record(&record).await;

            assert_eq!(fail, !step.succeeded);
            assert_eq!(Some(outcome), step.report["outcome"].as_str());
            assert_eq!(1, record.calls.load(Ordering::Relaxed));
        }
    }

    #[tokio::test]
    async fn should_report_the_recorded_day() {
        let step = run_admin_daily_statistics_record(&record(true, false)).await;

        assert_eq!(Some("2026-12-03"), step.report["day"].as_str());
    }

    #[tokio::test]
    async fn should_record_the_failed_record_stage_without_its_cause() {
        let record = record(true, true);
        let (logs, guard) = CapturedLogs::start();

        let step = run_admin_daily_statistics_record(&record).await;
        drop(guard);

        assert!(!step.succeeded);
        let events = logs.events_where("event", EVENT);
        assert_eq!(1, events.len());
        assert_eq!(
            Some(&json!("daily_statistics_record")),
            events[0].get("stage")
        );
        assert_eq!(Some(&json!("postgres")), events[0].get("dependency"));
        assert_eq!(Some(&json!("io")), events[0].get("error_category"));
        assert!(!logs.text().contains("SENTINEL"));
        assert!(!step.report.to_string().contains("SENTINEL"));
    }
}
