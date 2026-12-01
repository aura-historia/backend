mod address_book;
pub use address_book::SqlxAddressBookFactory;
mod access_token_list_mapping;
mod access_token_mapping;
mod cognito_identity;
mod user_identity_deletion;
pub use user_identity_deletion::SqlxUserIdentityDeletionStoreFactory;
mod consent_workflow_cleanup;
mod federated_account_reader;
mod loops_webhook_receipts;
mod mapping;
mod marketing_consent_intents;
mod marketing_lifecycle_properties;
mod newsletter_confirmation_challenges;
mod readers;
mod repositories;

pub use cognito_identity::{SqlxCognitoUserIdentityReader, SqlxUserCognitoIdentityRegistryFactory};
pub use consent_workflow_cleanup::SqlxConsentWorkflowCleanup;
pub use federated_account_reader::SqlxFederatedAccountReader;
pub use loops_webhook_receipts::SqlxLoopsWebhookReceiptRepository;
pub use marketing_consent_intents::{
    SqlxMarketingConsentIntentRepository, SqlxMarketingConsentIntentWorker,
};
pub use marketing_lifecycle_properties::{
    SqlxMarketingLifecyclePushLedger, SqlxMarketingLifecycleSnapshotReader,
};
pub use newsletter_confirmation_challenges::SqlxNewsletterConfirmationChallengesRepository;
pub use readers::{
    SqlxAccessTokenAuthenticationReader, SqlxAccessTokenDetailsReader, SqlxAccessTokenListReader,
    SqlxAdminAccessTokenListReaderFactory, SqlxNewsletterProfileReader,
    SqlxUserAccountReaderFactory, SqlxUserAdminReaderFactory, SqlxUserAuthenticationReader,
    SqlxUserSearchReaderFactory, SqlxUserStripeCustomerReaderFactory,
    SqlxUserTierEntitlementsFactory,
};
pub use repositories::{SqlxAccessTokenRepositoryFactory, SqlxUserRepositoryFactory};

mod stripe_subscription_events;
mod user_activity_writer;
pub use stripe_subscription_events::SqlxStripeSubscriptionEventStoreFactory;
pub use user_activity_writer::SqlxUserActivityWriter;
