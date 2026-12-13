use super::ListingSourceStorageVersion;
use application::error::BoxError;
use listing_source_core::{
    ListingIngestionMethod, ListingSourceId, ListingSourceLifecycle, ListingSourceName,
    ListingSourceSlugId, ListingSourceType, ListingSourceWithdrawal, PlatformTechnology,
};
use partnership_core::partnership_id::PartnershipId;
use party_core::{party_id::PartyId, party_name::PartyName, party_slug_id::PartySlugId};
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq)]
pub struct ListingSourceDetails {
    pub listing_source_id: ListingSourceId,
    pub slug_id: ListingSourceSlugId,
    pub name: ListingSourceName,
    pub listing_source_type: ListingSourceType,
    pub operator_party_id: PartyId,
    pub operator_slug_id: PartySlugId,
    pub operator_name: PartyName,
    /// The operator Party's active Partnership; present exactly when the operator is a partner.
    pub operator_partnership_id: Option<PartnershipId>,
    pub platform_technology: Option<PlatformTechnology>,
    pub ingestion_methods: std::collections::HashSet<ListingIngestionMethod>,
    pub url: Option<url::Url>,
    pub image: Option<url::Url>,
    /// Present exactly while the source is withdrawn.
    pub withdrawal: Option<ListingSourceWithdrawal>,
    /// The job of the source's latest lifecycle change, absent before its first withdrawal.
    pub listing_job: Option<ListingSourceListingJobView>,
    /// The version lifecycle commands expect.
    pub version: ListingSourceStorageVersion,
    pub created: OffsetDateTime,
    pub updated: OffsetDateTime,
}

impl ListingSourceDetails {
    pub fn lifecycle(&self) -> ListingSourceLifecycle {
        if self.withdrawal.is_some() {
            ListingSourceLifecycle::Withdrawn
        } else {
            ListingSourceLifecycle::Active
        }
    }
}

/// How far the job that brings the source's listings in line with its lifecycle has come: a
/// withdrawn source's job withdraws listings, an active source's job restores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingSourceListingJobView {
    pub scheduled: OffsetDateTime,
    /// The listings the job visits, known once its first batch ran.
    pub total: Option<u64>,
    /// The listings visited so far.
    pub processed: u64,
    /// The visited listings the job withdrew or restored.
    pub changed: u64,
    /// Batches that failed in a row; the job repeats them later.
    pub failed_attempts: u32,
    pub completed: Option<OffsetDateTime>,
}

#[derive(Debug, thiserror::Error)]
pub enum ListingSourceReadError {
    #[error("temporary listing source read failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid listing source read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ListingSourceDetailsReader: Send + Sync {
    async fn find_details_by_id(
        &self,
        id: ListingSourceId,
    ) -> Result<Option<ListingSourceDetails>, ListingSourceReadError>;
    async fn find_details_by_slug(
        &self,
        slug: &ListingSourceSlugId,
    ) -> Result<Option<ListingSourceDetails>, ListingSourceReadError>;
}
