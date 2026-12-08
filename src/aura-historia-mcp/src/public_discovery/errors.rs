use crate::OperationError;
use listing_source_service::use_cases::queries::{
    get_public_listing_source_by_slug::GetPublicListingSourceBySlugError,
    get_public_listing_source_coverage::GetPublicListingSourceCoverageError,
    search_public_listing_sources::SearchPublicListingSourcesError,
};
use product_listing_service::use_cases::GetPublicCatalogueOverviewError;

pub(super) fn search(error: SearchPublicListingSourcesError) -> OperationError {
    match error {
        error @ (SearchPublicListingSourcesError::TemporarilyUnavailable { .. }
        | SearchPublicListingSourcesError::BeginTransaction { .. }
        | SearchPublicListingSourcesError::CommitTransaction { .. }) => {
            OperationError::Unavailable(Box::new(error))
        }
        error @ (SearchPublicListingSourcesError::InvalidReadModel { .. }
        | SearchPublicListingSourcesError::Internal { .. }) => {
            OperationError::Internal(Box::new(error))
        }
    }
}

pub(super) fn detail(error: GetPublicListingSourceBySlugError) -> OperationError {
    match error {
        GetPublicListingSourceBySlugError::NotFound => {
            OperationError::NotFound("Listing source not found: check the listingSourceSlugId.")
        }
        error @ (GetPublicListingSourceBySlugError::TemporarilyUnavailable { .. }
        | GetPublicListingSourceBySlugError::BeginTransaction { .. }
        | GetPublicListingSourceBySlugError::CommitTransaction { .. }) => {
            OperationError::Unavailable(Box::new(error))
        }
        error @ (GetPublicListingSourceBySlugError::InvalidReadModel { .. }
        | GetPublicListingSourceBySlugError::Internal { .. }) => {
            OperationError::Internal(Box::new(error))
        }
    }
}

pub(super) fn coverage(error: GetPublicListingSourceCoverageError) -> OperationError {
    match error {
        error @ (GetPublicListingSourceCoverageError::TemporarilyUnavailable { .. }
        | GetPublicListingSourceCoverageError::BeginTransaction { .. }
        | GetPublicListingSourceCoverageError::CommitTransaction { .. }) => {
            OperationError::Unavailable(Box::new(error))
        }
        error @ GetPublicListingSourceCoverageError::InvalidReadModel { .. } => {
            OperationError::Internal(Box::new(error))
        }
    }
}

pub(super) fn overview(error: GetPublicCatalogueOverviewError) -> OperationError {
    match error {
        error @ (GetPublicCatalogueOverviewError::NotYetCalculated
        | GetPublicCatalogueOverviewError::ReaderTemporarilyUnavailable { .. }
        | GetPublicCatalogueOverviewError::BeginTransaction { .. }
        | GetPublicCatalogueOverviewError::CommitTransaction { .. }) => {
            OperationError::Unavailable(Box::new(error))
        }
        error @ GetPublicCatalogueOverviewError::ReaderInvalidReadModel { .. } => {
            OperationError::Internal(Box::new(error))
        }
    }
}
