use application::error::BoxError;
use geo::CountryCode;
use listing_source_core::ListingSourceCoverageEstimate;

use crate::use_cases::coverage_estimates::ListingSourceCoverageEstimateDetails;

#[derive(Debug, thiserror::Error)]
pub enum CoverageEstimatePersistenceError {
    #[error("temporary coverage estimate persistence failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted coverage estimate")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ListingSourceCoverageEstimateRepository: Send {
    /// Locks the country's estimate until the transaction ends.
    async fn find_for_update(
        &mut self,
        country: CountryCode,
    ) -> Result<Option<ListingSourceCoverageEstimate>, CoverageEstimatePersistenceError>;

    /// Inserts the country's estimate or replaces it whole. It is stamped with the time of
    /// this change when it is new or an estimated value changed; a change of the note alone
    /// keeps the stamp.
    async fn replace(
        &mut self,
        estimate: &ListingSourceCoverageEstimate,
    ) -> Result<ListingSourceCoverageEstimateDetails, CoverageEstimatePersistenceError>;

    /// Deletes the country's estimate; `false` when it had none.
    async fn remove(
        &mut self,
        country: CountryCode,
    ) -> Result<bool, CoverageEstimatePersistenceError>;
}

pub trait ListingSourceCoverageEstimateRepositoryFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl ListingSourceCoverageEstimateRepository + 'tx;
}

#[async_trait::async_trait]
pub trait ListingSourceCoverageEstimateReader: Send {
    /// Every country's estimate, notes included, ordered by country code.
    async fn list_estimates(
        &mut self,
    ) -> Result<Vec<ListingSourceCoverageEstimateDetails>, CoverageEstimatePersistenceError>;
}

pub trait ListingSourceCoverageEstimateReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl ListingSourceCoverageEstimateReader + 'tx;
}
