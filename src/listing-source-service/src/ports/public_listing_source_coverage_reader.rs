use application::error::BoxError;

use crate::use_cases::queries::get_public_listing_source_coverage::PublicListingSourceCoverage;

#[derive(Debug, thiserror::Error)]
pub enum PublicListingSourceCoverageReadError {
    #[error("temporary public listing source coverage read failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid public listing source coverage read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait PublicListingSourceCoverageReader: Send {
    /// Counts every monitored source, located like the public search locates it, and reads every
    /// country's estimate without its note, at one database timestamp.
    async fn read_coverage(
        &mut self,
    ) -> Result<PublicListingSourceCoverage, PublicListingSourceCoverageReadError>;
}

pub trait PublicListingSourceCoverageReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl PublicListingSourceCoverageReader + 'tx;
}
