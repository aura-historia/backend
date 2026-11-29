use crate::query_error::AdminOverviewQueryError;
use application::{
    error::BoxError,
    operation_context::{
        CredentialAuthorizationError, CredentialCapability, OperationContext, Principal,
    },
    transaction::{Transaction, UnitOfWork},
};
use user_core::role::UserRole;
use user_service::ports::{UserAdminReadError, UserAdminReader, UserAdminReaderFactory};

#[derive(Debug, thiserror::Error)]
pub(crate) enum AdminAuthorizationError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("temporary admin authorization failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid admin authorization read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("internal admin authorization failure")]
    Internal {
        #[source]
        source: BoxError,
    },
}

/// Opens the read transaction of an administrator overview once the caller may read it: the
/// credential must carry `admin-overview:read` before any read, and a user must be an
/// administrator in that transaction. The caller reads and commits.
pub(crate) async fn begin_admin_overview_read<U, A>(
    context: &OperationContext,
    unit_of_work: &U,
    admins: &A,
) -> Result<U::Tx, AdminOverviewQueryError>
where
    U: UnitOfWork,
    A: UserAdminReaderFactory<U::Tx>,
{
    context
        .principal
        .require_credential_capability(CredentialCapability::AdminOverviewRead)
        .map_err(|error| match error {
            CredentialAuthorizationError::AuthenticationRequired(_) => {
                AdminOverviewQueryError::AuthenticatedActorRequired
            }
            CredentialAuthorizationError::InsufficientCapability { .. } => {
                AdminOverviewQueryError::Forbidden
            }
        })?;
    if let Some(actor_id) = context.principal.actor_id() {
        tracing::Span::current().record("actor_id", tracing::field::display(actor_id));
    }

    let mut tx = unit_of_work
        .begin()
        .await
        .map_err(|source| AdminOverviewQueryError::BeginTransaction { source })?;
    authorize_admin(context, &mut tx, admins).await?;
    Ok(tx)
}

async fn authorize_admin<Tx: Transaction, R: UserAdminReaderFactory<Tx>>(
    context: &OperationContext,
    tx: &mut Tx,
    reader: &R,
) -> Result<(), AdminAuthorizationError> {
    match context.principal {
        Principal::Anonymous => Err(AdminAuthorizationError::AuthenticatedActorRequired),
        Principal::Service(_) | Principal::System => Ok(()),
        Principal::User(user_id) | Principal::DelegatedUser { user_id, .. } => {
            match reader.in_transaction(tx).find_admin_actor(user_id).await? {
                Some(actor) if actor.role == UserRole::Admin => Ok(()),
                _ => Err(AdminAuthorizationError::Forbidden),
            }
        }
    }
}

impl From<UserAdminReadError> for AdminAuthorizationError {
    fn from(value: UserAdminReadError) -> Self {
        match value {
            UserAdminReadError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            UserAdminReadError::InvalidReadModel { source } => Self::InvalidReadModel { source },
            UserAdminReadError::Internal { source } => Self::Internal { source },
        }
    }
}
