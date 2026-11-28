//! The caller's own Party-location management context: which Parties they may manage and why.
//! It is navigation context only; the protected location operations stay authoritative.
use crate::ports::managed_party_reader::{
    ManagedParty, ManagedPartyPosition, ManagedPartyReadError, ManagedPartyReader,
    ManagedPartyReaderFactory,
};
use application::{
    error::BoxError,
    operation_context::{
        CredentialAuthorizationError, CredentialCapability, OperationContext, Principal,
    },
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use user_core::user_id::UserId;

/// A page position bound to the user it was issued to.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedPartiesContinuation {
    pub user_id: UserId,
    pub position: ManagedPartyPosition,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListManagedPartiesRequest {
    pub size: u32,
    pub after: Option<ManagedPartiesContinuation>,
}

impl Default for ListManagedPartiesRequest {
    fn default() -> Self {
        Self {
            size: 50,
            after: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListManagedPartiesResult {
    pub items: Vec<ManagedParty>,
    pub next: Option<ManagedPartiesContinuation>,
}

#[derive(Debug, thiserror::Error)]
pub enum ListManagedPartiesError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("operation not permitted")]
    Forbidden,
    #[error("size must be between 1 and 100")]
    InvalidPageSize,
    #[error("continuation belongs to another actor")]
    CursorScopeMismatch,
    #[error("temporary managed-party failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid managed-party read model")]
    InvalidReadModel {
        #[source]
        source: BoxError,
    },
    #[error("managed-party transaction failed")]
    Transaction(
        #[from]
        #[source]
        TransactionError,
    ),
}

impl From<ManagedPartyReadError> for ListManagedPartiesError {
    fn from(error: ManagedPartyReadError) -> Self {
        match error {
            ManagedPartyReadError::TemporarilyUnavailable { source } => {
                Self::TemporarilyUnavailable { source }
            }
            ManagedPartyReadError::InvalidReadModel { source } => Self::InvalidReadModel { source },
        }
    }
}

#[async_trait::async_trait]
pub trait ListManagedPartiesUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        request: ListManagedPartiesRequest,
    ) -> Result<ListManagedPartiesResult, ListManagedPartiesError>;
}

pub struct ListManagedPartiesHandler<U, R> {
    uow: U,
    reader: R,
}

impl<U, R> ListManagedPartiesHandler<U, R> {
    pub fn new(uow: U, reader: R) -> Self {
        Self { uow, reader }
    }
}

/// The user acting for themselves; delegated credentials need `parties:read`.
fn acting_user(context: &OperationContext) -> Result<UserId, ListManagedPartiesError> {
    context
        .require_credential_capability(CredentialCapability::PartiesRead)
        .map_err(|error| match error {
            CredentialAuthorizationError::AuthenticationRequired(_) => {
                ListManagedPartiesError::AuthenticatedActorRequired
            }
            CredentialAuthorizationError::InsufficientCapability { .. } => {
                ListManagedPartiesError::Forbidden
            }
        })?;
    match context.principal {
        Principal::User(id) | Principal::DelegatedUser { user_id: id, .. } => Ok(id),
        Principal::Anonymous => Err(ListManagedPartiesError::AuthenticatedActorRequired),
        Principal::Service(_) | Principal::System => Err(ListManagedPartiesError::Forbidden),
    }
}

#[async_trait::async_trait]
impl<U, R> ListManagedPartiesUseCase for ListManagedPartiesHandler<U, R>
where
    U: UnitOfWork,
    R: ManagedPartyReaderFactory<U::Tx>,
{
    #[tracing::instrument(name = "list_managed_parties", skip_all, fields(
        principal_type = context.principal.kind(),
        actor_id = %context.principal.label(),
        request_id = %context.request_id,
        correlation_id = %context.correlation_id,
    ))]
    async fn execute(
        &self,
        context: &OperationContext,
        request: ListManagedPartiesRequest,
    ) -> Result<ListManagedPartiesResult, ListManagedPartiesError> {
        let user_id = acting_user(context)?;
        if !(1..=100).contains(&request.size) {
            return Err(ListManagedPartiesError::InvalidPageSize);
        }
        if request
            .after
            .as_ref()
            .is_some_and(|after| after.user_id != user_id)
        {
            return Err(ListManagedPartiesError::CursorScopeMismatch);
        }
        let mut tx = self.uow.begin().await?;
        let page = self
            .reader
            .in_transaction(&mut tx)
            .list(
                user_id,
                request.size,
                request.after.as_ref().map(|after| &after.position),
            )
            .await?;
        tx.commit().await?;
        Ok(ListManagedPartiesResult {
            items: page.items,
            next: page
                .next
                .map(|position| ManagedPartiesContinuation { user_id, position }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::managed_party_reader::{ManagedPartiesPage, ManagedPartyAccess};
    use application::operation_context::{CorrelationId, RequestId};
    use party_core::{party_id::PartyId, party_name::PartyName};
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };

    type Read = (UserId, u32, Option<ManagedPartyPosition>);

    #[derive(Clone, Default)]
    struct Storage {
        reads: Arc<Mutex<Vec<Read>>>,
    }
    struct Tx;
    #[async_trait::async_trait]
    impl Transaction for Tx {
        async fn commit(self) -> Result<(), TransactionError> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl UnitOfWork for Storage {
        type Tx = Tx;
        async fn begin(&self) -> Result<Tx, TransactionError> {
            Ok(Tx)
        }
    }
    impl ManagedPartyReaderFactory<Tx> for Storage {
        fn in_transaction<'tx>(&'tx self, _: &'tx mut Tx) -> impl ManagedPartyReader + 'tx {
            self.clone()
        }
    }
    #[async_trait::async_trait]
    impl ManagedPartyReader for Storage {
        async fn list(
            &mut self,
            user_id: UserId,
            size: u32,
            after: Option<&ManagedPartyPosition>,
        ) -> Result<ManagedPartiesPage, ManagedPartyReadError> {
            self.reads
                .lock()
                .unwrap()
                .push((user_id, size, after.cloned()));
            Ok(ManagedPartiesPage {
                items: vec![ManagedParty {
                    party_id: PartyId::new(),
                    name: PartyName::try_from("Antiques and More").unwrap(),
                    access: vec![ManagedPartyAccess::LocationGrant],
                }],
                next: Some(position()),
            })
        }
    }

    fn position() -> ManagedPartyPosition {
        ManagedPartyPosition {
            name: PartyName::try_from("Antiques and More").unwrap(),
            party_id: PartyId::new(),
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn delegated(
        user_id: UserId,
        capabilities: BTreeSet<CredentialCapability>,
    ) -> OperationContext {
        context(Principal::DelegatedUser {
            user_id,
            capabilities,
        })
    }

    fn handler() -> ListManagedPartiesHandler<Storage, Storage> {
        let storage = Storage::default();
        ListManagedPartiesHandler::new(storage.clone(), storage)
    }

    fn reads(handler: &ListManagedPartiesHandler<Storage, Storage>) -> Vec<Read> {
        handler.reader.reads.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn should_read_only_the_callers_parties_and_bind_continuations_to_them() {
        let user = UserId::new();
        let handler = handler();
        let context = delegated(user, BTreeSet::from([CredentialCapability::PartiesRead]));
        let first = handler.execute(&context, Default::default()).await.unwrap();
        let after = first.next.unwrap();
        assert_eq!(user, after.user_id);
        handler
            .execute(
                &context,
                ListManagedPartiesRequest {
                    size: 2,
                    after: Some(after.clone()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            vec![(user, 50, None), (user, 2, Some(after.position))],
            reads(&handler)
        );
    }

    #[tokio::test]
    async fn should_reject_without_reading_when_scope_size_cursor_or_principal_is_invalid() {
        let user = UserId::new();
        let handler = handler();
        let foreign = ManagedPartiesContinuation {
            user_id: UserId::new(),
            position: position(),
        };
        let cases = [
            (
                context(Principal::Anonymous),
                ListManagedPartiesRequest::default(),
            ),
            (
                context(Principal::System),
                ListManagedPartiesRequest::default(),
            ),
            (
                context(Principal::Service("service".into())),
                ListManagedPartiesRequest::default(),
            ),
            (
                delegated(user, BTreeSet::from([CredentialCapability::PartiesWrite])),
                ListManagedPartiesRequest::default(),
            ),
            (
                context(Principal::User(user)),
                ListManagedPartiesRequest {
                    size: 0,
                    after: None,
                },
            ),
            (
                context(Principal::User(user)),
                ListManagedPartiesRequest {
                    size: 101,
                    after: None,
                },
            ),
            (
                context(Principal::User(user)),
                ListManagedPartiesRequest {
                    size: 50,
                    after: Some(foreign),
                },
            ),
        ];
        let mut outcomes = Vec::new();
        for (context, request) in cases {
            outcomes.push(match handler.execute(&context, request).await {
                Err(ListManagedPartiesError::AuthenticatedActorRequired) => "unauthenticated",
                Err(ListManagedPartiesError::Forbidden) => "forbidden",
                Err(ListManagedPartiesError::InvalidPageSize) => "size",
                Err(ListManagedPartiesError::CursorScopeMismatch) => "cursor",
                other => panic!("unexpected outcome {other:?}"),
            });
        }
        assert_eq!(
            vec![
                "unauthenticated",
                "forbidden",
                "forbidden",
                "forbidden",
                "size",
                "size",
                "cursor"
            ],
            outcomes
        );
        assert!(reads(&handler).is_empty());
    }
}
