pub(crate) mod authorization;
pub mod commands;
pub mod queries;

pub use crate::ports::UserDetailsView;
pub use commands::apply_loops_preference_event::{
    ApplyLoopsPreferenceEventCommand, ApplyLoopsPreferenceEventError,
    ApplyLoopsPreferenceEventHandler, ApplyLoopsPreferenceEventOutcome,
    ApplyLoopsPreferenceEventUseCase,
};
pub use commands::apply_stripe_subscription::{
    ApplyStripeSubscriptionCommand, ApplyStripeSubscriptionError, ApplyStripeSubscriptionHandler,
    ApplyStripeSubscriptionResult, ApplyStripeSubscriptionUseCase,
};
pub use commands::associate_user_stripe_customer_id::{
    AssociateUserStripeCustomerIdCommand, AssociateUserStripeCustomerIdError,
    AssociateUserStripeCustomerIdHandler, AssociateUserStripeCustomerIdResult,
    AssociateUserStripeCustomerIdUseCase,
};
pub use commands::change_user_role::{
    ChangeUserRoleCommand, ChangeUserRoleError, ChangeUserRoleHandler, ChangeUserRoleResult,
    ChangeUserRoleUseCase,
};
pub use commands::change_user_tier::{
    ChangeUserTierCommand, ChangeUserTierError, ChangeUserTierHandler, ChangeUserTierResult,
    ChangeUserTierUseCase,
};
pub use commands::cleanup_consent_workflow::{
    CleanupConsentWorkflowError, CleanupConsentWorkflowHandler, CleanupConsentWorkflowUseCase,
    ConsentWorkflowCleanupCounts, ConsentWorkflowCleanupTarget,
};
pub use commands::confirm_newsletter_subscription::{
    ConfirmNewsletterSubscriptionError, ConfirmNewsletterSubscriptionHandler,
    ConfirmNewsletterSubscriptionUseCase,
};
pub use commands::coordinate_marketing_consent::{
    CoordinateMarketingConsentError, CoordinateMarketingConsentHandler,
    CoordinateMarketingConsentUseCase, MarketingConsentDecision,
};
pub use commands::create_access_token::{
    CreateAccessTokenCommand, CreateAccessTokenError, CreateAccessTokenHandler,
    CreateAccessTokenResult, CreateAccessTokenUseCase,
};
pub use commands::create_user::{
    CreateUserCommand, CreateUserError, CreateUserHandler, CreateUserResult, CreateUserUseCase,
};
pub use commands::delete_access_token::{
    DeleteAccessTokenCommand, DeleteAccessTokenError, DeleteAccessTokenHandler,
    DeleteAccessTokenResult, DeleteAccessTokenUseCase,
};
pub use commands::delete_access_tokens::{
    DeleteAccessTokensCommand, DeleteAccessTokensError, DeleteAccessTokensHandler,
    DeleteAccessTokensResult, DeleteAccessTokensUseCase,
};
pub use commands::delete_user::{
    DeleteUserCommand, DeleteUserError, DeleteUserHandler, DeleteUserResult, DeleteUserUseCase,
};
pub use commands::marketing_consent_evidence::{
    COGNITO_SIGNUP_CONSENT_SOURCE, CONSENT_EVIDENCE_LOG_DIRECTIVE, CONSENT_EVIDENCE_LOG_TARGET,
};
pub use commands::marketing_lifecycle_push::MarketingLifecyclePushOutcome;
pub use commands::push_marketing_lifecycle_properties_after_grant::{
    MarketingLifecyclePushAfterGrant, PushMarketingLifecyclePropertiesAfterGrantError,
    PushMarketingLifecyclePropertiesAfterGrantHandler,
    PushMarketingLifecyclePropertiesAfterGrantUseCase,
};
pub use commands::record_user_activity::{
    RecordUserActivityCommand, RecordUserActivityHandler, RecordUserActivityUseCase,
};
pub use commands::register_cognito_user::{
    CognitoEmail, CognitoSignupConsent, RegisterCognitoUserCommand, RegisterCognitoUserError,
    RegisterCognitoUserHandler, RegisterCognitoUserResult, RegisterCognitoUserUseCase,
};
pub use commands::request_newsletter_subscription::{
    RequestNewsletterSubscriptionCommand, RequestNewsletterSubscriptionError,
    RequestNewsletterSubscriptionHandler, RequestNewsletterSubscriptionUseCase,
};
pub use commands::revoke_user_sessions::{
    RevokeUserSessionsCommand, RevokeUserSessionsError, RevokeUserSessionsHandler,
    RevokeUserSessionsResult, RevokeUserSessionsUseCase,
};
pub use commands::set_user_stripe_customer_id::{
    SetUserStripeCustomerIdCommand, SetUserStripeCustomerIdError, SetUserStripeCustomerIdHandler,
    SetUserStripeCustomerIdResult, SetUserStripeCustomerIdUseCase,
};
pub use commands::suspend_user::{
    SuspendUserCommand, SuspendUserError, SuspendUserHandler, SuspendUserResult, SuspendUserUseCase,
};
pub use commands::sync_marketing_consent_intent::{
    SyncMarketingConsentIntentError, SyncMarketingConsentIntentHandler,
    SyncMarketingConsentIntentResult, SyncMarketingConsentIntentUseCase,
};
pub use commands::sync_marketing_lifecycle_properties::{
    MarketingLifecycleSyncLimits, MarketingLifecycleSyncReport, MarketingLifecycleSyncStop,
    SyncMarketingLifecyclePropertiesError, SyncMarketingLifecyclePropertiesHandler,
    SyncMarketingLifecyclePropertiesUseCase,
};
pub use commands::unsuspend_user::{
    UnsuspendUserCommand, UnsuspendUserError, UnsuspendUserHandler, UnsuspendUserResult,
    UnsuspendUserUseCase,
};
pub use commands::update_access_token::{
    UpdateAccessTokenCommand, UpdateAccessTokenError, UpdateAccessTokenHandler,
    UpdateAccessTokenResult, UpdateAccessTokenUseCase,
};
pub use commands::update_user_profile::{
    UpdateUserProfileCommand, UpdateUserProfileError, UpdateUserProfileHandler,
    UpdateUserProfileResult, UpdateUserProfileUseCase,
};
pub use queries::admin_get_user::{
    AdminGetUserError, AdminGetUserHandler, AdminGetUserRequest, AdminGetUserUseCase,
};
pub use queries::authenticate_access_token::{
    AuthenticateAccessTokenError, AuthenticateAccessTokenHandler, AuthenticateAccessTokenRequest,
    AuthenticateAccessTokenResult, AuthenticateAccessTokenUseCase,
};
pub use queries::authenticate_user::{
    AuthenticateUserError, AuthenticateUserHandler, AuthenticateUserRequest,
    AuthenticateUserResult, AuthenticateUserUseCase,
};
pub use queries::check_user_admin::{
    CheckUserAdminError, CheckUserAdminHandler, CheckUserAdminRequest, CheckUserAdminResult,
    CheckUserAdminUseCase,
};
pub use queries::find_user_by_stripe_customer_id::{
    FindUserByStripeCustomerIdError, FindUserByStripeCustomerIdHandler,
    FindUserByStripeCustomerIdRequest, FindUserByStripeCustomerIdUseCase, UserStripeLookupView,
};
pub use queries::get_access_token::{
    AccessTokenView, GetAccessTokenError, GetAccessTokenHandler, GetAccessTokenRequest,
    GetAccessTokenUseCase,
};
pub use queries::get_own_user::{
    GetOwnUserError, GetOwnUserHandler, GetOwnUserRequest, GetOwnUserUseCase,
};
pub use queries::list_access_tokens::{
    ListAccessTokensError, ListAccessTokensHandler, ListAccessTokensRequest,
    ListAccessTokensResult, ListAccessTokensUseCase,
};
pub use queries::list_admin_access_tokens::{
    AccessTokenSearchCursor, ListAdminAccessTokensError, ListAdminAccessTokensHandler,
    ListAdminAccessTokensRequest, ListAdminAccessTokensResult, ListAdminAccessTokensUseCase,
};
pub use queries::resolve_cognito_user::{
    ResolveCognitoUserError, ResolveCognitoUserHandler, ResolveCognitoUserRequest,
    ResolveCognitoUserResult, ResolveCognitoUserUseCase,
};
pub use queries::resolve_federated_account::{
    ExistingEmailAction, FederatedAccountDecision, ResolveFederatedAccountCommand,
    ResolveFederatedAccountError, ResolveFederatedAccountHandler, ResolveFederatedAccountUseCase,
};
pub use queries::search_users::{
    SearchUsersError, SearchUsersHandler, SearchUsersRequest, SearchUsersResult,
    SearchUsersUseCase, UserSummary,
};
