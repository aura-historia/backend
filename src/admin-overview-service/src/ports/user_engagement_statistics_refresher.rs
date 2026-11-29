use crate::use_cases::refresh_admin_user_engagement_statistics::AdminUserEngagementStatisticsRefresh;
use application::error::BoxError;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum AdminUserEngagementStatisticsRefreshError {
    #[error("temporary admin user engagement statistics refresh failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin user engagement statistics calculation")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait AdminUserEngagementStatisticsRefresher: Send {
    /// Returns `None` without aggregating while the stored calculation is younger than
    /// `max_age` by the database clock, also when a concurrent refresh just stored one.
    /// Otherwise replaces the stored calculation with one taken at a single database timestamp.
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<
        Option<AdminUserEngagementStatisticsRefresh>,
        AdminUserEngagementStatisticsRefreshError,
    >;
}

pub trait AdminUserEngagementStatisticsRefresherFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl AdminUserEngagementStatisticsRefresher + 'tx;
}
