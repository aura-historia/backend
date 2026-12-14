use application::{
    error::BoxError,
    operation_context::{
        CredentialAuthorizationError, CredentialCapability, OperationContext, Principal,
    },
};
use user_service::use_cases::queries::check_user_admin::{
    CheckUserAdminError, CheckUserAdminRequest, CheckUserAdminUseCase,
};

/// Why a principal may not administer ListingSources. Each command maps it into its own error.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ListingSourceAdminError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("temporary admin authorization failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("internal admin authorization failure")]
    Internal {
        #[source]
        source: BoxError,
    },
    /// The admin check could not begin or commit its transaction.
    #[error("admin authorization transaction failed")]
    Transaction {
        #[source]
        source: BoxError,
    },
}

/// Requires `capability` from the credential and, for a user, the administrator role. Internal
/// principals administer ListingSources without a role.
pub(crate) async fn authorize_listing_source_admin<A>(
    context: &OperationContext,
    check: &A,
    capability: CredentialCapability,
) -> Result<(), ListingSourceAdminError>
where
    A: CheckUserAdminUseCase,
{
    context
        .principal
        .require_credential_capability(capability)
        .map_err(|error| match error {
            CredentialAuthorizationError::AuthenticationRequired(_) => {
                ListingSourceAdminError::AuthenticatedActorRequired
            }
            CredentialAuthorizationError::InsufficientCapability { .. } => {
                ListingSourceAdminError::Forbidden
            }
        })?;
    match context.principal {
        Principal::Service(_) | Principal::System => Ok(()),
        Principal::Anonymous => Err(ListingSourceAdminError::AuthenticatedActorRequired),
        Principal::User(_) | Principal::DelegatedUser { .. } => check
            .execute(context, CheckUserAdminRequest)
            .await
            .map(|_| ())
            .map_err(ListingSourceAdminError::from),
    }
}

impl From<CheckUserAdminError> for ListingSourceAdminError {
    fn from(error: CheckUserAdminError) -> Self {
        match error {
            CheckUserAdminError::AuthenticatedActorRequired => Self::AuthenticatedActorRequired,
            CheckUserAdminError::Forbidden => Self::Forbidden,
            CheckUserAdminError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            CheckUserAdminError::InvalidReadModel { source }
            | CheckUserAdminError::Internal { source } => Self::Internal { source },
            CheckUserAdminError::BeginTransactionFailed(source)
            | CheckUserAdminError::CommitTransactionFailed(source) => Self::Transaction { source },
        }
    }
}
