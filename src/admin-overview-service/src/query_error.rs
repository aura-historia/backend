use crate::{admin_authorization::AdminAuthorizationError, ports::AdminOverviewReadError};
use application::{error::BoxError, transaction::TransactionError};

/// Failure of an administrator overview query. Every overview shares the same authorization
/// and transaction flow, so its failures map to one transport contract.
#[derive(Debug, thiserror::Error)]
pub enum AdminOverviewQueryError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("temporary admin authorization failure")]
    AdminAuthorizationTemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin authorization read model")]
    AdminAuthorizationInvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("internal admin authorization failure")]
    AdminAuthorizationInternal {
        #[source]
        source: BoxError,
    },
    #[error("temporary admin overview reader failure")]
    ReaderTemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin overview reader model")]
    ReaderInvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("internal admin overview reader failure")]
    ReaderInternal {
        #[source]
        source: BoxError,
    },
    #[error("failed to begin admin overview transaction")]
    BeginTransaction {
        #[source]
        source: TransactionError,
    },
    #[error("failed to commit admin overview transaction")]
    CommitTransaction {
        #[source]
        source: TransactionError,
    },
}

impl From<AdminAuthorizationError> for AdminOverviewQueryError {
    fn from(value: AdminAuthorizationError) -> Self {
        match value {
            AdminAuthorizationError::AuthenticatedActorRequired => Self::AuthenticatedActorRequired,
            AdminAuthorizationError::Forbidden => Self::Forbidden,
            AdminAuthorizationError::TemporarilyUnavailable { source } => {
                Self::AdminAuthorizationTemporarilyUnavailable { source }
            }
            AdminAuthorizationError::InvalidReadModel { source } => {
                Self::AdminAuthorizationInvalidReadModel { source }
            }
            AdminAuthorizationError::Internal { source } => {
                Self::AdminAuthorizationInternal { source }
            }
        }
    }
}

impl From<AdminOverviewReadError> for AdminOverviewQueryError {
    fn from(value: AdminOverviewReadError) -> Self {
        match value {
            AdminOverviewReadError::TemporarilyUnavailable { source } => {
                Self::ReaderTemporarilyUnavailable { source }
            }
            AdminOverviewReadError::InvalidReadModel { source } => {
                Self::ReaderInvalidReadModel { source }
            }
            AdminOverviewReadError::Internal { source } => Self::ReaderInternal { source },
        }
    }
}
