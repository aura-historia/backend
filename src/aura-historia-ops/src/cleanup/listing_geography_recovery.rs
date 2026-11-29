//! The maintenance step that projects one unscoped page of listing geography work, so geography
//! does not depend on wake-up delivery alone.

use super::{GEOCODING_PROVIDER, Step};
use platform_process::FailureDiagnostic;
use product_listing_service::geography::ProjectListingGeographyUseCase;
use serde_json::json;

const NAME: &str = "listingGeographyRecovery";
/// Listings one run projects through unscoped geography recovery.
const LISTING_GEOGRAPHY_RECOVERY_LIMIT: u16 = 100;

pub(super) async fn run_listing_geography_recovery(
    recovery: &dyn ProjectListingGeographyUseCase,
) -> Step {
    match recovery
        .execute(None, LISTING_GEOGRAPHY_RECOVERY_LIMIT)
        .await
    {
        Ok(projected) => Step::new(
            NAME,
            true,
            json!({"outcome": "success", "projected": projected}),
        ),
        Err(error) => {
            let failure = FailureDiagnostic::from_kind(
                error.failure_stage(),
                error.failure_kind(),
                GEOCODING_PROVIDER,
                &error,
            );
            tracing::warn!(
                event = "backend_cleanup.listing_geography.failed",
                stage = failure.stage(),
                dependency = failure.dependency(),
                error_category = failure.category(),
                sqlstate = failure.sqlstate(),
            );
            Step::failed(NAME)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::test_support::{SENTINEL, failure_diagnostic};
    use application::{error::box_error, transaction::TransactionError};
    use product_listing_service::geography::{GeographyError, GeographyWorkId};
    use test_api::CapturedLogs;

    struct FailingGeographyRecovery;

    #[async_trait::async_trait]
    impl ProjectListingGeographyUseCase for FailingGeographyRecovery {
        async fn execute(
            &self,
            work: Option<GeographyWorkId>,
            _limit: u16,
        ) -> Result<u32, GeographyError> {
            assert!(work.is_none());
            Err(GeographyError::Transaction(TransactionError::CommitFailed(
                box_error(sqlx::Error::Io(std::io::Error::other(SENTINEL))),
            )))
        }
    }

    #[tokio::test]
    async fn should_record_and_return_a_failed_listing_geography_recovery() {
        let (logs, guard) = CapturedLogs::start();

        let step = run_listing_geography_recovery(&FailingGeographyRecovery).await;
        drop(guard);

        assert!(!step.succeeded);
        assert_eq!(
            json!({"stage": "geography_transaction", "dependency": "postgres",
                "error_category": "io"}),
            failure_diagnostic(&logs, "backend_cleanup.listing_geography.failed")
        );
        assert!(!logs.text().contains("SENTINEL"));
    }
}
