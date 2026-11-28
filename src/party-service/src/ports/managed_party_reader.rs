use application::error::BoxError;
use party_core::{party_id::PartyId, party_name::PartyName};
use user_core::user_id::UserId;

/// Why a user currently manages a Party's locations. Administrator authority is not a basis:
/// it covers every Party and is never enumerated per user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ManagedPartyAccess {
    PartnershipMember,
    LocationGrant,
}

/// A Party whose locations the user may manage, with every current basis, never empty.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedParty {
    pub party_id: PartyId,
    pub name: PartyName,
    pub access: Vec<ManagedPartyAccess>,
}

/// Keyset position in name (bytewise) and Party ID order.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedPartyPosition {
    pub name: PartyName,
    pub party_id: PartyId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedPartiesPage {
    pub items: Vec<ManagedParty>,
    pub next: Option<ManagedPartyPosition>,
}

#[derive(Debug, thiserror::Error)]
pub enum ManagedPartyReadError {
    #[error("temporary managed-party read failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid managed-party read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ManagedPartyReader: Send {
    /// One statement snapshot of the Parties an unsuspended user manages through active
    /// partnership membership or an explicit location-management grant. `size` is 1 through 100.
    async fn list(
        &mut self,
        user_id: UserId,
        size: u32,
        after: Option<&ManagedPartyPosition>,
    ) -> Result<ManagedPartiesPage, ManagedPartyReadError>;
}

pub trait ManagedPartyReaderFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ManagedPartyReader + 'tx;
}
