use application::error::BoxError;
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
use party_core::party_id::PartyId;
use user_core::user_id::UserId;

#[derive(Debug, Clone, PartialEq)]
pub struct AdministeredListingSource {
    pub listing_source_id: ListingSourceId,
    pub slug_id: ListingSourceSlugId,
    pub name: ListingSourceName,
    /// Context for choosing the operator's sites; never an authorization decision.
    pub operator_party_id: PartyId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdministeredListingSourcePosition {
    pub name: ListingSourceName,
    pub listing_source_id: ListingSourceId,
}
#[derive(Debug, Clone, PartialEq)]
pub struct AdministeredListingSourcePage {
    pub items: Vec<AdministeredListingSource>,
    pub next: Option<AdministeredListingSourcePosition>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceAuthorizationError {
    #[error("temporary listing source authorization failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid listing source authorization data")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("internal listing source authorization failure")]
    Internal {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ListingSourceAuthorization: Send + Sync {
    /// Whether the user may write the source as a partner: through an active Partnership of its
    /// operator and while the source is not withdrawn.
    async fn can_write_source(
        &self,
        user_id: UserId,
        listing_source_id: ListingSourceId,
    ) -> Result<bool, SourceAuthorizationError>;
    /// Whether the user may read the source's listings as a partner: through an active
    /// Partnership of its operator, also while the source is withdrawn.
    async fn can_read_source(
        &self,
        user_id: UserId,
        listing_source_id: ListingSourceId,
    ) -> Result<bool, SourceAuthorizationError>;
    async fn list_sources_user_administers(
        &self,
        user_id: UserId,
        size: u32,
        after: Option<&AdministeredListingSourcePosition>,
    ) -> Result<AdministeredListingSourcePage, SourceAuthorizationError>;
}
