//! Fakes shared by the admin overview use case tests.

use application::{
    error::static_error,
    operation_context::{CorrelationId, OperationContext, Principal, RequestId},
    transaction::{Transaction, TransactionError, UnitOfWork},
};
use std::sync::{Arc, Mutex, MutexGuard};
use user_core::{role::UserRole, user_id::UserId};
use user_service::ports::{
    UserAdminActorView, UserAdminReadError, UserAdminReader, UserAdminReaderFactory,
};

/// What a use case did with its transaction, the admin check and its overview reader.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) begins: usize,
    pub(crate) commits: usize,
    pub(crate) admin_bindings: usize,
    pub(crate) admin_reads: usize,
    pub(crate) reader_bindings: usize,
    pub(crate) reads: usize,
}

pub(crate) type SharedState = Arc<Mutex<State>>;

#[derive(Clone)]
pub(crate) struct FakeUnitOfWork {
    pub(crate) state: SharedState,
    pub(crate) begin_fails: bool,
    pub(crate) commit_fails: bool,
}

impl FakeUnitOfWork {
    pub(crate) fn new(state: &SharedState) -> Self {
        Self {
            state: Arc::clone(state),
            begin_fails: false,
            commit_fails: false,
        }
    }
}

pub(crate) struct FakeTransaction {
    state: SharedState,
    commit_fails: bool,
}

#[async_trait::async_trait]
impl Transaction for FakeTransaction {
    async fn commit(self) -> Result<(), TransactionError> {
        if self.commit_fails {
            return Err(TransactionError::CommitFailed(static_error(
                "test transaction failure",
            )));
        }
        lock(&self.state).commits += 1;
        Ok(())
    }
}

#[async_trait::async_trait]
impl UnitOfWork for FakeUnitOfWork {
    type Tx = FakeTransaction;

    async fn begin(&self) -> Result<Self::Tx, TransactionError> {
        if self.begin_fails {
            return Err(TransactionError::BeginFailed(static_error(
                "test transaction failure",
            )));
        }
        lock(&self.state).begins += 1;
        Ok(FakeTransaction {
            state: Arc::clone(&self.state),
            commit_fails: self.commit_fails,
        })
    }
}

#[derive(Clone)]
pub(crate) struct FakeAdminReaderFactory {
    pub(crate) state: SharedState,
    pub(crate) actor: Option<UserAdminActorView>,
}

struct FakeAdminReader {
    state: SharedState,
    actor: Option<UserAdminActorView>,
}

impl UserAdminReaderFactory<FakeTransaction> for FakeAdminReaderFactory {
    fn in_transaction<'tx>(&'tx self, _tx: &'tx mut FakeTransaction) -> impl UserAdminReader + 'tx {
        lock(&self.state).admin_bindings += 1;
        FakeAdminReader {
            state: Arc::clone(&self.state),
            actor: self.actor.clone(),
        }
    }
}

#[async_trait::async_trait]
impl UserAdminReader for FakeAdminReader {
    async fn find_admin_actor(
        &mut self,
        _user_id: UserId,
    ) -> Result<Option<UserAdminActorView>, UserAdminReadError> {
        lock(&self.state).admin_reads += 1;
        Ok(self.actor.clone())
    }
}

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    match value.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) fn context(principal: Principal) -> OperationContext {
    OperationContext {
        principal,
        request_id: RequestId::new("request"),
        correlation_id: CorrelationId::new("correlation"),
    }
}

pub(crate) fn admin_actor() -> UserAdminActorView {
    UserAdminActorView {
        user_id: UserId::new(),
        role: UserRole::Admin,
    }
}
