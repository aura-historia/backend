//! Hourly expired-data cleanup and recovery maintenance. Every step runs, in a fixed order, even
//! when an earlier one failed; each failure is logged once with safe diagnostic facts and the
//! command fails after the last step, naming every failed step. Each step's runner, failure
//! diagnostics and tests live in its own module.

mod admin_daily_statistics;
mod admin_listing_source_statistics;
mod admin_user_engagement_statistics;
mod expiry_cleanups;
mod listing_geography_recovery;
mod public_catalogue_overview;
mod saved_search_digest_maintenance;
mod saved_search_notification_recovery;
#[cfg(test)]
mod test_support;

use crate::OpsError;
use admin_daily_statistics::run_admin_daily_statistics_record;
use admin_listing_source_statistics::run_admin_listing_source_statistics_refresh;
use admin_overview_postgres::{
    SqlxAdminDailyStatisticsRecorderFactory, SqlxAdminListingSourceStatisticsRefresherFactory,
    SqlxAdminUserEngagementStatisticsRefresherFactory,
};
use admin_overview_service::{
    RecordAdminDailyStatisticsHandler, RefreshAdminListingSourceStatisticsHandler,
    RefreshAdminUserEngagementStatisticsHandler,
};
use admin_user_engagement_statistics::run_admin_user_engagement_statistics_refresh;
use expiry_cleanups::run_expiry_cleanups;
use geo_postgres::SqlxResolutionRepositoryFactory;
use geo_service::resolution::MaintainResolutionsHandler;
use listing_geography_recovery::run_listing_geography_recovery;
use notification_postgres::{
    SqlxExternalEmailOutboxFactory, SqlxNotificationDeliveryIntentRepositoryFactory,
    SqlxNotificationRepositoryFactory, SqlxSavedSearchDigestStoreFactory,
};
use notification_service::{
    initial_external_delivery_plan_reader::InitialExternalDeliveryPlanReaderFactory,
    notification_creation::NotificationCreationCoordinatorFactory,
    saved_search_digest::MaintainSavedSearchDigestsHandler,
};
use oauth_postgres::SqlxExpiredCredentialCleanup;
use oauth_service::use_cases::{
    CleanupExpiredCredentialsAndProviderReceiptsHandler, ExpiryCleanupBatchSize,
    ExpiryCleanupBatchSizeError,
};
use platform_postgres::SqlxUnitOfWork;
use platform_process::Dependency;
use product_listing_postgres::geography::SqlxGeographyProjectionStoreFactory;
use product_listing_postgres::{
    SqlxProductListingContentAssessmentSnapshotReaderFactory,
    SqlxProductListingSearchFilterMatchSourceReaderFactory,
    SqlxPublicCatalogueOverviewRefresherFactory,
};
use product_listing_service::geography::ProjectListingGeographyHandler;
use product_listing_service::use_cases::RefreshPublicCatalogueOverviewHandler;
use public_catalogue_overview::run_public_catalogue_overview_refresh;
use saved_search_digest_maintenance::run_saved_search_digest_maintenance;
use saved_search_notification_recovery::run_saved_search_notification_recovery;
use search_filter_postgres::{
    SqlxPendingSavedSearchNotificationReader, SqlxSearchFilterMatchNotificationSourceReaderFactory,
};
use search_filter_service::use_cases::{
    GenerateSearchFilterMatchNotificationHandler, RecoverSavedSearchNotificationsHandler,
};
use serde_json::{Map, Value, json};
use std::env;
use std::sync::Arc;
use user_postgres::{
    SqlxConsentWorkflowCleanup, SqlxNewsletterConfirmationChallengesRepository,
    SqlxUserTierEntitlementsFactory,
};
use user_service::ports::SystemNewsletterConfirmationClock;
use user_service::use_cases::CleanupConsentWorkflowHandler;

const COMMAND: &str = "backend-cleanup";
pub(crate) const EXPIRY_CLEANUP_BATCH_SIZE_ENV: &str = "EXPIRY_CLEANUP_BATCH_SIZE";
/// The geocoding provider the composition wires behind resolution and geography maintenance.
const GEOCODING_PROVIDER: Option<Dependency> = Some(Dependency::AmazonLocation);

pub(crate) async fn run() -> Result<Value, OpsError> {
    let batch_size =
        cleanup_batch_size_from_env().map_err(|error| OpsError::Config(error.into()))?;
    // The pool's statement timeout bounds every step; the catalogue overview and admin statistics
    // refreshes and record raise it for their own transaction only (`set_config(.., true)`), so their full
    // aggregates are not cut off at the pool's bound.
    let pool = crate::pool().await?;

    let daily_statistics = RecordAdminDailyStatisticsHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxAdminDailyStatisticsRecorderFactory::new(),
    );
    let credentials = CleanupExpiredCredentialsAndProviderReceiptsHandler::new(
        SqlxExpiredCredentialCleanup::new(pool.clone()),
    );
    let consent = CleanupConsentWorkflowHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxNewsletterConfirmationChallengesRepository::new(),
        SqlxExternalEmailOutboxFactory::new(),
        SqlxConsentWorkflowCleanup::new(),
        SystemNewsletterConfirmationClock,
    );
    let resolutions = MaintainResolutionsHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxResolutionRepositoryFactory,
    );
    let geography = ProjectListingGeographyHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxGeographyProjectionStoreFactory,
        SqlxResolutionRepositoryFactory,
    );
    let notifications = RecoverSavedSearchNotificationsHandler::new(
        SqlxPendingSavedSearchNotificationReader::new(pool.clone()),
        Arc::new(GenerateSearchFilterMatchNotificationHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxSearchFilterMatchNotificationSourceReaderFactory,
            SqlxProductListingSearchFilterMatchSourceReaderFactory,
            SqlxUserTierEntitlementsFactory::new(),
            SqlxProductListingContentAssessmentSnapshotReaderFactory,
            NotificationCreationCoordinatorFactory::new(
                SqlxNotificationRepositoryFactory,
                InitialExternalDeliveryPlanReaderFactory,
                SqlxNotificationDeliveryIntentRepositoryFactory,
            ),
            SqlxSavedSearchDigestStoreFactory,
        )),
    );
    let digests = MaintainSavedSearchDigestsHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxSavedSearchDigestStoreFactory,
    );
    let overview = RefreshPublicCatalogueOverviewHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxPublicCatalogueOverviewRefresherFactory::new(),
    );
    let listing_source_statistics = RefreshAdminListingSourceStatisticsHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxAdminListingSourceStatisticsRefresherFactory::new(),
    );
    let user_engagement_statistics = RefreshAdminUserEngagementStatisticsHandler::new(
        SqlxUnitOfWork::new(pool),
        SqlxAdminUserEngagementStatisticsRefresherFactory::new(),
    );

    // First: the day's levels are read when the record runs, so the first run after midnight
    // UTC reads them closest to the day's end. It is due once a day and bounded by indexes.
    let mut steps = vec![run_admin_daily_statistics_record(&daily_statistics).await];
    steps.extend(run_expiry_cleanups(&credentials, &consent, &resolutions, batch_size).await);
    steps.push(run_listing_geography_recovery(&geography).await);
    steps.push(
        run_saved_search_notification_recovery(&notifications, batch_size.get() as usize).await,
    );
    steps.push(run_saved_search_digest_maintenance(&digests, batch_size.get() as usize).await);
    // Last: when due, the full aggregates must not delay bounded maintenance work.
    steps.push(run_public_catalogue_overview_refresh(&overview).await);
    steps.push(run_admin_listing_source_statistics_refresh(&listing_source_statistics).await);
    steps.push(run_admin_user_engagement_statistics_refresh(&user_engagement_statistics).await);
    report(steps)
}

/// The outcome of one maintenance step: its report entry, and whether it failed.
#[derive(Debug)]
struct Step {
    name: &'static str,
    succeeded: bool,
    report: Value,
}

impl Step {
    fn new(name: &'static str, succeeded: bool, report: Value) -> Self {
        Self {
            name,
            succeeded,
            report,
        }
    }

    fn failed(name: &'static str) -> Self {
        Self::new(name, false, json!({"outcome": "failure"}))
    }
}

/// The names of the failed steps. Their causes were logged once by the step itself.
#[derive(Debug, thiserror::Error)]
#[error("maintenance steps failed: {}", .0.join(", "))]
pub(crate) struct StepsFailed(Vec<&'static str>);

/// One entry per step, in run order; fails naming every failed step once all have run.
fn report(steps: Vec<Step>) -> Result<Value, OpsError> {
    let failed: Vec<_> = steps
        .iter()
        .filter(|step| !step.succeeded)
        .map(|step| step.name)
        .collect();
    if !failed.is_empty() {
        return Err(OpsError::failed(COMMAND, StepsFailed(failed)));
    }
    let steps: Map<String, Value> = steps
        .into_iter()
        .map(|step| (step.name.to_owned(), step.report))
        .collect();
    Ok(json!({ "steps": steps }))
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum CleanupConfigError {
    #[error("missing required cleanup configuration {name}")]
    Missing { name: &'static str },
    #[error("invalid cleanup configuration {name}")]
    Invalid { name: &'static str },
}

pub(crate) fn cleanup_batch_size_from_env() -> Result<ExpiryCleanupBatchSize, CleanupConfigError> {
    cleanup_batch_size_from_result(env::var(EXPIRY_CLEANUP_BATCH_SIZE_ENV))
}

fn cleanup_batch_size_from_result(
    value: Result<String, env::VarError>,
) -> Result<ExpiryCleanupBatchSize, CleanupConfigError> {
    let value = match value {
        Ok(value) if !value.trim().is_empty() => value,
        Ok(_) | Err(env::VarError::NotPresent) => {
            return Err(CleanupConfigError::Missing {
                name: EXPIRY_CLEANUP_BATCH_SIZE_ENV,
            });
        }
        Err(env::VarError::NotUnicode(_)) => {
            return Err(CleanupConfigError::Invalid {
                name: EXPIRY_CLEANUP_BATCH_SIZE_ENV,
            });
        }
    };
    let value = value
        .parse::<i32>()
        .map_err(|_| CleanupConfigError::Invalid {
            name: EXPIRY_CLEANUP_BATCH_SIZE_ENV,
        })?;
    ExpiryCleanupBatchSize::try_from(value).map_err(|_: ExpiryCleanupBatchSizeError| {
        CleanupConfigError::Invalid {
            name: EXPIRY_CLEANUP_BATCH_SIZE_ENV,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_report_every_step_and_fail_naming_each_failed_step() {
        let report = report(vec![
            Step::new("first", true, json!({"outcome": "success"})),
            Step::new("second", true, json!({"outcome": "current"})),
        ])
        .expect("every step succeeded");
        assert_eq!(
            json!({"steps": {"first": {"outcome": "success"}, "second": {"outcome": "current"}}}),
            report
        );

        let Err(OpsError::Failed { command, source }) = super::report(vec![
            Step::failed("first"),
            Step::new("second", true, json!({})),
            Step::failed("third"),
        ]) else {
            panic!("a failed step fails the command");
        };
        assert_eq!(COMMAND, command);
        assert_eq!("maintenance steps failed: first, third", source.to_string());
    }

    #[test]
    fn should_fail_closed_for_missing_or_invalid_cleanup_batch_size() {
        for value in [
            Err(env::VarError::NotPresent),
            Ok(String::new()),
            Ok("0".to_owned()),
            Ok("1001".to_owned()),
            Ok("invalid".to_owned()),
        ] {
            assert!(cleanup_batch_size_from_result(value).is_err());
        }
    }

    #[test]
    fn should_accept_a_valid_cleanup_batch_size() {
        assert_eq!(
            cleanup_batch_size_from_result(Ok("100".to_owned())).map(ExpiryCleanupBatchSize::get),
            Ok(100),
        );
    }
}
