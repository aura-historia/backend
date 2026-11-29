use crate::use_cases::refresh_admin_listing_source_statistics::AdminListingSourceStatisticsRefresh;
use application::error::BoxError;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum AdminListingSourceStatisticsRefreshError {
    #[error("temporary admin listing source statistics refresh failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin listing source statistics calculation")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait AdminListingSourceStatisticsRefresher: Send {
    /// Returns `None` without aggregating while the stored calculation is younger than
    /// `max_age` by the database clock, also when a concurrent refresh just stored one.
    /// Otherwise replaces the stored calculation with one taken at a single database timestamp.
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<Option<AdminListingSourceStatisticsRefresh>, AdminListingSourceStatisticsRefreshError>;
}

pub trait AdminListingSourceStatisticsRefresherFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl AdminListingSourceStatisticsRefresher + 'tx;
}
