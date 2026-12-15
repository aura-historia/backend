use super::{
    product_listing_management::{Action, ProductListingManagementMutation},
    update_product_listing::UpdateProductListingCommand,
};
use crate::{
    ports::{
        ListingSourceLifecycleGuardFactory, ProductListingEventAppenderFactory,
        ProductListingRepositoryFactory, ProductListingStorageVersion,
    },
    use_cases::admin_product_listing_error::{AdminProductListingError, authorize_admin},
};
use application::{
    operation_context::{CredentialCapability, OperationContext, Principal},
    transaction::UnitOfWork,
};
use auction_service::ports::AuctionReferenceValidatorFactory;
use domain_primitives::change_outcome::ChangeOutcome;
use product_listing_core::{
    listing_takedown::{ListingTakedown, ListingTakedownReason},
    product_listing_id::ProductListingId,
};
use time::OffsetDateTime;
use user_core::user_id::UserId;
use user_service::use_cases::queries::check_user_admin::CheckUserAdminUseCase;

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateAdminProductListingCommand {
    pub product_listing_id: ProductListingId,
    pub expected_version: ProductListingStorageVersion,
    pub patch: UpdateProductListingCommand,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdminProductListingLifecycleCommand {
    pub product_listing_id: ProductListingId,
    pub expected_version: ProductListingStorageVersion,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdminProductListingMutationResult {
    pub product_listing_id: ProductListingId,
    pub expected_version: ProductListingStorageVersion,
    pub outcome: ChangeOutcome,
}

#[async_trait::async_trait]
pub trait UpdateAdminProductListingUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: UpdateAdminProductListingCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError>;
}
#[async_trait::async_trait]
pub trait WithdrawAdminProductListingUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError>;
}
#[async_trait::async_trait]
pub trait RestoreAdminProductListingUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError>;
}
/// Takes a listing down with reason `ADMIN`: it is withdrawn, and neither ingestion nor an
/// explicit restore brings it back before the takedown is lifted. A content notice decision takes
/// a listing down through [`take_down_product_listing`] in its own transaction.
///
/// [`take_down_product_listing`]: super::product_listing_takedown::take_down_product_listing
#[async_trait::async_trait]
pub trait TakeDownAdminProductListingUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError>;
}
/// Removes a listing's takedown and restores it like an explicit restore.
#[async_trait::async_trait]
pub trait LiftAdminProductListingTakedownUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError>;
}

pub struct AdminProductListingMutationHandler<U, R, E, A, V, G> {
    mutation: ProductListingManagementMutation<U, R, E, V, G>,
    check_user_admin: A,
}
impl<U, R, E, A, V, G> AdminProductListingMutationHandler<U, R, E, A, V, G> {
    pub fn new(
        unit_of_work: U,
        products: R,
        events: E,
        check_user_admin: A,
        auction_references: V,
        sources: G,
    ) -> Self {
        Self {
            mutation: ProductListingManagementMutation::new(
                unit_of_work,
                products,
                events,
                auction_references,
                sources,
            ),
            check_user_admin,
        }
    }
}

impl<U, R, E, A, V, G> AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    #[tracing::instrument(name = "mutate_admin_product_listing", skip_all, fields(product_listing_id = %id, expected_version = %expected_version, principal_type = context.principal.kind(), request_id = %context.request_id, correlation_id = %context.correlation_id))]
    async fn mutate(
        &self,
        context: &OperationContext,
        id: ProductListingId,
        expected_version: ProductListingStorageVersion,
        action: Action,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        authorize_admin(
            context,
            &self.check_user_admin,
            CredentialCapability::ProductListingsWrite,
        )
        .await?;
        self.mutation
            .mutate(
                context,
                id,
                expected_version,
                action,
                None,
                "admin.product_listing.mutated",
            )
            .await
    }
}

#[async_trait::async_trait]
impl<U, R, E, A, V, G> UpdateAdminProductListingUseCase
    for AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    async fn execute(
        &self,
        context: &OperationContext,
        command: UpdateAdminProductListingCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        self.mutate(
            context,
            command.product_listing_id,
            command.expected_version,
            Action::Update(Box::new(command.patch)),
        )
        .await
    }
}
#[async_trait::async_trait]
impl<U, R, E, A, V, G> WithdrawAdminProductListingUseCase
    for AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        self.mutate(
            context,
            command.product_listing_id,
            command.expected_version,
            Action::Withdraw,
        )
        .await
    }
}
#[async_trait::async_trait]
impl<U, R, E, A, V, G> RestoreAdminProductListingUseCase
    for AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        self.mutate(
            context,
            command.product_listing_id,
            command.expected_version,
            Action::Restore,
        )
        .await
    }
}
#[async_trait::async_trait]
impl<U, R, E, A, V, G> TakeDownAdminProductListingUseCase
    for AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        let taken_down_by = deciding_admin(&context.principal)?;
        self.mutate(
            context,
            command.product_listing_id,
            command.expected_version,
            Action::TakeDown(ListingTakedown {
                reason: ListingTakedownReason::Admin,
                taken_down_at: OffsetDateTime::now_utc(),
                taken_down_by,
            }),
        )
        .await
    }
}
#[async_trait::async_trait]
impl<U, R, E, A, V, G> LiftAdminProductListingTakedownUseCase
    for AdminProductListingMutationHandler<U, R, E, A, V, G>
where
    U: UnitOfWork,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    A: CheckUserAdminUseCase,
    V: AuctionReferenceValidatorFactory<U::Tx>,
    G: ListingSourceLifecycleGuardFactory<U::Tx>,
{
    async fn execute(
        &self,
        context: &OperationContext,
        command: AdminProductListingLifecycleCommand,
    ) -> Result<AdminProductListingMutationResult, AdminProductListingError> {
        deciding_admin(&context.principal)?;
        self.mutate(
            context,
            command.product_listing_id,
            command.expected_version,
            Action::LiftTakedown,
        )
        .await
    }
}

/// A takedown and its lifting are an administrator's decision: services and the system have no
/// administrator to record and are refused.
fn deciding_admin(principal: &Principal) -> Result<UserId, AdminProductListingError> {
    match principal {
        Principal::User(user_id) | Principal::DelegatedUser { user_id, .. } => Ok(*user_id),
        Principal::Service(_) | Principal::System => Err(AdminProductListingError::Forbidden),
        Principal::Anonymous => Err(AdminProductListingError::AuthenticatedActorRequired),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn should_record_only_a_user_as_the_admin_deciding_a_takedown() {
        let user = UserId::new();

        assert!(matches!(deciding_admin(&Principal::User(user)), Ok(id) if id == user));
        assert!(matches!(
            deciding_admin(&Principal::DelegatedUser {
                user_id: user,
                capabilities: BTreeSet::from([CredentialCapability::ProductListingsWrite]),
            }),
            Ok(id) if id == user
        ));
        for principal in [Principal::Service("svc".to_owned()), Principal::System] {
            assert!(matches!(
                deciding_admin(&principal),
                Err(AdminProductListingError::Forbidden)
            ));
        }
        assert!(matches!(
            deciding_admin(&Principal::Anonymous),
            Err(AdminProductListingError::AuthenticatedActorRequired)
        ));
    }
}
