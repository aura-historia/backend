pub(crate) mod address_suggestions;
pub(crate) mod admin_overview;
pub mod admin_product_listings;
pub mod agent_discovery;
pub mod auctions;
pub mod auth;
pub mod billing;
pub(crate) mod content_notices;
pub mod error;
mod geographic_search;
pub(crate) mod keyset_cursor;
pub mod listing_sources;
pub mod newsletter;
pub mod notifications;
pub mod oauth;
pub(crate) mod pagination_data;
pub mod parties;
pub mod partner_product_listings;
pub(crate) mod partnership_applications;
pub(crate) mod partnerships;
pub(crate) mod patch_value;
mod product_listing_management;
pub mod product_listings;
pub(crate) mod public_overview;
mod rate_limit;
pub use platform_process::{InvalidRateLimit, RateLimit};
pub mod consent_evidence;
pub mod internal;
mod readiness;
pub mod search_filters;
pub mod shipping;
mod shipping_search;
pub mod state;
pub mod transport;
pub mod users;
pub(crate) mod values;
pub mod watchlist;
pub mod webhooks;
pub(crate) mod wire;

use crate::agent_discovery::site_documents;
use crate::auth::{
    ApiAuthService, AuraAccessTokenAuthenticator, AuthError, CognitoJwtAuthenticator,
    CognitoJwtConfig, JwksProvider, ReqwestJwksProvider, TokenAuthenticator,
    UserAuthenticationAuthenticator,
};
use crate::readiness::RuntimeReadiness;
use crate::state::{
    AdminOverviewState, AdminOverviewUseCases, AppState, AsyncPartnerProductListingsState,
    AuctionsState, BillingState, CognitoPostConfirmationState, CognitoPreSignUpState,
    ContentNoticesState, ListingSourcesState, LoopsWebhooksState, NewsletterState,
    NotificationsState, OAuthState, PartiesState, PartnerProductListingsState,
    PartnershipApplicationsState, PartnershipsState, ProductListingsState, PublicAuctionsState,
    PublicListingSourceReadBudget, PublicOverviewState, SearchFiltersState, ShopifyWebhooksState,
    StripeWebhooksState, UsersState, WatchlistState, WebhooksState,
};
use crate::transport::with_transport_middleware;
use admin_overview_postgres::{
    SqlxAdminDailyStatisticsReaderFactory, SqlxAdminListingSourceOverviewReaderFactory,
    SqlxAdminOverviewReaderFactory, SqlxAdminProductListingOverviewReaderFactory,
    SqlxAdminSearchFilterOverviewReaderFactory, SqlxAdminUserOverviewReaderFactory,
    SqlxAdminWatchlistOverviewReaderFactory,
};
use admin_overview_service::{
    GetAdminListingSourceOverviewHandler, GetAdminOverviewHandler,
    GetAdminProductListingOverviewHandler, GetAdminSearchFilterOverviewHandler,
    GetAdminUserOverviewHandler, GetAdminWatchlistOverviewHandler,
};
use auction_postgres::{
    SqlxAdminAuctionSearchReader, SqlxAuctionDetailsReader, SqlxAuctionEventAppenderFactory,
    SqlxAuctionRepositoryFactory,
};
use auction_service::use_cases::{
    commands::{create_auction::CreateAuctionHandler, update_auction::UpdateAuctionHandler},
    queries::{get_auction::GetAuctionHandler, search_admin_auctions::SearchAdminAuctionsHandler},
};
pub use aura_historia_runtime::product_listing_config::{
    PRODUCT_LISTING_SEARCH_FX_CACHE_ENABLED_ENV, PRODUCT_LISTING_SEARCH_FX_CACHE_MAX_ENTRIES_ENV,
    PRODUCT_LISTING_SEARCH_FX_LATEST_TTL_SECONDS_ENV,
    PRODUCT_LISTING_SEARCH_PARALLEL_ENRICHMENT_ENABLED_ENV,
    PRODUCT_LISTING_SEARCH_SOURCE_CACHE_ENABLED_ENV,
    PRODUCT_LISTING_SEARCH_SOURCE_CACHE_MAX_BYTES_ENV,
    PRODUCT_LISTING_SEARCH_SOURCE_CACHE_MAX_ENTRIES_ENV,
    PRODUCT_LISTING_SEARCH_SOURCE_CACHE_TTL_SECONDS_ENV, VERTEX_AI_LOCATION_ENV,
    VERTEX_AI_PROJECT_ID_ENV,
};
use aura_historia_runtime::{
    ProductListingConfig, ProductListingDependencies, Runtime, SavedSearchPreviewConfig,
    SavedSearchPreviewDependencies,
};
use aws_config::BehaviorVersion;
use axum::Router;
use axum::routing::{delete, get, patch, post};
use billing_service::use_cases::{
    BillingPriceIds, CreateBillingCheckoutSessionHandler, CreateBillingManagementSessionHandler,
    CreateBillingPortalSessionHandler,
};
use billing_stripe::{
    StripeBillingClient, StripeBillingConfig, StripeSubscriptionReader,
    StripeSubscriptionWebhookVerifier,
};
use content_notice_postgres::{
    SqlxContentNoticeRepositoryFactory, SqlxContentNoticeSubmissionHistoryFactory,
    SqlxContentNoticeTargetReaderFactory,
};
use content_notice_service::ports::SystemContentNoticeClock;
use content_notice_service::use_cases::commands::submit_content_notice::SubmitContentNoticeHandler;
use embedding::VertexAiEmbeddingConfig;
use notification_postgres::{
    SqlxExternalEmailOutboxFactory, SqlxNotificationDeliveryIntentRepositoryFactory,
    SqlxNotificationRepositoryFactory,
};
use notification_service::{
    initial_external_delivery_plan_reader::InitialExternalDeliveryPlanReaderFactory,
    notification_creation::NotificationCreationCoordinatorFactory,
};
use oauth_client_metadata_http::HttpClientMetadataDocumentSource;
use oauth_core::metadata_document_client::{
    DeniedMetadataDocumentHosts, MetadataDocumentClientPolicy,
};
use oauth_core::refresh_token::{InvalidTokenLifetimes, MetadataDocumentClientTokenLifetimes};
use oauth_postgres::{
    SqlxAuthorizationCodeRepositoryFactory, SqlxOAuthClientAuthenticationReader,
    SqlxOAuthClientDetailsReader, SqlxOAuthClientListReader, SqlxOAuthClientRepositoryFactory,
    SqlxOAuthConnectionGrantReader, SqlxOAuthConnectionRepositoryFactory,
    SqlxRefreshTokenFamilyRepositoryFactory, SqlxThirdPartyExchangeCodeRepositoryFactory,
};
use oauth_service::use_cases::{
    AuthorizeHandler, CreateOAuthClientHandler, DeleteOAuthClientHandler,
    DisconnectOAuthClientHandler, GetMetadataDocumentConsentClientHandler, GetOAuthClientHandler,
    GetOAuthConsentClientHandler, IntrospectTokenHandler, ListOAuthClientsHandler,
    MetadataDocumentClientCredentials, MetadataDocumentClients, RevocationStores,
    RevokeTokenHandler, TokenByAuthorizationCodeHandler, TokenByRefreshTokenHandler,
    TokenByThirdPartyCodeHandler, TokenExchangeStores, UpdateOAuthClientHandler,
};
use platform_postgres::SqlxUnitOfWork;
use product_listing_postgres::SqlxAdminProductListingReader;
use product_listing_service::ports::shopify_webhook_clock::SystemShopifyWebhookClock;
use product_listing_service::use_cases::commands::process_shopify_product_listing::ProcessShopifyProductListingHandler;
use product_listing_service::use_cases::{
    commands::admin_product_listings::AdminProductListingMutationHandler,
    queries::admin_product_listings::{
        GetAdminProductListingHandler, SearchAdminProductListingsHandler,
    },
};
use product_listing_shopify::{
    ShopifyHmacWebhookVerifier, ShopifyProductPayloadDecoder, ShopifyWebhookSecrets,
};
use woocommerce_service::WoocommerceWebhookIntake;

use content_notice_postgres::{
    SqlxContentNoticeAdminSearchReaderFactory, SqlxContentNoticeDetailsReaderFactory,
};
use content_notice_service::use_cases::queries::get_admin_content_notice::GetAdminContentNoticeHandler;
use content_notice_service::use_cases::queries::list_admin_content_notices::ListAdminContentNoticesHandler;
use listing_source_postgres::{
    SqlxListingSourceReaders, SqlxListingSourceRepositoryFactory,
    SqlxListingSourceSearchReaderFactory,
};
use listing_source_service::use_cases::commands::create_listing_source::CreateListingSourceHandler;
use listing_source_service::use_cases::commands::delete_listing_source::DeleteListingSourceHandler;
use listing_source_service::use_cases::commands::update_listing_source::UpdateListingSourceHandler;
use listing_source_service::use_cases::queries::get_listing_source::GetListingSourceHandler;
use listing_source_service::use_cases::queries::search_listing_sources::SearchListingSourcesHandler;
use partnership_postgres::{
    SqlxListingSourceGrantRepositoryFactory, SqlxPartnershipApplicationReaderFactory,
    SqlxPartnershipApplicationRepositoryFactory, SqlxPartnershipDetailsReaderFactory,
    SqlxPartnershipRepositoryFactory, SqlxPartnershipSearchReaderFactory,
};
use partnership_service::use_cases::{
    commands::{
        approve_partnership_application::ApprovePartnershipApplicationHandler,
        dissolve_partnership::DissolvePartnershipHandler,
        grant_partnership_listing_source::GrantPartnershipListingSourceHandler,
        grant_partnership_membership::GrantPartnershipMembershipHandler,
        mark_partnership_application_in_review::MarkPartnershipApplicationInReviewHandler,
        reject_partnership_application::RejectPartnershipApplicationHandler,
        revoke_partnership_listing_source::RevokePartnershipListingSourceHandler,
        revoke_partnership_membership::RevokePartnershipMembershipHandler,
        submit_partnership_application::SubmitPartnershipApplicationHandler,
        withdraw_partnership_application::WithdrawPartnershipApplicationHandler,
    },
    queries::{
        get_admin_partnership::GetAdminPartnershipHandler,
        get_own_partnership_application::GetOwnPartnershipApplicationHandler,
        get_partnership_application::GetPartnershipApplicationHandler,
        list_admin_partnership_applications::ListAdminPartnershipApplicationsHandler,
        list_admin_partnerships::ListAdminPartnershipsHandler,
        list_own_partnership_applications::ListOwnPartnershipApplicationsHandler,
    },
};
use party_postgres::{SqlxPartyRepositoryFactory, SqlxPartySearchReaderFactory};
use party_service::use_cases::commands::create_party::CreatePartyHandler;
use party_service::use_cases::commands::delete_party::DeletePartyHandler;
use party_service::use_cases::commands::update_party::UpdatePartyHandler;
use party_service::use_cases::queries::get_party::GetPartyHandler;
use party_service::use_cases::queries::list_managed_parties::ListManagedPartiesHandler;
use party_service::use_cases::queries::list_party_location_managers::ListPartyLocationManagersHandler;
use party_service::use_cases::queries::search_parties::SearchPartiesHandler;
use product_listing_postgres::{
    SqlxPartnerProductListingAuthorizerFactory, SqlxProductListingEventAppenderFactory,
    SqlxProductListingRepositoryFactory,
};
use product_listing_service::use_cases::{
    AuthorizeProductListingRawCaptureHandler, ProductListingSearchReadExecutionPolicy,
};

use cognito_trigger_signing::signature::{SignatureVerifier, SigningKey};
use geo_amazon_location::{AmazonLocationAddressSuggester, AmazonLocationConfig};
use geo_postgres::SqlxSuggestionUsageRepositoryFactory;
use geo_service::suggestions::SuggestAddressesHandler;
use std::future::Future;
use std::net::{AddrParseError, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing::info;
use user_cognito::CognitoUserSessionRevoker;
use user_email_aws::{NewsletterConfirmationEmailConfig, SesNewsletterConfirmationEmailSender};
use user_loops::{
    LoopsMarketingEmailConsentWriter, LoopsNewsletterConfig, LoopsNewsletterWebhookVerifier,
};
use user_postgres::{
    SqlxAccessTokenAuthenticationReader, SqlxAccessTokenDetailsReader, SqlxAccessTokenListReader,
    SqlxAccessTokenRepositoryFactory, SqlxAdminAccessTokenListReaderFactory,
    SqlxCognitoUserIdentityReader, SqlxFederatedAccountReader, SqlxLoopsWebhookReceiptRepository,
    SqlxMarketingConsentIntentRepository, SqlxNewsletterConfirmationChallengesRepository,
    SqlxNewsletterProfileReader, SqlxStripeSubscriptionEventStoreFactory,
    SqlxUserAccountReaderFactory, SqlxUserAdminReaderFactory, SqlxUserAuthenticationReader,
    SqlxUserCognitoIdentityRegistryFactory, SqlxUserRepositoryFactory, SqlxUserSearchReaderFactory,
    SqlxUserTierEntitlementsFactory,
};
use user_service::ports::NewsletterWebhookMailingListId;
use user_service::use_cases::commands::associate_user_stripe_customer_id::AssociateUserStripeCustomerIdHandler;
use user_service::use_cases::commands::change_user_role::ChangeUserRoleHandler;
use user_service::use_cases::commands::change_user_tier::ChangeUserTierHandler;
use user_service::use_cases::commands::create_access_token::CreateAccessTokenHandler;
use user_service::use_cases::commands::delete_access_token::DeleteAccessTokenHandler;
use user_service::use_cases::commands::delete_access_tokens::DeleteAccessTokensHandler;
use user_service::use_cases::commands::delete_user::DeleteUserHandler;
use user_service::use_cases::commands::update_access_token::UpdateAccessTokenHandler;
use user_service::use_cases::commands::update_user_profile::UpdateUserProfileHandler;
use user_service::use_cases::queries::admin_get_user::AdminGetUserHandler;
use user_service::use_cases::queries::check_user_admin::CheckUserAdminHandler;
use user_service::use_cases::queries::get_access_token::GetAccessTokenHandler;
use user_service::use_cases::queries::get_own_user::GetOwnUserHandler;
use user_service::use_cases::queries::list_access_tokens::ListAccessTokensHandler;
use user_service::use_cases::queries::list_admin_access_tokens::ListAdminAccessTokensHandler;
use user_service::use_cases::queries::search_users::SearchUsersHandler;
use user_service::use_cases::{ApplyLoopsPreferenceEventHandler, ApplyStripeSubscriptionHandler};
use user_service::use_cases::{
    AuthenticateAccessTokenHandler, AuthenticateUserHandler, ConfirmNewsletterSubscriptionHandler,
    RequestNewsletterSubscriptionHandler, ResolveCognitoUserHandler, RevokeUserSessionsHandler,
    SuspendUserHandler, UnsuspendUserHandler,
};

pub const API_BIND_ADDR_ENV: &str = "AURA_HISTORIA_API_BIND_ADDR";
pub const API_RATE_LIMIT_PER_SECOND_ENV: &str = "AURA_HISTORIA_API_RATE_LIMIT_PER_SECOND";
pub const API_RATE_LIMIT_BURST_ENV: &str = "AURA_HISTORIA_API_RATE_LIMIT_BURST";
pub const ADDRESS_SUGGESTIONS_RATE_LIMIT_PER_SECOND_ENV: &str =
    "AURA_HISTORIA_API_ADDRESS_SUGGESTIONS_RATE_LIMIT_PER_SECOND";
pub const ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST_ENV: &str =
    "AURA_HISTORIA_API_ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST";
pub const COGNITO_ISSUER_ENV: &str = "AURA_HISTORIA_COGNITO_ISSUER";
pub const COGNITO_APP_CLIENT_IDS_ENV: &str = "AURA_HISTORIA_COGNITO_APP_CLIENT_IDS";
pub const COGNITO_USER_POOL_ID_ENV: &str = "AURA_HISTORIA_COGNITO_USER_POOL_ID";
pub const STRIPE_API_KEY_ENV: &str = "STRIPE_API_KEY";
pub const STRIPE_CHECKOUT_SUCCESS_URL_ENV: &str = "STRIPE_CHECKOUT_SUCCESS_URL";
pub const STRIPE_CHECKOUT_CANCEL_URL_ENV: &str = "STRIPE_CHECKOUT_CANCEL_URL";
pub const STRIPE_PORTAL_RETURN_URL_ENV: &str = "STRIPE_PORTAL_RETURN_URL";
pub const STRIPE_PRO_MONTHLY_PRICE_ID_ENV: &str = "STRIPE_PRO_MONTHLY_PRICE_ID";
pub const STRIPE_PRO_YEARLY_PRICE_ID_ENV: &str = "STRIPE_PRO_YEARLY_PRICE_ID";
pub const STRIPE_ULTIMATE_MONTHLY_PRICE_ID_ENV: &str = "STRIPE_ULTIMATE_MONTHLY_PRICE_ID";
pub const STRIPE_ULTIMATE_YEARLY_PRICE_ID_ENV: &str = "STRIPE_ULTIMATE_YEARLY_PRICE_ID";
pub const STRIPE_PRO_PRODUCT_ID_ENV: &str = "STRIPE_PRO_PRODUCT_ID";
pub const STRIPE_ULTIMATE_PRODUCT_ID_ENV: &str = "STRIPE_ULTIMATE_PRODUCT_ID";
pub const STRIPE_WEBHOOK_SIGNING_SECRET_ENV: &str = "STRIPE_WEBHOOK_SIGNING_SECRET";
pub const LOOPS_API_KEY_ENV: &str = "LOOPS_API_KEY";
pub const LOOPS_NEWSLETTER_LIST_ID_ENV: &str = "LOOPS_NEWSLETTER_LIST_ID";
pub const LOOPS_API_BASE_URL_ENV: &str = "LOOPS_API_BASE_URL";
pub const LOOPS_WEBHOOK_SIGNING_SECRET_ENV: &str = "LOOPS_WEBHOOK_SIGNING_SECRET";
pub const COGNITO_TRIGGER_SIGNING_KEY_ENV: &str = "COGNITO_TRIGGER_SIGNING_KEY";
pub const COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY_ENV: &str = "COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY";
pub const SHOPIFY_APP_CLIENT_SECRET_ENV: &str = "SHOPIFY_APP_CLIENT_SECRET";
pub const SHOPIFY_APP_PREVIOUS_CLIENT_SECRET_ENV: &str = "SHOPIFY_APP_PREVIOUS_CLIENT_SECRET";
pub const NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN_ENV: &str =
    "NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN";
pub const NEWSLETTER_CONFIRMATION_EMAIL_FROM_ENV: &str = "NEWSLETTER_CONFIRMATION_EMAIL_FROM";
pub const NEWSLETTER_CONFIRMATION_EMAIL_REPLY_TO_ENV: &str =
    "NEWSLETTER_CONFIRMATION_EMAIL_REPLY_TO";
pub const NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV: &str =
    "NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET";
pub const MAIL_TEMPLATE_DIR_ENV: &str = "MAIL_TEMPLATE_DIR";
pub const OAUTH_ISSUER_URL_ENV: &str = "OAUTH_ISSUER_URL";
pub const OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV: &str =
    "OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED";
pub const OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV: &str = "OAUTH_METADATA_DOCUMENT_DENIED_HOSTS";
pub const OAUTH_METADATA_DOCUMENT_ACCESS_TOKEN_TTL_SECONDS_ENV: &str =
    "OAUTH_METADATA_DOCUMENT_ACCESS_TOKEN_TTL_SECONDS";
pub const OAUTH_REFRESH_TOKEN_IDLE_TTL_SECONDS_ENV: &str = "OAUTH_REFRESH_TOKEN_IDLE_TTL_SECONDS";
pub const OAUTH_REFRESH_TOKEN_ABSOLUTE_TTL_SECONDS_ENV: &str =
    "OAUTH_REFRESH_TOKEN_ABSOLUTE_TTL_SECONDS";
const MAX_OAUTH_ACCESS_TOKEN_TTL_SECONDS: u64 = 24 * 60 * 60;
const MAX_OAUTH_REFRESH_TOKEN_TTL_SECONDS: u64 = 365 * 24 * 60 * 60;
pub const STAGE_ENV: &str = "STAGE";
pub const COMMIT_SHA_ENV: &str = "COMMIT_SHA";
pub const PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV: &str =
    "PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT";
pub const PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV: &str =
    "PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS";
const DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT: u64 = 4;
const DEFAULT_PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS: u64 = 500;
const DEFAULT_API_BIND_ADDR: &str = "0.0.0.0:8080";
// Each API process enforces its own limits. The defaults split API Gateway's production stage
// throttle (2,000 requests per second, burst 5,000) and its address-suggestion route throttle
// (25 per second, burst 50) between the two API replicas.
const DEFAULT_API_RATE_LIMIT_PER_SECOND: f64 = 1_000.0;
const DEFAULT_API_RATE_LIMIT_BURST: f64 = 2_500.0;
const DEFAULT_ADDRESS_SUGGESTIONS_RATE_LIMIT_PER_SECOND: f64 = 12.5;
const DEFAULT_ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST: f64 = 25.0;
const JWKS_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const JWKS_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_LOOPS_API_BASE_URL: &str = "https://app.loops.so/api";

/// The Stripe products whose entitled subscriptions grant each paid tier.
#[derive(Clone, PartialEq, Eq)]
struct StripeSubscriptionProducts {
    pro: String,
    ultimate: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ApiConfig {
    bind_addr: SocketAddr,
    rate_limit: RateLimit,
    address_suggestions_rate_limit: RateLimit,
    cognito_jwt: CognitoJwtConfig,
    oauth_resource_policy: oauth_core::resource::AuraResourcePolicy,
    oauth_metadata_document_client_policy: MetadataDocumentClientPolicy,
    oauth_metadata_document_client_token_lifetimes: MetadataDocumentClientTokenLifetimes,
    cognito_user_pool_id: String,
    product_listings: ProductListingConfig,
    saved_search_previews: SavedSearchPreviewConfig,
    stripe_billing: StripeBillingConfig,
    billing_prices: BillingPriceIds,
    stripe_subscription_products: StripeSubscriptionProducts,
    stripe_webhook_signing_secret: String,
    loops: LoopsNewsletterConfig,
    newsletter_confirmation_email: NewsletterConfirmationEmailConfig,
    loops_webhook_signing_secret: String,
    shopify_webhook_secrets: ShopifyWebhookSecrets,
    cognito_trigger_signature: SignatureVerifier,
    public_listing_source_read_max_in_flight: usize,
    public_listing_source_read_request_timeout: Duration,
}

impl ApiConfig {
    pub fn from_env() -> Result<Self, ApiConfigError> {
        Self::from_getter(|name| std::env::var(name).ok())
    }

    pub fn from_getter<F>(mut get: F) -> Result<Self, ApiConfigError>
    where
        F: FnMut(&'static str) -> Option<String>,
    {
        let raw_bind_addr =
            get(API_BIND_ADDR_ENV).unwrap_or_else(|| DEFAULT_API_BIND_ADDR.to_owned());
        let bind_addr =
            raw_bind_addr
                .parse()
                .map_err(|source| ApiConfigError::InvalidBindAddr {
                    value: raw_bind_addr,
                    source,
                })?;

        let oauth_resource_policy = oauth_core::resource::AuraResourcePolicy::from_issuer(
            &required_config(&mut get, OAUTH_ISSUER_URL_ENV)?,
        )
        .map_err(ApiConfigError::InvalidOAuthIssuer)?;
        let oauth_metadata_document_client_policy =
            oauth_metadata_document_client_policy(&mut get)?;
        let oauth_metadata_document_client_token_lifetimes =
            oauth_metadata_document_client_token_lifetimes(&mut get)?;
        let issuer = required_config(&mut get, COGNITO_ISSUER_ENV)?;
        let app_client_ids = required_config(&mut get, COGNITO_APP_CLIENT_IDS_ENV)?
            .split(',')
            .map(str::trim)
            .filter(|client_id| !client_id.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if app_client_ids.is_empty() {
            return Err(ApiConfigError::EmptyCognitoAppClientIds);
        }
        let cognito_user_pool_id = required_config(&mut get, COGNITO_USER_POOL_ID_ENV)?;
        let stripe_billing = StripeBillingConfig {
            api_key: required_config(&mut get, STRIPE_API_KEY_ENV)?,
            checkout_success_url: required_url_config(&mut get, STRIPE_CHECKOUT_SUCCESS_URL_ENV)?,
            checkout_cancel_url: required_url_config(&mut get, STRIPE_CHECKOUT_CANCEL_URL_ENV)?,
            portal_return_url: required_url_config(&mut get, STRIPE_PORTAL_RETURN_URL_ENV)?,
        };
        let billing_prices = BillingPriceIds {
            pro_monthly: required_config(&mut get, STRIPE_PRO_MONTHLY_PRICE_ID_ENV)?,
            pro_yearly: required_config(&mut get, STRIPE_PRO_YEARLY_PRICE_ID_ENV)?,
            ultimate_monthly: required_config(&mut get, STRIPE_ULTIMATE_MONTHLY_PRICE_ID_ENV)?,
            ultimate_yearly: required_config(&mut get, STRIPE_ULTIMATE_YEARLY_PRICE_ID_ENV)?,
        };
        let stripe_subscription_products = StripeSubscriptionProducts {
            pro: required_config(&mut get, STRIPE_PRO_PRODUCT_ID_ENV)?,
            ultimate: required_config(&mut get, STRIPE_ULTIMATE_PRODUCT_ID_ENV)?,
        };
        let stripe_webhook_signing_secret =
            required_config(&mut get, STRIPE_WEBHOOK_SIGNING_SECRET_ENV)?;
        StripeSubscriptionWebhookVerifier::new(&stripe_webhook_signing_secret)
            .map_err(|_| ApiConfigError::InvalidStripeWebhookSigningSecret)?;

        let product_listings = ProductListingConfig::from_getter(&mut get)?;
        let saved_search_previews = SavedSearchPreviewConfig::from_getter(&mut get)
            .map_err(ApiConfigError::SavedSearchPreviews)?;
        let public_listing_source_read_max_in_flight = optional_bounded_usize_config(
            &mut get,
            PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV,
            DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT,
            1,
            64,
        )?;
        let public_listing_source_read_request_timeout =
            Duration::from_millis(optional_bounded_u64_config(
                &mut get,
                PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV,
                DEFAULT_PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS,
                1,
                5_000,
            )?);
        let loops = LoopsNewsletterConfig::new(
            get(LOOPS_API_KEY_ENV).unwrap_or_default(),
            get(LOOPS_NEWSLETTER_LIST_ID_ENV).unwrap_or_default(),
            get(LOOPS_API_BASE_URL_ENV).unwrap_or_else(|| DEFAULT_LOOPS_API_BASE_URL.to_owned()),
        )
        .map_err(ApiConfigError::LoopsConfig)?;
        let newsletter_confirmation_email = NewsletterConfirmationEmailConfig::new(
            required_config(&mut get, MAIL_TEMPLATE_DIR_ENV)?,
            required_config(&mut get, NEWSLETTER_CONFIRMATION_EMAIL_FROM_ENV)?,
            required_config(&mut get, NEWSLETTER_CONFIRMATION_EMAIL_REPLY_TO_ENV)?,
            required_config(
                &mut get,
                NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV,
            )?,
            required_config(&mut get, STAGE_ENV)?,
            &required_config(&mut get, NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN_ENV)?,
        )
        .map_err(ApiConfigError::NewsletterConfirmationEmailConfig)?;
        let loops_webhook_signing_secret =
            required_config(&mut get, LOOPS_WEBHOOK_SIGNING_SECRET_ENV)?;
        user_loops::LoopsNewsletterWebhookVerifier::validate_signing_secret(
            &loops_webhook_signing_secret,
        )
        .map_err(|_| ApiConfigError::InvalidLoopsWebhookSigningSecret)?;
        let shopify_webhook_secrets = shopify_webhook_secrets(&mut get)?;
        let cognito_trigger_signature = cognito_trigger_signature(&mut get)?;
        let rate_limit = rate_limit_config(
            &mut get,
            API_RATE_LIMIT_PER_SECOND_ENV,
            DEFAULT_API_RATE_LIMIT_PER_SECOND,
            API_RATE_LIMIT_BURST_ENV,
            DEFAULT_API_RATE_LIMIT_BURST,
        )?;
        let address_suggestions_rate_limit = rate_limit_config(
            &mut get,
            ADDRESS_SUGGESTIONS_RATE_LIMIT_PER_SECOND_ENV,
            DEFAULT_ADDRESS_SUGGESTIONS_RATE_LIMIT_PER_SECOND,
            ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST_ENV,
            DEFAULT_ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST,
        )?;

        Ok(Self {
            bind_addr,
            rate_limit,
            address_suggestions_rate_limit,
            cognito_jwt: CognitoJwtConfig::new(issuer, app_client_ids),
            oauth_resource_policy,
            oauth_metadata_document_client_policy,
            oauth_metadata_document_client_token_lifetimes,
            cognito_user_pool_id,
            product_listings,
            saved_search_previews,
            stripe_billing,
            billing_prices,
            stripe_subscription_products,
            stripe_webhook_signing_secret,
            loops,
            newsletter_confirmation_email,
            loops_webhook_signing_secret,
            shopify_webhook_secrets,
            cognito_trigger_signature,
            public_listing_source_read_max_in_flight,
            public_listing_source_read_request_timeout,
        })
    }

    pub const fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    pub fn oauth_resource_policy(&self) -> oauth_core::resource::AuraResourcePolicy {
        self.oauth_resource_policy
    }

    pub fn oauth_metadata_document_client_policy(&self) -> &MetadataDocumentClientPolicy {
        &self.oauth_metadata_document_client_policy
    }

    /// How the token endpoint admits metadata document clients and how long their
    /// credentials live.
    pub fn oauth_metadata_document_client_credentials(&self) -> MetadataDocumentClientCredentials {
        MetadataDocumentClientCredentials::new(
            self.oauth_metadata_document_client_policy.clone(),
            self.oauth_metadata_document_client_token_lifetimes,
        )
    }

    pub fn cognito_jwt(&self) -> &CognitoJwtConfig {
        &self.cognito_jwt
    }

    pub fn cognito_user_pool_id(&self) -> &str {
        &self.cognito_user_pool_id
    }

    pub fn vertex_ai_embedding(&self) -> &VertexAiEmbeddingConfig {
        self.product_listings.vertex_ai_embedding()
    }

    fn saved_search_previews(&self) -> &SavedSearchPreviewConfig {
        &self.saved_search_previews
    }

    fn stripe_billing(&self) -> &StripeBillingConfig {
        &self.stripe_billing
    }

    fn billing_prices(&self) -> &BillingPriceIds {
        &self.billing_prices
    }

    fn stripe_subscription_products(&self) -> &StripeSubscriptionProducts {
        &self.stripe_subscription_products
    }

    fn stripe_webhook_signing_secret(&self) -> &str {
        &self.stripe_webhook_signing_secret
    }

    fn loops(&self) -> &LoopsNewsletterConfig {
        &self.loops
    }

    fn newsletter_confirmation_email(&self) -> &NewsletterConfirmationEmailConfig {
        &self.newsletter_confirmation_email
    }

    fn loops_webhook_signing_secret(&self) -> &str {
        &self.loops_webhook_signing_secret
    }

    fn shopify_webhook_secrets(&self) -> &ShopifyWebhookSecrets {
        &self.shopify_webhook_secrets
    }

    /// Shared, non-queuing public ListingSource read budget for this API process.
    fn public_listing_source_read_budget(&self) -> PublicListingSourceReadBudget {
        PublicListingSourceReadBudget::new(
            self.public_listing_source_read_max_in_flight,
            self.public_listing_source_read_request_timeout,
        )
    }
}

/// Metadata document clients stay disabled unless explicitly enabled; the denylist is
/// validated either way so a typo cannot silently admit a host.
fn oauth_metadata_document_client_policy<F>(
    get: &mut F,
) -> Result<MetadataDocumentClientPolicy, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let denied_hosts = DeniedMetadataDocumentHosts::parse(
        get(OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty()),
    )
    .map_err(ApiConfigError::InvalidOAuthMetadataDocumentDeniedHost)?;
    match get(OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV).as_deref() {
        None | Some("false") => Ok(MetadataDocumentClientPolicy::Disabled),
        Some("true") => Ok(MetadataDocumentClientPolicy::Enabled { denied_hosts }),
        Some(value) => Err(ApiConfigError::InvalidBooleanConfig {
            name: OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV,
            value: value.to_owned(),
        }),
    }
}

/// Access-token and refresh-token lifetimes of metadata document clients, in seconds, with the
/// documented defaults when unset.
fn oauth_metadata_document_client_token_lifetimes<F>(
    get: &mut F,
) -> Result<MetadataDocumentClientTokenLifetimes, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let seconds = |get: &mut F, name, default: time::Duration, max| {
        optional_bounded_u64_config(get, name, default.whole_seconds().unsigned_abs(), 60, max)
            .map(|seconds| time::Duration::seconds(seconds.cast_signed()))
    };
    MetadataDocumentClientTokenLifetimes::new(
        seconds(
            get,
            OAUTH_METADATA_DOCUMENT_ACCESS_TOKEN_TTL_SECONDS_ENV,
            MetadataDocumentClientTokenLifetimes::DEFAULT_ACCESS_TOKEN,
            MAX_OAUTH_ACCESS_TOKEN_TTL_SECONDS,
        )?,
        seconds(
            get,
            OAUTH_REFRESH_TOKEN_IDLE_TTL_SECONDS_ENV,
            MetadataDocumentClientTokenLifetimes::DEFAULT_REFRESH_TOKEN_IDLE,
            MAX_OAUTH_REFRESH_TOKEN_TTL_SECONDS,
        )?,
        seconds(
            get,
            OAUTH_REFRESH_TOKEN_ABSOLUTE_TTL_SECONDS_ENV,
            MetadataDocumentClientTokenLifetimes::DEFAULT_REFRESH_TOKEN_ABSOLUTE,
            MAX_OAUTH_REFRESH_TOKEN_TTL_SECONDS,
        )?,
    )
    .map_err(ApiConfigError::InvalidOAuthTokenLifetimes)
}

fn required_config<F>(get: &mut F, name: &'static str) -> Result<String, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    get(name)
        .filter(|value| !value.trim().is_empty())
        .ok_or(ApiConfigError::MissingRequiredConfig { name })
}

fn required_url_config<F>(get: &mut F, name: &'static str) -> Result<url::Url, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let value = required_config(get, name)?;
    url::Url::parse(&value).map_err(|source| ApiConfigError::InvalidUrlConfig { name, source })
}

fn optional_bounded_u64_config<F>(
    get: &mut F,
    name: &'static str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let Some(value) = get(name) else {
        return Ok(default);
    };
    let parsed = value
        .parse::<u64>()
        .map_err(|_| ApiConfigError::InvalidIntegerConfig {
            name,
            value: value.clone(),
        })?;
    if !(min..=max).contains(&parsed) {
        return Err(ApiConfigError::OutOfRangeIntegerConfig {
            name,
            value,
            min,
            max,
        });
    }
    Ok(parsed)
}

fn optional_bounded_usize_config<F>(
    get: &mut F,
    name: &'static str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<usize, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let value = optional_bounded_u64_config(get, name, default, min, max)?;
    usize::try_from(value).map_err(|_| ApiConfigError::OutOfRangeIntegerConfig {
        name,
        value: value.to_string(),
        min,
        max,
    })
}

#[derive(thiserror::Error, Debug)]
pub enum ApiConfigError {
    #[error("OAUTH_ISSUER_URL is not a configured Aura issuer")]
    InvalidOAuthIssuer(#[source] oauth_core::resource::InvalidResource),
    #[error("{OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV} must list domain names")]
    InvalidOAuthMetadataDocumentDeniedHost(
        #[source] oauth_core::metadata_document_client::InvalidDeniedMetadataDocumentHost,
    ),
    #[error("invalid boolean configuration {name}: {value}")]
    InvalidBooleanConfig { name: &'static str, value: String },
    #[error("invalid OAuth token lifetimes")]
    InvalidOAuthTokenLifetimes(#[source] InvalidTokenLifetimes),
    #[error("invalid {env_name}: {value}", env_name = API_BIND_ADDR_ENV)]
    InvalidBindAddr {
        value: String,
        source: AddrParseError,
    },
    #[error("missing required configuration {name}")]
    MissingRequiredConfig { name: &'static str },
    #[error("invalid rate limit configuration {name}")]
    InvalidRateLimit { name: &'static str },
    #[error("invalid URL configuration {name}")]
    InvalidUrlConfig {
        name: &'static str,
        #[source]
        source: url::ParseError,
    },
    #[error("{COGNITO_APP_CLIENT_IDS_ENV} must contain at least one client id")]
    EmptyCognitoAppClientIds,
    #[error("invalid integer configuration {name}: {value}")]
    InvalidIntegerConfig { name: &'static str, value: String },
    #[error("integer configuration {name} must be between {min} and {max}: {value}")]
    OutOfRangeIntegerConfig {
        name: &'static str,
        value: String,
        min: u64,
        max: u64,
    },
    #[error(transparent)]
    ProductListings(
        #[from] aura_historia_runtime::product_listing_config::ProductListingConfigError,
    ),
    #[error("invalid saved-search preview configuration")]
    SavedSearchPreviews(#[source] aura_historia_runtime::SavedSearchPreviewConfigError),
    #[error("invalid Loops newsletter configuration")]
    LoopsConfig(#[source] user_loops::LoopsNewsletterConfigError),
    #[error("invalid newsletter confirmation email configuration")]
    NewsletterConfirmationEmailConfig(
        #[source] user_email_aws::NewsletterConfirmationEmailConfigError,
    ),
    #[error("invalid Loops webhook signing-secret configuration")]
    InvalidLoopsWebhookSigningSecret,
    #[error("invalid Shopify app client-secret configuration")]
    InvalidShopifyAppClientSecret,
    #[error("{name} must hold at least 32 bytes")]
    WeakCognitoTriggerSigningKey { name: &'static str },
    #[error("invalid Stripe webhook signing-secret configuration")]
    InvalidStripeWebhookSigningSecret,
}

/// The current client secret is required; the previous one is accepted next to it only while
/// the app's secret rotates.
fn shopify_webhook_secrets<F>(get: &mut F) -> Result<ShopifyWebhookSecrets, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let current = required_config(get, SHOPIFY_APP_CLIENT_SECRET_ENV)?;
    ShopifyWebhookSecrets::new(current, get(SHOPIFY_APP_PREVIOUS_CLIENT_SECRET_ENV))
        .map_err(|_| ApiConfigError::InvalidShopifyAppClientSecret)
}

/// The Cognito triggers' current signing key is required; the previous one is accepted next to it
/// only while the key rotates.
fn cognito_trigger_signature<F>(get: &mut F) -> Result<SignatureVerifier, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let key = |name: &'static str, value: String| {
        SigningKey::new(value).map_err(|_| ApiConfigError::WeakCognitoTriggerSigningKey { name })
    };
    let current = key(
        COGNITO_TRIGGER_SIGNING_KEY_ENV,
        required_config(get, COGNITO_TRIGGER_SIGNING_KEY_ENV)?,
    )?;
    let previous = get(COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY_ENV)
        .map(|value| key(COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY_ENV, value))
        .transpose()?;
    Ok(SignatureVerifier::new(current, previous))
}

fn rate_limit_config<F>(
    get: &mut F,
    rate_name: &'static str,
    default_rate: f64,
    burst_name: &'static str,
    default_burst: f64,
) -> Result<RateLimit, ApiConfigError>
where
    F: FnMut(&'static str) -> Option<String>,
{
    let mut number = |name: &'static str, default: f64| match get(name) {
        Some(value) => value
            .trim()
            .parse::<f64>()
            .map_err(|_| ApiConfigError::InvalidRateLimit { name }),
        None => Ok(default),
    };
    let rate = number(rate_name, default_rate)?;
    let burst = number(burst_name, default_burst)?;
    RateLimit::new(rate, burst).map_err(|_| ApiConfigError::InvalidRateLimit { name: rate_name })
}

pub fn app(state: AppState) -> Router {
    app_with_request_timeout(state, crate::transport::REQUEST_TIMEOUT)
}

/// The router whose requests end within `request_timeout`; the server uses
/// [`transport::REQUEST_TIMEOUT`]. Asynchronous admission publishes until shortly before it.
pub fn app_with_request_timeout(state: AppState, request_timeout: Duration) -> Router {
    compose_app(state, request_timeout, None)
}

/// The server's router: [`app_with_request_timeout`] with the process's request-rate limits
/// enforced inside the transport middleware, so a `429` carries CORS, request and correlation
/// headers and its trace span like any other response.
pub fn app_with_rate_limits(
    state: AppState,
    request_timeout: Duration,
    rate_limit: RateLimit,
    address_suggestions_rate_limit: RateLimit,
) -> Router {
    compose_app(
        state,
        request_timeout,
        Some(rate_limit::RateLimits::new(
            rate_limit,
            address_suggestions_rate_limit,
        )),
    )
}

fn compose_app(
    state: AppState,
    request_timeout: Duration,
    rate_limits: Option<rate_limit::RateLimits>,
) -> Router {
    let health_routes = Router::new()
        .route("/v1/health", get(readiness::health))
        .route("/v1/ready", get(readiness::ready))
        .with_state(Arc::clone(&state.readiness));
    let mut routes = health_routes;

    if let Some(products) = state.product_listings {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/product-listings",
                    get(product_listings::search_products::get_products),
                )
                .route(
                    "/v1/product-listings/{product_listing_id}",
                    get(product_listings::get_product_by_id::get_product_by_id),
                )
                .route(
                    "/v1/product-listings/by-slug/{product_listing_title_slug_id}",
                    get(product_listings::get_product_by_title_slug::get_product_by_title_slug),
                )
                .route(
                    "/v1/product-listings/{product_listing_id}/history",
                    get(product_listings::get_product_listing_history::get_product_listing_history_by_id),
                )
                .route(
                    "/v1/product-listings/{product_listing_id}/similar",
                    get(product_listings::get_similar_products::get_similar_products_by_id),
                )
                .with_state(products),
        );
    }

    if let Some(webhooks) = state.webhooks {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/webhooks/woocommerce/{listing_source_id}",
                    post(webhooks::post_woocommerce::post_woocommerce),
                )
                .with_state(webhooks),
        );
    }

    if let Some(webhooks) = state.shopify_webhooks {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/webhooks/shopify",
                    post(webhooks::post_shopify::post_shopify).layer(
                        tower_http::limit::RequestBodyLimitLayer::new(
                            crate::transport::MAX_SHOPIFY_WEBHOOK_BODY_BYTES,
                        ),
                    ),
                )
                .with_state(webhooks),
        );
    }

    if let Some(webhooks) = state.loops_webhooks {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/webhooks/loops",
                    post(webhooks::post_loops::post_loops).layer(
                        tower_http::limit::RequestBodyLimitLayer::new(
                            crate::transport::MAX_LOOPS_WEBHOOK_BODY_BYTES,
                        ),
                    ),
                )
                .with_state(webhooks),
        );
    }

    if let Some(post_confirmation) = state.cognito_post_confirmation {
        routes = routes.merge(internal::post_confirmation_routes(post_confirmation));
    }

    if let Some(pre_sign_up) = state.cognito_pre_sign_up {
        routes = routes.merge(internal::pre_sign_up_routes(pre_sign_up));
    }

    if let Some(webhooks) = state.stripe_webhooks {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/webhooks/stripe",
                    post(webhooks::post_stripe::post_stripe).layer(
                        tower_http::limit::RequestBodyLimitLayer::new(
                            crate::transport::MAX_STRIPE_WEBHOOK_BODY_BYTES,
                        ),
                    ),
                )
                .with_state(webhooks),
        );
    }

    if let Some(partner_product_listings) = state.partner_product_listings {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/listing-sources/{listingSourceId}/product-listings",
                    post(partner_product_listings::create_products::create_products)
                        .patch(partner_product_listings::update_products::update_products)
                        .put(partner_product_listings::upsert_products::upsert_products)
                        .delete(partner_product_listings::delete_products::delete_products),
                )
                .with_state(partner_product_listings),
        );
    }

    if let Some(management) = state.partner_product_listing_management {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/listing-sources/{listingSourceId}/product-listings",
                    get(partner_product_listings::management::list_partner_product_listings),
                )
                .route(
                    "/v1/listing-sources/{listingSourceId}/product-listings/{productListingId}",
                    get(partner_product_listings::management::get_partner_product_listing)
                        .patch(partner_product_listings::management::update_partner_product_listing)
                        .delete(partner_product_listings::management::withdraw_partner_product_listing),
                )
                .route(
                    "/v1/listing-sources/{listingSourceId}/product-listings/{productListingId}/restore",
                    post(partner_product_listings::management::restore_partner_product_listing),
                )
                .layer(axum::middleware::map_response(product_listing_management::no_store))
                .with_state(management),
        );
    }

    if let Some(async_partner_product_listings) = state.async_partner_product_listings {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/listing-sources/{listingSourceId}/product-listings/async",
                    post(partner_product_listings::async_create_products::create_products)
                        .patch(partner_product_listings::async_update_products::update_products)
                        .put(partner_product_listings::async_upsert_products::upsert_products)
                        .delete(partner_product_listings::async_delete_products::delete_products),
                )
                .with_state(async_partner_product_listings),
        );
    }

    if let Some(public_auctions) = state.public_auctions {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/auctions",
                    get(auctions::public_auctions::list_public_auctions),
                )
                .route(
                    "/v1/auctions/{auction_id}",
                    get(auctions::public_auctions::get_public_auction),
                )
                .route(
                    "/v1/auctions/{auction_id}/product-listings",
                    get(auctions::public_auctions::get_auction_catalogue),
                )
                .with_state(public_auctions),
        );
    }

    if let Some(admin_product_listings) = state.admin_product_listings {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/product-listings",
                    get(admin_product_listings::search_admin_product_listings),
                )
                .route(
                    "/v1/admin/product-listings/{product_listing_id}",
                    get(admin_product_listings::get_admin_product_listing)
                        .patch(admin_product_listings::update_admin_product_listing)
                        .delete(admin_product_listings::withdraw_admin_product_listing),
                )
                .route(
                    "/v1/admin/product-listings/{product_listing_id}/restore",
                    post(admin_product_listings::restore_admin_product_listing),
                )
                .layer(axum::middleware::map_response(
                    admin_product_listings::no_store,
                ))
                .with_state(admin_product_listings),
        );
    }

    if let Some(auctions) = state.auctions {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/auctions",
                    get(auctions::search_admin_auctions::search_admin_auctions)
                        .post(auctions::create_auction::create_auction),
                )
                .route(
                    "/v1/admin/auctions/{auction_id}",
                    get(auctions::get_auction::get_auction)
                        .patch(auctions::update_auction::update_auction),
                )
                .with_state(auctions),
        );
    }

    if let Some(admin_overview) = state.admin_overview {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/overview",
                    get(admin_overview::get_admin_overview),
                )
                .route(
                    "/v1/admin/listing-sources/overview",
                    get(admin_overview::get_admin_listing_source_overview),
                )
                .route(
                    "/v1/admin/product-listings/overview",
                    get(admin_overview::get_admin_product_listing_overview),
                )
                .route(
                    "/v1/admin/users/overview",
                    get(admin_overview::get_admin_user_overview),
                )
                .route(
                    "/v1/admin/search-filters/overview",
                    get(admin_overview::get_admin_search_filter_overview),
                )
                .route(
                    "/v1/admin/watchlist/overview",
                    get(admin_overview::get_admin_watchlist_overview),
                )
                .with_state(admin_overview),
        );
    }

    if let Some(public_overview) = state.public_overview {
        routes = routes.merge(
            Router::new()
                .route("/v1/overview", get(public_overview::get_public_overview))
                .with_state(public_overview),
        );
    }

    if let Some(listing_sources) = state.listing_sources {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/listing-sources/{listing_source_id}",
                    get(listing_sources::get_listing_source::get_listing_source)
                        .patch(listing_sources::update_listing_source::update_listing_source)
                        .delete(listing_sources::delete_listing_source::delete_listing_source),
                )
                .route(
                    "/v1/listing-sources/{listing_source_id}/ingestion-configurations/woocommerce",
                    axum::routing::put(listing_sources::put_ingestion_configuration::put_woocommerce_configuration),
                )
                .route(
                    "/v1/listing-sources/{listing_source_id}/ingestion-configurations/shopify",
                    axum::routing::put(listing_sources::put_ingestion_configuration::put_shopify_configuration),
                )
                .route(
                    "/v1/listing-sources",
                    get(listing_sources::search_public_listing_sources::search_public_listing_sources),
                )
                .route(
                    "/v1/listing-sources/coverage",
                    get(listing_sources::get_public_listing_source_coverage::get_public_listing_source_coverage),
                )
                .route(
                    "/v1/listing-sources/by-slug/{listing_source_slug_id}",
                    get(listing_sources::get_listing_source_by_slug::get_listing_source_by_slug),
                )
                .route(
                    "/v1/me/listing-sources",
                    get(listing_sources::list_my_listing_sources::list_my_listing_sources),
                )
                .route(
                    "/v1/admin/listing-sources",
                    get(listing_sources::search_listing_sources::search_listing_sources)
                        .post(listing_sources::create_listing_source::create_listing_source),
                )
                .with_state(listing_sources),
        );
    }

    if let Some(suggestions) = state.address_suggestions {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/address-suggestions",
                    post(address_suggestions::suggest),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(suggestions),
        );
    }
    if let Some(addresses) = state.user_addresses {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/me/addresses",
                    get(users::addresses::list).post(users::addresses::create),
                )
                .route(
                    "/v1/me/addresses/{address_id}",
                    get(users::addresses::get)
                        .put(users::addresses::update)
                        .delete(users::addresses::delete),
                )
                .route(
                    "/v1/me/browsing-destination",
                    get(users::addresses::get_destination).put(users::addresses::set_destination),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(addresses),
        );
    }
    if let Some(delivery) = state.product_listing_delivery {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/listing-sources/{listing_source_id}/product-listings/by-source-id/{source_listing_id}/delivery",
                    get(partner_product_listings::delivery::get)
                        .patch(partner_product_listings::delivery::change),
                )
                .route(
                    "/v1/listing-sources/{listing_source_id}/product-listings/by-source-id/{source_listing_id}/delivery/async",
                    axum::routing::post(partner_product_listings::delivery::submit),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(delivery),
        );
    }

    if let Some(shipping) = state.shipping {
        routes = routes.merge(
            Router::new()
                .route("/v1/listing-sources/{listing_source_id}/shipping-profiles", get(shipping::list).post(shipping::create))
                .route("/v1/listing-sources/{listing_source_id}/shipping-profiles/{shipping_profile_id}", get(shipping::get).put(shipping::replace).delete(shipping::retire))
                .route("/v1/listing-sources/{listing_source_id}/shipping-profiles/{shipping_profile_id}/restore", axum::routing::post(shipping::restore))
                .route("/v1/listing-sources/{listing_source_id}/shipping-default", get(shipping::get_default).put(shipping::assign_default).delete(shipping::clear_default))
                .layer(axum::middleware::map_response(parties::locations::no_store_response))
                .with_state(shipping),
        );
    }
    if let Some(defaults) = state.source_location_defaults {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/listing-sources/{listing_source_id}/location-default",
                    get(listing_sources::location_default::get)
                        .put(listing_sources::location_default::assign)
                        .patch(listing_sources::location_default::change)
                        .delete(listing_sources::location_default::clear),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(defaults),
        );
    }
    if let Some(defaults) = state.admin_source_location_defaults {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/listing-sources/{listing_source_id}/location-default",
                    get(listing_sources::location_default::get)
                        .put(listing_sources::location_default::assign)
                        .patch(listing_sources::location_default::change)
                        .delete(listing_sources::location_default::clear),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(defaults),
        );
    }
    if let Some(estimates) = state.coverage_estimates {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/listing-source-estimates",
                    get(listing_sources::coverage_estimates::list),
                )
                .route(
                    "/v1/admin/listing-source-estimates/{country}",
                    axum::routing::put(listing_sources::coverage_estimates::replace)
                        .delete(listing_sources::coverage_estimates::remove_country),
                )
                .route(
                    "/v1/admin/listing-source-estimates/{country}/{listing_source_type}",
                    axum::routing::delete(listing_sources::coverage_estimates::remove_type),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(estimates),
        );
    }
    if let Some(locations) = state.party_locations {
        if let Some(discovery) = locations.discovery.clone() {
            routes = routes.merge(
                Router::new()
                    .route(
                        "/v1/party-locations",
                        get(parties::discover_locations::discover),
                    )
                    .with_state(discovery),
            );
        }
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/parties/{party_id}/locations",
                    get(parties::locations::list).post(parties::locations::create),
                )
                .route(
                    "/v1/parties/{party_id}/locations/{location_id}",
                    get(parties::locations::get).patch(parties::locations::update),
                )
                .route(
                    "/v1/parties/{party_id}/locations/{location_id}/lifecycle",
                    axum::routing::put(parties::locations::lifecycle),
                )
                .route("/v1/me/parties", get(parties::list_managed_parties::list))
                .route(
                    "/v1/admin/parties/{party_id}/location-managers",
                    get(parties::list_location_managers::list),
                )
                .route(
                    "/v1/admin/parties/{party_id}/location-managers/{user_id}",
                    axum::routing::put(parties::locations::grant),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(locations),
        );
    }
    if let Some(resolutions) = state.party_location_resolutions {
        use parties::location_resolutions as review;
        routes = routes.merge(
            Router::new()
                .route("/v1/admin/party-location-resolutions", get(review::list))
                .route(
                    "/v1/admin/parties/{party_id}/locations/{location_id}/resolution",
                    get(review::inspect),
                )
                .route(
                    "/v1/admin/parties/{party_id}/locations/{location_id}/resolution/request",
                    post(review::request),
                )
                .route(
                    "/v1/admin/parties/{party_id}/locations/{location_id}/resolution/accept-candidate",
                    post(review::accept_candidate),
                )
                .route(
                    "/v1/admin/parties/{party_id}/locations/{location_id}/resolution/retry",
                    post(review::retry),
                )
                .layer(axum::middleware::map_response(
                    parties::locations::no_store_response,
                ))
                .with_state(resolutions),
        );
    }
    if let Some(parties) = state.parties {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/admin/parties",
                    get(parties::search_parties::search_parties)
                        .post(parties::create_party::create_party),
                )
                .route(
                    "/v1/admin/parties/{party_id}",
                    get(parties::get_party::get_party)
                        .patch(parties::update_party::update_party)
                        .delete(parties::delete_party::delete_party),
                )
                .with_state(parties),
        );
    }

    if let Some(users) = state.users {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/me/account",
                    get(users::account::get_me).patch(users::account::patch_me),
                )
                .route("/v1/me", delete(users::account::delete_me))
                .route(
                    "/v1/me/access-tokens",
                    get(users::access_tokens::list_access_tokens)
                        .post(users::access_tokens::post_access_token)
                        .patch(users::access_tokens::patch_access_token)
                        .delete(users::access_tokens::delete_access_tokens),
                )
                .route(
                    "/v1/me/access-tokens/{access_token_id}",
                    get(users::access_tokens::get_access_token)
                        .delete(users::access_tokens::delete_access_token),
                )
                .route("/v1/admin/users", get(users::admin_users::search_users))
                .route(
                    "/v1/admin/users/{user_id}",
                    get(users::admin_users::get_user)
                        .patch(users::admin_users::patch_admin_user)
                        .delete(users::admin_users::delete_admin_user),
                )
                .route(
                    "/v1/admin/users/{user_id}/suspension",
                    axum::routing::put(users::suspend_user::suspend_user)
                        .delete(users::unsuspend_user::unsuspend_user),
                )
                .route(
                    "/v1/admin/users/{user_id}/sessions/revoke",
                    post(users::revoke_user_sessions::revoke_user_sessions),
                )
                .route(
                    "/v1/admin/users/{user_id}/access-tokens",
                    get(users::access_tokens::list_admin_access_tokens)
                        .delete(users::access_tokens::delete_admin_access_tokens),
                )
                .route(
                    "/v1/admin/users/{user_id}/access-tokens/{access_token_id}",
                    delete(users::access_tokens::delete_admin_access_token),
                )
                .with_state(users),
        );
    }

    if let Some(watchlist) = state.watchlist {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/me/watchlist",
                    get(watchlist::list::list_watchlist).post(watchlist::create::post_watchlist),
                )
                .route(
                    "/v1/me/watchlist/{product_listing_id}",
                    patch(watchlist::update::patch_watchlist)
                        .delete(watchlist::delete::delete_watchlist),
                )
                .with_state(watchlist),
        );
    }

    if let Some(search_filters) = state.search_filters {
        routes = routes.merge(search_filters::router(search_filters));
    }

    if let Some(admin_search_filters) = state.admin_search_filters {
        routes = routes.merge(search_filters::admin_router(admin_search_filters));
    }

    if let Some(notifications) = state.notifications {
        routes = routes.merge(notifications::router(notifications));
    }

    if let Some(billing) = state.billing {
        routes = routes.merge(
            Router::new()
                .route("/v1/me/billing/checkout", post(billing::checkout))
                .route("/v1/me/billing/portal", post(billing::portal))
                .route("/v1/me/billing/manage", post(billing::manage))
                .with_state(billing),
        );
    }

    if let Some(newsletter) = state.newsletter {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/newsletter-subscriptions",
                    axum::routing::put(newsletter::put::put_newsletter_subscription),
                )
                .route(
                    "/v1/newsletter-subscriptions/confirm",
                    post(newsletter::confirm::confirm_newsletter_subscription),
                )
                .with_state(newsletter),
        );
    }

    if let Some(content_notices) = state.content_notices {
        routes = routes.merge(content_notices::router(content_notices));
    }

    if let Some(partnership_applications) = state.partnership_applications {
        routes = routes.merge(partnership_applications::router(partnership_applications));
    }

    if let Some(partnerships) = state.partnerships {
        routes = routes.merge(partnerships::router(partnerships));
    }

    // Every bearer-authenticated route above accepts Aura access tokens; only issuing a personal
    // access token and disconnecting an OAuth client then refuse them for a Cognito session.
    // OAuth protocol and first-party consent routes, merged below, keep their own credential
    // semantics and get no Aura challenge.
    if let Some(discovery) = &state.agent_discovery {
        let challenge =
            agent_discovery::protected_resource::BearerChallenge::new(discovery.resource_policy);
        routes = routes.layer(axum::middleware::map_response(move |response| {
            agent_discovery::protected_resource::add_bearer_challenge(challenge.clone(), response)
        }));
    }
    if let Some(oauth) = state.oauth {
        routes = routes.merge(oauth_routes(oauth));
    }
    if let Some(discovery) = state.agent_discovery {
        routes = routes.merge(agent_discovery_routes(discovery));
    }
    if let Some(limits) = rate_limits {
        routes = routes.layer(axum::middleware::from_fn_with_state(
            limits,
            rate_limit::enforce,
        ));
    }

    with_transport_middleware(routes, request_timeout)
}

fn oauth_routes(oauth: OAuthState) -> Router {
    Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::discovery::discovery),
        )
        .route(
            "/v1/admin/oauth-clients",
            get(oauth::list_clients::list_clients).post(oauth::create_client::create_client),
        )
        .route(
            "/v1/admin/oauth-clients/{client_id}",
            get(oauth::get_client::get_client)
                .patch(oauth::update_client::update_client)
                .delete(oauth::delete_client::delete_client),
        )
        .route(
            "/v1/oauth/metadata-document-clients",
            get(oauth::get_metadata_document_consent_client::get_metadata_document_consent_client),
        )
        .route(
            "/v1/oauth/clients/{client_id}",
            get(oauth::get_consent_client::get_consent_client),
        )
        .route("/v1/oauth/authorize", get(oauth::authorize::authorize))
        .route("/v1/oauth/token", post(oauth::token::token))
        .route(
            "/v1/oauth/tokens/by-third-party-code/{third_party_code}",
            get(oauth::token_by_third_party_code::token_by_third_party_code),
        )
        .route("/v1/oauth/revoke", post(oauth::revoke::revoke))
        .route("/v1/oauth/introspect", post(oauth::introspect::introspect))
        .with_state(oauth)
}

fn agent_discovery_routes(discovery: agent_discovery::AgentDiscoveryState) -> Router {
    Router::new()
        // Literal paths: the infrastructure route contract reads them from this source.
        .route(
            "/.well-known/oauth-protected-resource",
            get(agent_discovery::protected_resource::get_protected_resource_metadata),
        )
        .route(
            "/.well-known/api-catalog",
            get(agent_discovery::api_catalog::get_api_catalog)
                .head(agent_discovery::api_catalog::get_api_catalog),
        )
        .route(
            "/v1/site-discovery/ai-catalog.json",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .route(
            "/v1/site-discovery/poppy.json",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .route(
            "/v1/site-discovery/agent-skills/index.json",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .route(
            "/v1/site-discovery/agent-skills/{skill_name}/SKILL.md",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .route(
            "/v1/site-discovery/auth.md",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .route(
            "/v1/site-discovery/oauth/webmcp-client.json",
            get(site_documents::get_site_document).head(site_documents::get_site_document),
        )
        .with_state(discovery)
}

pub async fn app_state_from_env() -> Result<AppState, ApiStateError> {
    let config = ApiConfig::from_env().map_err(ApiStateError::Config)?;
    app_state_from_config(&config).await
}

async fn app_state_from_config(config: &ApiConfig) -> Result<AppState, ApiStateError> {
    let runtime = Runtime::from_env().await?;
    app_state_from_config_and_runtime(config, &runtime).await
}

/// Autocomplete gets its own bounded client: one attempt within 1.5 seconds, because the next
/// keystroke is the retry, and only the reviewed Frankfurt endpoint.
async fn address_suggester() -> Result<AmazonLocationAddressSuggester, ApiStateError> {
    let config = aws_config::defaults(BehaviorVersion::latest())
        .region(aws_config::Region::new(geo_amazon_location::REGION))
        .load()
        .await;
    let bounds =
        AmazonLocationConfig::new(Duration::from_millis(1500), Duration::from_millis(1500), 1)
            .map_err(|e| ApiStateError::AddressSuggestions(Box::new(e)))?;
    AmazonLocationAddressSuggester::new(aws_sdk_geoplaces::Client::new(&config), bounds)
        .map_err(|e| ApiStateError::AddressSuggestions(Box::new(e)))
}

async fn app_state_from_config_and_runtime(
    config: &ApiConfig,
    runtime: &Runtime,
) -> Result<AppState, ApiStateError> {
    let pool = runtime.postgres_pool().clone();
    let public_listing_sources = runtime.public_listing_sources();
    let aws_client_config = aws_config::defaults(BehaviorVersion::latest()).load().await;
    let ingestion_dependencies =
        aura_historia_runtime::ProductListingIngestionDependencies::from_postgres(pool.clone());
    let cognito_session_revoker = CognitoUserSessionRevoker::new(
        aws_sdk_cognitoidentityprovider::Client::new(&aws_client_config),
        config.cognito_user_pool_id(),
    );
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let product_listing_history = runtime.public_product_listing_history();
    let listing_dependencies = ProductListingDependencies::from_env(&config.product_listings)?;
    let opensearch_client = listing_dependencies.opensearch.clone();
    let embeddings = Arc::clone(&listing_dependencies.embeddings);
    let search_intent_translator = aura_historia_runtime::search_intent_translator_from_env()?;
    let saved_search_previews = runtime.saved_search_previews(
        &listing_dependencies,
        SavedSearchPreviewDependencies::from_config(
            config.saved_search_previews(),
            Arc::clone(&search_intent_translator),
        )
        .map_err(ApiConfigError::SavedSearchPreviews)?,
    );

    let get_admin_overview = GetAdminOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_listing_source_overview = GetAdminListingSourceOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminListingSourceOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_product_listing_overview = GetAdminProductListingOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminProductListingOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_user_overview = GetAdminUserOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminUserOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_search_filter_overview = GetAdminSearchFilterOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminSearchFilterOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_watchlist_overview = GetAdminWatchlistOverviewHandler::new(
        unit_of_work.clone(),
        SqlxAdminWatchlistOverviewReaderFactory::new(),
        SqlxAdminDailyStatisticsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let public_overview = runtime.public_overview();
    let create_auction = CreateAuctionHandler::new(
        unit_of_work.clone(),
        SqlxAuctionRepositoryFactory::new(),
        SqlxAuctionEventAppenderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let get_auction = GetAuctionHandler::new(
        SqlxAuctionDetailsReader::new(pool.clone()),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let search_admin_auctions = SearchAdminAuctionsHandler::new(
        SqlxAdminAuctionSearchReader::new(pool.clone()),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let admin_product_listing_reader = SqlxAdminProductListingReader::new(pool.clone());
    let get_admin_product_listing = GetAdminProductListingHandler::new(
        admin_product_listing_reader.clone(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let search_admin_product_listings = SearchAdminProductListingsHandler::new(
        admin_product_listing_reader,
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let admin_search_filter_listing_sources: Arc<
        dyn listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::GetPublicListingSourcesByIdsUseCase,
    > = Arc::new(
        listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::GetPublicListingSourcesByIdsHandler::new(
            unit_of_work.clone(),
            listing_source_postgres::SqlxPublicListingSourceDetailsReaderFactory::new(),
        ),
    );
    let admin_search_filter_reader =
        search_filter_postgres::SqlxSearchFilterReader::new(pool.clone());
    let get_admin_search_filter =
        search_filter_service::use_cases::GetAdminSearchFilterHandler::new(
            admin_search_filter_reader.clone(),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
            Arc::clone(&admin_search_filter_listing_sources),
        );
    let search_admin_search_filters =
        search_filter_service::use_cases::SearchAdminSearchFiltersHandler::new(
            admin_search_filter_reader,
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
            admin_search_filter_listing_sources,
        );
    let admin_product_listing_mutations = Arc::new(AdminProductListingMutationHandler::new(
        unit_of_work.clone(),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        auction_postgres::SqlxAuctionReferenceValidatorFactory::new(),
    ));
    let public_auctions = runtime.public_auctions();
    let address_book = runtime.private_addresses();
    let update_auction = UpdateAuctionHandler::new(
        unit_of_work.clone(),
        SqlxAuctionRepositoryFactory::new(),
        SqlxAuctionEventAppenderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let create_listing_source = CreateListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let get_listing_source = GetListingSourceHandler::new(
        SqlxListingSourceReaders::new(pool.clone()),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let update_listing_source = UpdateListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let delete_listing_source = DeleteListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let partner_management = runtime.partner_listing_management();
    let search_listing_sources = SearchListingSourcesHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceSearchReaderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let get_own_user = runtime.user_profile().get.clone();
    let stripe_billing = StripeBillingClient::new(config.stripe_billing().clone())
        .map_err(ApiStateError::StripeBilling)?;
    let billing_prices = config.billing_prices().clone();
    let stripe_webhooks = StripeWebhooksState::new(
        Arc::new(
            StripeSubscriptionWebhookVerifier::new(config.stripe_webhook_signing_secret())
                .map_err(|_| {
                    ApiStateError::Config(ApiConfigError::InvalidStripeWebhookSigningSecret)
                })?,
        ),
        Arc::new(ApplyStripeSubscriptionHandler::new(
            unit_of_work.clone(),
            SqlxUserRepositoryFactory::new(),
            SqlxUserTierEntitlementsFactory::new(),
            SqlxStripeSubscriptionEventStoreFactory,
            StripeSubscriptionReader::new(
                config.stripe_billing().api_key.clone(),
                config.stripe_subscription_products().pro.clone(),
                config.stripe_subscription_products().ultimate.clone(),
            )
            .map_err(ApiStateError::StripeSubscriptionReader)?,
        )),
    );
    let admin_get_user = AdminGetUserHandler::new(
        unit_of_work.clone(),
        SqlxUserAccountReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let search_users = SearchUsersHandler::new(
        unit_of_work.clone(),
        SqlxUserSearchReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let create_party = CreatePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let get_party = GetPartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        party_postgres::SqlxPartyPartnershipReaderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let update_party = UpdatePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        party_postgres::SqlxPartyPartnershipReaderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let delete_party = DeletePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let search_parties = SearchPartiesHandler::new(
        unit_of_work.clone(),
        SqlxPartySearchReaderFactory::new(),
        CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
    );
    let update_user_profile = runtime.user_profile().update.clone();
    let admin_update_user_profile = UpdateUserProfileHandler::new_admin_only(
        unit_of_work.clone(),
        SqlxUserRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let change_user_role = ChangeUserRoleHandler::new(
        unit_of_work.clone(),
        SqlxUserRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let change_user_tier = ChangeUserTierHandler::new(
        unit_of_work.clone(),
        SqlxUserRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
        SqlxUserTierEntitlementsFactory::new(),
    );
    let delete_user = DeleteUserHandler::new(
        unit_of_work.clone(),
        SqlxMarketingConsentIntentRepository::new(),
        SqlxUserAdminReaderFactory::new(),
        user_postgres::SqlxUserIdentityDeletionStoreFactory,
    );
    let admin_delete_user = DeleteUserHandler::new_admin_only(
        unit_of_work.clone(),
        SqlxMarketingConsentIntentRepository::new(),
        SqlxUserAdminReaderFactory::new(),
        user_postgres::SqlxUserIdentityDeletionStoreFactory,
    );
    let newsletter_challenges = SqlxNewsletterConfirmationChallengesRepository::new();
    let newsletter_email_sender = SesNewsletterConfirmationEmailSender::new(
        aws_sdk_sesv2::Client::new(&aws_client_config),
        config.newsletter_confirmation_email().clone(),
    )
    .map_err(ApiStateError::NewsletterConfirmationTemplates)?;
    let request_newsletter_subscription = RequestNewsletterSubscriptionHandler::new(
        unit_of_work.clone(),
        newsletter_challenges,
        SqlxNewsletterProfileReader::new(pool.clone()),
        newsletter_email_sender,
        user_service::ports::OsNewsletterConfirmationTokenGenerator,
        user_service::ports::SystemNewsletterConfirmationClock,
    );
    let confirm_newsletter_subscription = ConfirmNewsletterSubscriptionHandler::new(
        unit_of_work.clone(),
        SqlxNewsletterConfirmationChallengesRepository::new(),
        SqlxMarketingConsentIntentRepository::new(),
        user_service::ports::SystemNewsletterConfirmationClock,
    );
    let loops_consent_provider = LoopsMarketingEmailConsentWriter::new(config.loops().clone())
        .map_err(|_| ApiStateError::LoopsClient)?;
    let loops_webhook_target_list_id =
        NewsletterWebhookMailingListId::new(config.loops().newsletter_list_id().to_owned())
            .ok_or(ApiStateError::LoopsWebhookListConfiguration)?;
    let apply_loops_preference_event = ApplyLoopsPreferenceEventHandler::new(
        unit_of_work.clone(),
        SqlxMarketingConsentIntentRepository::new(),
        SqlxLoopsWebhookReceiptRepository::new(),
        loops_consent_provider,
        loops_webhook_target_list_id,
    );
    let submit_partnership_application = SubmitPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
    );
    let list_own_partnership_applications = ListOwnPartnershipApplicationsHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationReaderFactory::new(),
    );
    let get_own_partnership_application = GetOwnPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
    );
    let withdraw_partnership_application = WithdrawPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
    );
    let list_admin_partnership_applications = ListAdminPartnershipApplicationsHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let list_admin_content_notices = ListAdminContentNoticesHandler::new(
        unit_of_work.clone(),
        SqlxContentNoticeAdminSearchReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_content_notice = GetAdminContentNoticeHandler::new(
        unit_of_work.clone(),
        SqlxContentNoticeDetailsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let list_admin_partnerships = ListAdminPartnershipsHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipSearchReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_partnership = GetAdminPartnershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipDetailsReaderFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let dissolve_partnership = DissolvePartnershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let grant_partnership_membership = GrantPartnershipMembershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxUserAccountReaderFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let revoke_partnership_membership = RevokePartnershipMembershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxUserAccountReaderFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let grant_partnership_listing_source = GrantPartnershipListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let revoke_partnership_listing_source = RevokePartnershipListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let get_partnership_application = GetPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let mark_partnership_application_in_review = MarkPartnershipApplicationInReviewHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
    );
    let approve_partnership_application = ApprovePartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        SqlxPartyRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
        NotificationCreationCoordinatorFactory::new(
            SqlxNotificationRepositoryFactory::new(),
            InitialExternalDeliveryPlanReaderFactory,
            SqlxNotificationDeliveryIntentRepositoryFactory::new(),
        ),
    );
    let reject_partnership_application = RejectPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        SqlxPartyRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxUserAdminReaderFactory::new(),
        NotificationCreationCoordinatorFactory::new(
            SqlxNotificationRepositoryFactory::new(),
            InitialExternalDeliveryPlanReaderFactory,
            SqlxNotificationDeliveryIntentRepositoryFactory::new(),
        ),
    );
    let public_product_listings = runtime.public_product_listings(listing_dependencies);
    let partner_batches = runtime.partner_product_listing_batches();
    let partner_ingestion = runtime.partner_product_listing_ingestion(ingestion_dependencies);
    let submit_product_listing_ingestion = partner_ingestion.submit.clone();
    let authorize_woocommerce_product = AuthorizeProductListingRawCaptureHandler::new(
        unit_of_work.clone(),
        SqlxPartnerProductListingAuthorizerFactory::new(),
    );
    let intake_woocommerce_product = WoocommerceWebhookIntake::new(
        SqlxListingSourceReaders::new(pool.clone()),
        SqlxListingSourceReaders::new(pool.clone()),
        Arc::clone(&submit_product_listing_ingestion),
        authorize_woocommerce_product,
    );
    let process_shopify_product = ProcessShopifyProductListingHandler::new(
        SqlxListingSourceReaders::new(pool.clone()),
        Arc::clone(&partner_ingestion.submit_internal),
        ShopifyProductPayloadDecoder,
        SystemShopifyWebhookClock,
    );
    let access_token_use_case =
        AuthenticateAccessTokenHandler::new(SqlxAccessTokenAuthenticationReader::new(pool.clone()));
    let resolve_cognito_user =
        ResolveCognitoUserHandler::new(SqlxCognitoUserIdentityReader::new(pool.clone()));
    let authenticate_user =
        AuthenticateUserHandler::new(SqlxUserAuthenticationReader::new(pool.clone()));
    let jwks_client = reqwest::Client::builder()
        .connect_timeout(JWKS_CONNECT_TIMEOUT)
        .timeout(JWKS_REQUEST_TIMEOUT)
        .build()
        .map_err(ApiStateError::JwksClient)?;
    let authenticator = compose_authenticator(
        config,
        ReqwestJwksProvider::new(jwks_client),
        resolve_cognito_user,
        AuraAccessTokenAuthenticator::new(access_token_use_case),
        authenticate_user,
        Arc::clone(runtime.user_activity()),
    )
    .map_err(ApiStateError::CognitoJwt)?;
    let notifications = runtime.notifications();
    let notifications_state = NotificationsState::new(
        notifications.list.clone(),
        notifications.update_notification_seen.clone(),
        notifications.update_notifications_seen.clone(),
        notifications.update_all_notifications_seen.clone(),
        notifications.delete_notification.clone(),
        notifications.delete_notifications.clone(),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let billing_state = BillingState::new(
        Arc::new(CreateBillingCheckoutSessionHandler::new(
            GetOwnUserHandler::new(unit_of_work.clone(), SqlxUserAccountReaderFactory::new()),
            AssociateUserStripeCustomerIdHandler::new(
                unit_of_work.clone(),
                SqlxUserRepositoryFactory::new(),
            ),
            stripe_billing.clone(),
            stripe_billing.clone(),
            billing_prices.clone(),
        )),
        Arc::new(CreateBillingPortalSessionHandler::new(
            GetOwnUserHandler::new(unit_of_work.clone(), SqlxUserAccountReaderFactory::new()),
            stripe_billing.clone(),
        )),
        Arc::new(CreateBillingManagementSessionHandler::new(
            GetOwnUserHandler::new(unit_of_work.clone(), SqlxUserAccountReaderFactory::new()),
            AssociateUserStripeCustomerIdHandler::new(
                unit_of_work.clone(),
                SqlxUserRepositoryFactory::new(),
            ),
            stripe_billing.clone(),
            stripe_billing.clone(),
            stripe_billing,
            billing_prices,
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let partner_product_listing_management_state = state::PartnerProductListingManagementState::new(
        partner_management.get.clone(),
        partner_management.list.clone(),
        partner_management.update.clone(),
        partner_management.withdraw.clone(),
        partner_management.restore.clone(),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let async_partner_product_listings_state = AsyncPartnerProductListingsState::new(
        Arc::clone(&submit_product_listing_ingestion)
            as Arc<
                dyn product_listing_service::use_cases::SubmitPartnerProductListingIngestionUseCase,
            >,
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let partner_product_listings_state = PartnerProductListingsState::new(
        partner_batches.batches.clone(),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let listing_sources_state = ListingSourcesState::new(
        Arc::new(create_listing_source),
        Arc::new(get_listing_source),
        Arc::new(update_listing_source),
        partner_management.sources.clone(),
        Arc::new(search_listing_sources),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    )
    .with_ingestion_configuration(partner_ingestion.put_configuration.clone())
    .with_public_reads(
        Arc::clone(&public_listing_sources.search),
        Arc::clone(&public_listing_sources.get_by_slug),
        Arc::clone(&public_listing_sources.coverage),
        config.public_listing_source_read_budget(),
    )
    .with_delete(Arc::new(delete_listing_source));
    use party_postgres::SqlxPartyLocationAccessFactory;
    use party_service::use_cases::party_locations::*;
    let location_admin =
        || CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new());
    let party_locations_state = state::PartyLocationsState {
        list_managers: Arc::new(ListPartyLocationManagersHandler::new(
            unit_of_work.clone(),
            party_postgres::SqlxPartyLocationManagerReaderFactory,
            SqlxPartyLocationAccessFactory,
            location_admin(),
        )),
        list_managed: Arc::new(ListManagedPartiesHandler::new(
            unit_of_work.clone(),
            party_postgres::SqlxManagedPartyReaderFactory,
        )),
        discovery: Some(Arc::clone(&runtime.public_party_locations().discover)),
        create: Arc::clone(&runtime.party_locations().create),
        update: Arc::clone(&runtime.party_locations().update),
        lifecycle: Arc::clone(&runtime.party_locations().lifecycle),
        grant: Arc::new(GrantPartyLocationManagementHandler::new(
            unit_of_work.clone(),
            SqlxPartyLocationAccessFactory,
            location_admin(),
        )),
        get: Arc::clone(&runtime.party_locations().get),
        list: Arc::clone(&runtime.party_locations().list),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    use party_service::use_cases::party_location_resolution::*;
    let party_location_resolutions_state = state::PartyLocationResolutionsState {
        manage: Arc::new(ManagePartyLocationResolutionHandler::new_admin_only(
            unit_of_work.clone(),
            party_postgres::SqlxPartyLocationRepositoryFactory,
            SqlxPartyLocationAccessFactory,
            location_admin(),
        )),
        list: Arc::new(ListPartyLocationResolutionReviewsHandler::new(
            unit_of_work.clone(),
            party_postgres::SqlxPartyLocationResolutionReviewReaderFactory,
            SqlxPartyLocationAccessFactory,
            location_admin(),
        )),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    use listing_source_postgres::{
        SqlxLocationDefaultReaderFactory, SqlxLocationDefaultRepositoryFactory,
        SqlxSourceLocationAccessFactory,
    };
    use listing_source_service::use_cases::location_default::*;
    let product_listing_delivery_state =
        partner_product_listings::delivery::ProductListingDeliveryState {
            change: runtime.product_listing_delivery().change.clone(),
            get: runtime.product_listing_delivery().get.clone(),
            submit: submit_product_listing_ingestion,
            authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        };
    let shipping = runtime.shipping_management();
    let shipping_state = shipping::ShippingState {
        create: shipping.create.clone(),
        replace: shipping.replace.clone(),
        retire: shipping.retire.clone(),
        restore: shipping.restore.clone(),
        assign_default: shipping.assign_default.clone(),
        clear_default: shipping.clear_default.clone(),
        get: shipping.get.clone(),
        list: shipping.list.clone(),
        get_default: shipping.get_default.clone(),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    let source_location_defaults_state = state::SourceLocationDefaultsState {
        assign: Arc::clone(&runtime.source_location_defaults().assign),
        clear: Arc::clone(&runtime.source_location_defaults().clear),
        change: Arc::clone(&runtime.source_location_defaults().change),
        get: Arc::clone(&runtime.source_location_defaults().get),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    let admin_source_location_defaults_state = state::SourceLocationDefaultsState {
        assign: Arc::new(AssignLocationDefaultHandler::new_admin_only(
            unit_of_work.clone(),
            SqlxLocationDefaultRepositoryFactory,
            SqlxSourceLocationAccessFactory,
        )),
        clear: Arc::new(ClearLocationDefaultHandler::new_admin_only(
            unit_of_work.clone(),
            SqlxLocationDefaultRepositoryFactory,
            SqlxSourceLocationAccessFactory,
        )),
        change: Arc::new(ChangeLocationDefaultApplicabilityHandler::new_admin_only(
            unit_of_work.clone(),
            SqlxLocationDefaultRepositoryFactory,
            SqlxSourceLocationAccessFactory,
        )),
        get: Arc::new(GetLocationDefaultHandler::new_admin_only(
            unit_of_work.clone(),
            SqlxLocationDefaultReaderFactory,
            SqlxSourceLocationAccessFactory,
        )),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    let coverage_estimates_state = {
        use listing_source_postgres::SqlxListingSourceCoverageEstimateFactory;
        use listing_source_service::use_cases::coverage_estimates::*;
        let admin =
            || CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new());
        state::CoverageEstimatesState {
            list: Arc::new(ListCoverageEstimatesHandler::new(
                unit_of_work.clone(),
                SqlxListingSourceCoverageEstimateFactory,
                admin(),
            )),
            replace: Arc::new(ReplaceCoverageEstimateHandler::new(
                unit_of_work.clone(),
                SqlxListingSourceCoverageEstimateFactory,
                admin(),
            )),
            remove: Arc::new(RemoveCoverageEstimateHandler::new(
                unit_of_work.clone(),
                SqlxListingSourceCoverageEstimateFactory,
                admin(),
            )),
            authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        }
    };
    let parties_state = PartiesState::new(
        Arc::new(create_party),
        Arc::new(get_party),
        Arc::new(search_parties),
        Arc::new(update_party),
        Arc::new(delete_party),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let users_state = UsersState {
        get_own_user,
        admin_get_user: Arc::new(admin_get_user),
        search_users: Arc::new(search_users),
        update_user_profile,
        admin_update_user_profile: Arc::new(admin_update_user_profile),
        change_user_role: Arc::new(change_user_role),
        change_user_tier: Arc::new(change_user_tier),
        delete_user: Arc::new(delete_user),
        admin_delete_user: Arc::new(admin_delete_user),
        suspend_user: Arc::new(SuspendUserHandler::new(
            unit_of_work.clone(),
            SqlxUserRepositoryFactory::new(),
            SqlxUserAdminReaderFactory::new(),
        )),
        unsuspend_user: Arc::new(UnsuspendUserHandler::new(
            unit_of_work.clone(),
            SqlxUserRepositoryFactory::new(),
            SqlxUserAdminReaderFactory::new(),
        )),
        revoke_user_sessions: Arc::new(RevokeUserSessionsHandler::new(
            unit_of_work.clone(),
            SqlxUserAdminReaderFactory::new(),
            SqlxUserCognitoIdentityRegistryFactory::new(),
            cognito_session_revoker,
        )),
        create_access_token: Arc::new(CreateAccessTokenHandler::new(
            unit_of_work.clone(),
            SqlxAccessTokenRepositoryFactory::new(),
        )),
        list_access_tokens: Arc::new(ListAccessTokensHandler::new(
            SqlxAccessTokenListReader::new(pool.clone()),
        )),
        admin_list_access_tokens: Arc::new(ListAdminAccessTokensHandler::new(
            unit_of_work.clone(),
            SqlxAdminAccessTokenListReaderFactory::new(),
            SqlxUserAdminReaderFactory::new(),
            SqlxUserAccountReaderFactory::new(),
        )),
        get_access_token: Arc::new(GetAccessTokenHandler::new(
            SqlxAccessTokenDetailsReader::new(pool.clone()),
        )),
        update_access_token: Arc::new(UpdateAccessTokenHandler::new(
            unit_of_work.clone(),
            SqlxAccessTokenRepositoryFactory::new(),
        )),
        delete_access_token: Arc::new(DeleteAccessTokenHandler::new(
            unit_of_work.clone(),
            SqlxAccessTokenRepositoryFactory::new(),
            SqlxUserAdminReaderFactory::new(),
        )),
        admin_delete_access_token: Arc::new(DeleteAccessTokenHandler::new_admin_only(
            unit_of_work.clone(),
            SqlxAccessTokenRepositoryFactory::new(),
            SqlxUserAdminReaderFactory::new(),
        )),
        admin_delete_access_tokens: Arc::new(DeleteAccessTokensHandler::new(
            unit_of_work.clone(),
            SqlxAccessTokenRepositoryFactory::new(),
            SqlxUserAdminReaderFactory::new(),
            SqlxUserAccountReaderFactory::new(),
        )),
        disconnect_oauth_client: Arc::new(DisconnectOAuthClientHandler::new(
            unit_of_work.clone(),
            SqlxAuthorizationCodeRepositoryFactory::new(),
            SqlxOAuthConnectionRepositoryFactory::new(),
            SqlxAccessTokenRepositoryFactory::new(),
        )),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    let saved_searches = runtime.saved_searches(Arc::clone(&embeddings), search_intent_translator);
    let search_filters_state = SearchFiltersState::new(
        Arc::clone(&saved_searches.list),
        Arc::clone(&saved_searches.create),
        Arc::clone(&saved_searches.get),
        Arc::clone(&saved_searches.update),
        Arc::clone(&saved_searches.delete),
        Arc::clone(&saved_searches.matches),
        Arc::clone(&saved_searches.feedback),
        Arc::clone(&saved_search_previews.preview),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let watchlist = runtime.watchlist();
    let watchlist_state = WatchlistState {
        list_watchlist: Arc::clone(&watchlist.list),
        watch_product: Arc::clone(&watchlist.add),
        update_watchlist_product: Arc::clone(&watchlist.update),
        unwatch_product: Arc::clone(&watchlist.remove),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    // One source per process, so authorization and consent share its document cache.
    let metadata_document_clients = MetadataDocumentClients::new(
        config.oauth_metadata_document_client_policy().clone(),
        HttpClientMetadataDocumentSource::new(),
    );
    let oauth_state = OAuthState {
        resource_policy: config.oauth_resource_policy(),
        metadata_document_client_policy: config.oauth_metadata_document_client_policy().clone(),
        create_client: Arc::new(CreateOAuthClientHandler::new(
            unit_of_work.clone(),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        )),
        list_clients: Arc::new(ListOAuthClientsHandler::new(
            SqlxOAuthClientListReader::new(pool.clone()),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        )),
        get_client: Arc::new(GetOAuthClientHandler::new(
            SqlxOAuthClientDetailsReader::new(pool.clone()),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        )),
        get_consent_client: Arc::new(GetOAuthConsentClientHandler::new(
            SqlxOAuthClientDetailsReader::new(pool.clone()),
        )),
        get_metadata_document_consent_client: Arc::new(
            GetMetadataDocumentConsentClientHandler::new(
                metadata_document_clients.clone(),
                SqlxOAuthConnectionGrantReader::new(pool.clone()),
            ),
        ),
        update_client: Arc::new(UpdateOAuthClientHandler::new(
            unit_of_work.clone(),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        )),
        delete_client: Arc::new(DeleteOAuthClientHandler::new(
            unit_of_work.clone(),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(unit_of_work.clone(), SqlxUserAdminReaderFactory::new()),
        )),
        authorize: Arc::new(AuthorizeHandler::new(
            unit_of_work.clone(),
            SqlxOAuthClientRepositoryFactory::new(),
            SqlxAuthorizationCodeRepositoryFactory::new(),
            SqlxOAuthConnectionRepositoryFactory::new(),
            metadata_document_clients,
            config.oauth_resource_policy(),
        )),
        token_by_authorization_code: Arc::new(TokenByAuthorizationCodeHandler::new(
            unit_of_work.clone(),
            TokenExchangeStores {
                clients: SqlxOAuthClientRepositoryFactory::new(),
                codes: SqlxAuthorizationCodeRepositoryFactory::new(),
                exchange_codes: SqlxThirdPartyExchangeCodeRepositoryFactory::new(),
                access_tokens: SqlxAccessTokenRepositoryFactory::new(),
                connections: SqlxOAuthConnectionRepositoryFactory::new(),
                refresh_token_families: SqlxRefreshTokenFamilyRepositoryFactory::new(),
            },
            config.oauth_metadata_document_client_credentials(),
            config.oauth_resource_policy(),
        )),
        token_by_refresh_token: Arc::new(TokenByRefreshTokenHandler::new(
            unit_of_work.clone(),
            SqlxOAuthConnectionRepositoryFactory::new(),
            SqlxRefreshTokenFamilyRepositoryFactory::new(),
            SqlxAccessTokenRepositoryFactory::new(),
            config.oauth_metadata_document_client_credentials(),
            config.oauth_resource_policy(),
        )),
        token_by_third_party_code: Arc::new(TokenByThirdPartyCodeHandler::new(
            unit_of_work.clone(),
            SqlxThirdPartyExchangeCodeRepositoryFactory::new(),
        )),
        revoke: Arc::new(RevokeTokenHandler::new(
            unit_of_work.clone(),
            RevocationStores {
                clients: SqlxOAuthClientRepositoryFactory::new(),
                access_tokens: SqlxAccessTokenRepositoryFactory::new(),
                connections: SqlxOAuthConnectionRepositoryFactory::new(),
                refresh_token_families: SqlxRefreshTokenFamilyRepositoryFactory::new(),
            },
            config.oauth_metadata_document_client_credentials(),
        )),
        introspect: Arc::new(IntrospectTokenHandler::new(
            SqlxOAuthClientAuthenticationReader::new(pool.clone()),
            SqlxAccessTokenAuthenticationReader::new(pool.clone()),
        )),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };

    let partnership_state = PartnershipApplicationsState::new(
        Arc::new(submit_partnership_application),
        Arc::new(list_own_partnership_applications),
        Arc::new(get_own_partnership_application),
        Arc::new(withdraw_partnership_application),
        Arc::new(list_admin_partnership_applications),
        Arc::new(get_partnership_application),
        Arc::new(mark_partnership_application_in_review),
        Arc::new(approve_partnership_application),
        Arc::new(reject_partnership_application),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let partnerships_state = PartnershipsState::new(
        Arc::new(list_admin_partnerships),
        Arc::new(get_admin_partnership),
        Arc::new(grant_partnership_membership),
        Arc::new(revoke_partnership_membership),
        Arc::new(grant_partnership_listing_source),
        Arc::new(revoke_partnership_listing_source),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    )
    .with_dissolve(Arc::new(dissolve_partnership));

    let resolve_federated_account = Arc::new(
        user_service::use_cases::ResolveFederatedAccountHandler::new(
            SqlxFederatedAccountReader::new(pool.clone()),
        ),
    );
    let readiness = Arc::new(RuntimeReadiness::new(pool, opensearch_client.clone()));

    let address_suggestions_state = state::AddressSuggestionsState {
        suggest: Arc::new(SuggestAddressesHandler::new(
            unit_of_work.clone(),
            SqlxSuggestionUsageRepositoryFactory,
            address_suggester().await?,
        )),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    let user_addresses_state = state::UserAddressesState {
        commands: address_book.commands.clone(),
        queries: address_book.queries.clone(),
        authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    };
    Ok(AppState::new()
        .with_admin_search_filters(state::AdminSearchFiltersState::new(
            Arc::new(get_admin_search_filter),
            Arc::new(search_admin_search_filters),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_admin_product_listings(state::AdminProductListingsState::new(
            Arc::new(get_admin_product_listing),
            Arc::new(search_admin_product_listings),
            admin_product_listing_mutations.clone(),
            admin_product_listing_mutations.clone(),
            admin_product_listing_mutations,
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_auctions(AuctionsState::new(
            Arc::new(create_auction),
            Arc::new(get_auction),
            Arc::new(update_auction),
            Arc::new(search_admin_auctions),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_public_auctions(PublicAuctionsState::new(
            Arc::clone(&public_auctions.get),
            Arc::clone(&public_auctions.list),
            Arc::clone(&public_auctions.catalogue),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_admin_overview(AdminOverviewState::new(
            AdminOverviewUseCases {
                get_overview: Arc::new(get_admin_overview),
                get_listing_source_overview: Arc::new(get_admin_listing_source_overview),
                get_product_listing_overview: Arc::new(get_admin_product_listing_overview),
                get_user_overview: Arc::new(get_admin_user_overview),
                get_search_filter_overview: Arc::new(get_admin_search_filter_overview),
                get_watchlist_overview: Arc::new(get_admin_watchlist_overview),
            },
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_public_overview(PublicOverviewState::new(Arc::clone(&public_overview.get)))
        .with_parties(parties_state)
        .with_party_locations(party_locations_state)
        .with_party_location_resolutions(party_location_resolutions_state)
        .with_shipping(shipping_state)
        .with_product_listing_delivery(product_listing_delivery_state)
        .with_source_location_defaults(source_location_defaults_state)
        .with_admin_source_location_defaults(admin_source_location_defaults_state)
        .with_coverage_estimates(coverage_estimates_state)
        .with_users(users_state)
        .with_user_addresses(user_addresses_state)
        .with_address_suggestions(address_suggestions_state)
        .with_watchlist(watchlist_state)
        .with_partnership_applications(partnership_state)
        .with_content_notices(ContentNoticesState::new(
            Arc::new(SubmitContentNoticeHandler::new(
                unit_of_work.clone(),
                SqlxContentNoticeTargetReaderFactory::new(),
                SqlxContentNoticeRepositoryFactory::new(),
                SqlxContentNoticeSubmissionHistoryFactory::new(),
                SqlxExternalEmailOutboxFactory::new(),
                SystemContentNoticeClock,
            )),
            Arc::new(list_admin_content_notices),
            Arc::new(get_admin_content_notice),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_partnerships(partnerships_state)
        .with_products(
            ProductListingsState::new(
                Arc::clone(&public_product_listings.get),
                Arc::clone(&public_product_listings.similar),
                Arc::clone(&public_product_listings.search),
                Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
            )
            .with_product_listing_history(product_listing_history.get.clone()),
        )
        .with_partner_product_listings(partner_product_listings_state)
        .with_partner_product_listing_management(partner_product_listing_management_state)
        .with_async_partner_product_listings(async_partner_product_listings_state)
        .with_listing_sources(listing_sources_state)
        .with_webhooks(WebhooksState::new(
            Arc::new(intake_woocommerce_product),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_shopify_webhooks(ShopifyWebhooksState::new(
            Arc::new(ShopifyHmacWebhookVerifier::new(
                config.shopify_webhook_secrets().clone(),
            )),
            Arc::new(process_shopify_product),
        ))
        .with_cognito_post_confirmation(CognitoPostConfirmationState::new(
            config.cognito_trigger_signature.clone(),
            config.cognito_jwt().issuer.clone(),
            Arc::new(user_service::use_cases::RegisterCognitoUserHandler::new(
                unit_of_work.clone(),
                SqlxUserRepositoryFactory::new(),
                SqlxUserCognitoIdentityRegistryFactory::new(),
                SqlxMarketingConsentIntentRepository::new(),
            )),
        ))
        .with_cognito_pre_sign_up(CognitoPreSignUpState::new(
            config.cognito_trigger_signature.clone(),
            config.cognito_jwt().issuer.clone(),
            resolve_federated_account,
        ))
        .with_loops_webhooks(LoopsWebhooksState::new(
            config.loops_webhook_signing_secret().to_owned(),
            Arc::new(LoopsNewsletterWebhookVerifier),
            Arc::new(apply_loops_preference_event),
        ))
        .with_stripe_webhooks(stripe_webhooks)
        .with_oauth(oauth_state)
        .with_agent_discovery(agent_discovery::AgentDiscoveryState::new(
            config.oauth_resource_policy(),
        ))
        .with_search_filters(search_filters_state)
        .with_notifications(notifications_state)
        .with_billing(billing_state)
        .with_newsletter(NewsletterState::new(
            Arc::new(request_newsletter_subscription),
            Arc::new(confirm_newsletter_subscription),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_readiness(readiness))
}

fn compose_authenticator<P, R, A, U>(
    config: &ApiConfig,
    jwks_provider: P,
    resolve_cognito_user: R,
    access_token_authenticator: A,
    authenticate_user: U,
    activity: Arc<dyn user_service::use_cases::RecordUserActivityUseCase>,
) -> Result<Arc<dyn TokenAuthenticator>, AuthError>
where
    P: JwksProvider + 'static,
    R: user_service::use_cases::ResolveCognitoUserUseCase + 'static,
    A: TokenAuthenticator + 'static,
    U: user_service::use_cases::AuthenticateUserUseCase + 'static,
{
    let cognito_jwt = CognitoJwtAuthenticator::new(
        config.cognito_jwt().clone(),
        jwks_provider,
        resolve_cognito_user,
    )?;
    Ok(Arc::new(UserAuthenticationAuthenticator::new(
        ApiAuthService::new(cognito_jwt, access_token_authenticator),
        authenticate_user,
        activity,
    )))
}

#[derive(thiserror::Error, Debug)]
pub enum ApiStateError {
    #[error("failed to initialize Stripe billing client")]
    StripeBilling(#[source] billing_stripe::StripeBillingClientInitError),
    #[error("failed to initialize Stripe subscription reader")]
    StripeSubscriptionReader(
        #[source] user_service::ports::stripe_subscription_sync::StripeSubscriptionSyncError,
    ),
    #[error(transparent)]
    Runtime(#[from] aura_historia_runtime::RuntimeError),
    #[error(transparent)]
    Config(#[from] ApiConfigError),
    #[error("missing required environment variable {name}")]
    MissingEnv { name: &'static str },
    #[error(transparent)]
    ListingProviders(#[from] aura_historia_runtime::ProductListingProviderError),
    #[error(transparent)]
    SearchIntentTranslator(#[from] aura_historia_runtime::SearchIntentTranslatorConfigError),
    #[error("failed to configure Cognito JWT authentication: {0}")]
    CognitoJwt(AuthError),
    #[error("failed to build JWKS HTTP client: {0}")]
    JwksClient(reqwest::Error),
    #[error("failed to configure Loops newsletter HTTP client")]
    LoopsClient,
    #[error("invalid Loops webhook target-list configuration")]
    LoopsWebhookListConfiguration,
    #[error("failed to configure address suggestions")]
    AddressSuggestions(#[source] application::error::BoxError),
    #[error("failed to load the newsletter confirmation email templates")]
    NewsletterConfirmationTemplates(#[source] user_email_aws::NewsletterConfirmationTemplateError),
}

fn log_product_listing_search_cache_config(config: &ApiConfig) {
    let fx = config.product_listings.fx_cache();
    let source = config.product_listings.source_cache();
    info!(
        fx_cache_enabled = fx.enabled(),
        fx_cache_max_entries = fx.max_entries(),
        fx_latest_ttl_seconds = fx.latest_selection_ttl().as_secs(),
        source_cache_enabled = source.enabled(),
        source_cache_max_entries = source.max_entries(),
        source_cache_max_accounted_bytes = source.max_accounted_bytes(),
        source_cache_ttl_seconds = source.ttl().as_secs(),
        parallel_enrichment_enabled = config.product_listings.read_execution_policy()
            == ProductListingSearchReadExecutionPolicy::Concurrent,
        "configured public product-listing search cache policy"
    );
}

/// Serves until `shutdown` resolves, then stops accepting connections and drains in-flight
/// requests, each of which ends within [`transport::REQUEST_TIMEOUT`].
pub async fn run_until_shutdown<S>(config: ApiConfig, shutdown: S) -> Result<(), ApiRunError>
where
    S: Future<Output = ()> + Send + 'static,
{
    log_product_listing_search_cache_config(&config);
    let state = app_state_from_config(&config)
        .await
        .map_err(ApiRunError::State)?;
    let listener = TcpListener::bind(config.bind_addr())
        .await
        .map_err(ApiRunError::Bind)?;
    let app = app_with_rate_limits(
        state,
        crate::transport::REQUEST_TIMEOUT,
        config.rate_limit,
        config.address_suggestions_rate_limit,
    );
    serve(app, listener, shutdown).await
}

pub async fn serve<S>(app: Router, listener: TcpListener, shutdown: S) -> Result<(), ApiRunError>
where
    S: Future<Output = ()> + Send + 'static,
{
    let local_addr = listener.local_addr().map_err(ApiRunError::LocalAddr)?;
    info!(bind_addr = %local_addr, "aura-historia-api listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(ApiRunError::Serve)?;
    info!("aura-historia-api drained in-flight requests and stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn valid_api_config_values() -> HashMap<&'static str, String> {
        HashMap::from([
            (COGNITO_ISSUER_ENV, "https://issuer.test".to_owned()),
            (COGNITO_APP_CLIENT_IDS_ENV, "api-client".to_owned()),
            (COGNITO_USER_POOL_ID_ENV, "test-pool".to_owned()),
            (
                aura_historia_runtime::CLOUDFLARE_ACCOUNT_ID_ENV,
                "test-account".to_owned(),
            ),
            (
                aura_historia_runtime::CLOUDFLARE_API_TOKEN_ENV,
                "test-classifier-token".to_owned(),
            ),
            (STRIPE_API_KEY_ENV, "test-stripe-key".to_owned()),
            (
                STRIPE_CHECKOUT_SUCCESS_URL_ENV,
                "https://client.test/success".to_owned(),
            ),
            (
                STRIPE_CHECKOUT_CANCEL_URL_ENV,
                "https://client.test/cancel".to_owned(),
            ),
            (
                STRIPE_PORTAL_RETURN_URL_ENV,
                "https://client.test/billing".to_owned(),
            ),
            (STRIPE_PRO_MONTHLY_PRICE_ID_ENV, "pro-monthly".to_owned()),
            (STRIPE_PRO_YEARLY_PRICE_ID_ENV, "pro-yearly".to_owned()),
            (
                STRIPE_ULTIMATE_MONTHLY_PRICE_ID_ENV,
                "ultimate-monthly".to_owned(),
            ),
            (
                STRIPE_ULTIMATE_YEARLY_PRICE_ID_ENV,
                "ultimate-yearly".to_owned(),
            ),
            (STRIPE_PRO_PRODUCT_ID_ENV, "prod_pro".to_owned()),
            (STRIPE_ULTIMATE_PRODUCT_ID_ENV, "prod_ultimate".to_owned()),
            (
                STRIPE_WEBHOOK_SIGNING_SECRET_ENV,
                "whsec_test_stripe_webhook".to_owned(),
            ),
            (LOOPS_API_KEY_ENV, "test-loops-key".to_owned()),
            (
                LOOPS_NEWSLETTER_LIST_ID_ENV,
                "test-newsletter-list".to_owned(),
            ),
            (
                LOOPS_WEBHOOK_SIGNING_SECRET_ENV,
                "whsec_dGVzdC1sb29wcy13ZWJob29r".to_owned(),
            ),
            (
                SHOPIFY_APP_CLIENT_SECRET_ENV,
                "test-shopify-client-secret".to_owned(),
            ),
            (
                COGNITO_TRIGGER_SIGNING_KEY_ENV,
                "test-cognito-trigger-signing-key-0123".to_owned(),
            ),
            (
                MAIL_TEMPLATE_DIR_ENV,
                "/usr/share/aura-historia/mail-templates".to_owned(),
            ),
            (
                NEWSLETTER_CONFIRMATION_EMAIL_FROM_ENV,
                "Aura Historia <newsletter@example.test>".to_owned(),
            ),
            (
                NEWSLETTER_CONFIRMATION_EMAIL_REPLY_TO_ENV,
                "contact@example.test".to_owned(),
            ),
            (
                NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV,
                "aura-historia-ephemeral-email".to_owned(),
            ),
            (
                OAUTH_ISSUER_URL_ENV,
                "https://api.aura-historia.com".to_owned(),
            ),
            (STAGE_ENV, "ephemeral".to_owned()),
            (COMMIT_SHA_ENV, "test-commit".to_owned()),
            (
                NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN_ENV,
                "http://127.0.0.1:3000".to_owned(),
            ),
        ])
    }

    #[test]
    fn should_select_only_exact_oauth_issuers_and_require_explicit_configuration() {
        for policy in [
            oauth_core::resource::AuraResourcePolicy::production(),
            oauth_core::resource::AuraResourcePolicy::stage(),
        ] {
            let mut values = valid_api_config_values();
            values.insert(OAUTH_ISSUER_URL_ENV, policy.issuer().to_owned());
            let config = ApiConfig::from_getter(|name| values.get(name).cloned()).unwrap();
            assert_eq!(policy, config.oauth_resource_policy());
        }
        for issuer in [
            "https://foreign.example",
            "https://api.aura-historia.com/",
            "https://mcp.aura-historia.com/v1",
        ] {
            let mut values = valid_api_config_values();
            values.insert(OAUTH_ISSUER_URL_ENV, issuer.to_owned());
            assert!(matches!(
                ApiConfig::from_getter(|name| values.get(name).cloned()),
                Err(ApiConfigError::InvalidOAuthIssuer(_))
            ));
        }
        let mut values = valid_api_config_values();
        values.remove(OAUTH_ISSUER_URL_ENV);
        assert!(matches!(
            ApiConfig::from_getter(|name| values.get(name).cloned()),
            Err(ApiConfigError::MissingRequiredConfig {
                name: OAUTH_ISSUER_URL_ENV
            })
        ));
    }

    #[test]
    fn should_keep_metadata_document_clients_disabled_unless_explicitly_enabled() {
        let config = |entries: &[(&'static str, &str)]| {
            let mut values = valid_api_config_values();
            for (name, value) in entries {
                values.insert(name, (*value).to_owned());
            }
            ApiConfig::from_getter(|name| values.get(name).cloned())
        };

        for entries in [
            &[][..],
            &[(OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV, "false")],
            &[(OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV, "abuse.example")],
        ] {
            assert_eq!(
                &MetadataDocumentClientPolicy::Disabled,
                config(entries)
                    .unwrap()
                    .oauth_metadata_document_client_policy()
            );
        }
        assert_eq!(
            &MetadataDocumentClientPolicy::Enabled {
                denied_hosts: DeniedMetadataDocumentHosts::parse(["abuse.example", "spam.example"])
                    .unwrap()
            },
            config(&[
                (OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV, "true"),
                (
                    OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV,
                    " abuse.example, ,spam.example "
                ),
            ])
            .unwrap()
            .oauth_metadata_document_client_policy()
        );
        for value in ["TRUE", "1", "yes", ""] {
            assert!(matches!(
                config(&[(OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV, value)]),
                Err(ApiConfigError::InvalidBooleanConfig { .. })
            ));
        }
        assert!(matches!(
            config(&[
                (OAUTH_METADATA_DOCUMENT_CLIENTS_ENABLED_ENV, "true"),
                (
                    OAUTH_METADATA_DOCUMENT_DENIED_HOSTS_ENV,
                    "https://abuse.example"
                ),
            ]),
            Err(ApiConfigError::InvalidOAuthMetadataDocumentDeniedHost(_))
        ));
    }

    #[test]
    fn should_configure_metadata_document_client_token_lifetimes_with_defaults() {
        let config = |entries: &[(&'static str, &str)]| {
            let mut values = valid_api_config_values();
            for (name, value) in entries {
                values.insert(name, (*value).to_owned());
            }
            ApiConfig::from_getter(|name| values.get(name).cloned())
        };

        assert_eq!(
            MetadataDocumentClientTokenLifetimes::default(),
            config(&[])
                .unwrap()
                .oauth_metadata_document_client_token_lifetimes
        );
        assert_eq!(
            MetadataDocumentClientTokenLifetimes::new(
                time::Duration::minutes(5),
                time::Duration::days(1),
                time::Duration::days(7),
            )
            .unwrap(),
            config(&[
                (OAUTH_METADATA_DOCUMENT_ACCESS_TOKEN_TTL_SECONDS_ENV, "300"),
                (OAUTH_REFRESH_TOKEN_IDLE_TTL_SECONDS_ENV, "86400"),
                (OAUTH_REFRESH_TOKEN_ABSOLUTE_TTL_SECONDS_ENV, "604800"),
            ])
            .unwrap()
            .oauth_metadata_document_client_token_lifetimes
        );
        assert!(matches!(
            config(&[(OAUTH_METADATA_DOCUMENT_ACCESS_TOKEN_TTL_SECONDS_ENV, "59")]),
            Err(ApiConfigError::OutOfRangeIntegerConfig { .. })
        ));
        assert!(matches!(
            config(&[
                (OAUTH_REFRESH_TOKEN_IDLE_TTL_SECONDS_ENV, "604801"),
                (OAUTH_REFRESH_TOKEN_ABSOLUTE_TTL_SECONDS_ENV, "604800"),
            ]),
            Err(ApiConfigError::InvalidOAuthTokenLifetimes(
                InvalidTokenLifetimes::IdleExceedsAbsolute
            ))
        ));
    }

    #[test]
    fn should_require_loops_configuration_without_zoho_configuration_and_default_base_url() {
        let values = valid_api_config_values();
        assert!(!values.keys().any(|name| name.starts_with("ZOHO_")));
        let config = ApiConfig::from_getter(|name| values.get(name).cloned())
            .unwrap_or_else(|error| panic!("valid API config rejected: {error}"));
        let expected_loops = LoopsNewsletterConfig::new(
            "test-loops-key".into(),
            "test-newsletter-list".into(),
            DEFAULT_LOOPS_API_BASE_URL.into(),
        )
        .expect("expected Loops config");

        assert!(expected_loops == config.loops);
    }

    #[test]
    fn should_require_newsletter_confirmation_email_configuration_set() {
        let mut missing = valid_api_config_values();
        missing.remove(NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV);
        assert!(matches!(
            ApiConfig::from_getter(|name| missing.get(name).cloned()),
            Err(ApiConfigError::MissingRequiredConfig {
                name: NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV
            })
        ));

        for value in ["", "   ", "\t\n"] {
            let mut blank = valid_api_config_values();
            blank.insert(
                NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV,
                value.to_owned(),
            );
            assert!(matches!(
                ApiConfig::from_getter(|name| blank.get(name).cloned()),
                Err(ApiConfigError::MissingRequiredConfig {
                    name: NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV
                })
            ));
        }
    }

    #[test]
    fn should_validate_newsletter_confirmation_email_configuration_set_without_fallback() {
        for value in [
            " aura-historia-ephemeral-email",
            "aura-historia-ephemeral-email ",
            "invalid.name",
            "invalid/name",
            "café",
            &"a".repeat(65),
        ] {
            let mut invalid = valid_api_config_values();
            invalid.insert(
                NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV,
                value.to_owned(),
            );
            let Err(error) = ApiConfig::from_getter(|name| invalid.get(name).cloned()) else {
                panic!("invalid SES configuration set unexpectedly accepted");
            };
            assert!(matches!(
                error,
                ApiConfigError::NewsletterConfirmationEmailConfig(
                    user_email_aws::NewsletterConfirmationEmailConfigError::InvalidConfiguration
                )
            ));
            assert!(!error.to_string().contains(value));
            assert!(!format!("{error:?}").contains(value));
        }

        for value in ["Custom_Set-09", &"a".repeat(64)] {
            let mut values = valid_api_config_values();
            values.insert(
                NEWSLETTER_CONFIRMATION_EMAIL_CONFIGURATION_SET_ENV,
                value.to_owned(),
            );
            let config = ApiConfig::from_getter(|name| values.get(name).cloned())
                .unwrap_or_else(|error| panic!("valid API config rejected: {error}"));
            let expected = NewsletterConfirmationEmailConfig::new(
                "/usr/share/aura-historia/mail-templates",
                "Aura Historia <newsletter@example.test>",
                "contact@example.test",
                value,
                "ephemeral",
                "http://127.0.0.1:3000",
            )
            .unwrap_or_else(|_| panic!("valid newsletter email config rejected"));
            assert!(config.newsletter_confirmation_email == expected);
        }
    }

    #[test]
    fn should_default_rate_limits_to_each_replicas_share_and_reject_invalid_ones() {
        let config =
            ApiConfig::from_getter(|name| valid_api_config_values().get(name).cloned()).unwrap();
        assert_eq!(RateLimit::new(1_000.0, 2_500.0).unwrap(), config.rate_limit);
        assert_eq!(
            RateLimit::new(12.5, 25.0).unwrap(),
            config.address_suggestions_rate_limit
        );

        for (name, value) in [
            (API_RATE_LIMIT_PER_SECOND_ENV, "fast"),
            (API_RATE_LIMIT_PER_SECOND_ENV, "0"),
            (ADDRESS_SUGGESTIONS_RATE_LIMIT_BURST_ENV, "0.5"),
        ] {
            let mut values = valid_api_config_values();
            values.insert(name, value.to_owned());
            assert!(matches!(
                ApiConfig::from_getter(|name| values.get(name).cloned()),
                Err(ApiConfigError::InvalidRateLimit { .. })
            ));
        }
    }

    #[test]
    fn should_validate_newsletter_confirmation_origin_for_each_deployment_stage() {
        for (stage, origin) in [
            ("prod", "https://aura-historia.com"),
            ("dev", "https://stage.aura-historia.com"),
            ("ephemeral", "http://127.0.0.1:3000"),
        ] {
            let mut values = valid_api_config_values();
            values.insert(STAGE_ENV, stage.to_owned());
            values.insert(
                NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN_ENV,
                origin.to_owned(),
            );
            assert!(ApiConfig::from_getter(|name| values.get(name).cloned()).is_ok());
        }

        let mut untrusted = valid_api_config_values();
        untrusted.insert(STAGE_ENV, "prod".to_owned());
        untrusted.insert(
            NEWSLETTER_CONFIRMATION_FRONTEND_ORIGIN_ENV,
            "https://attacker.example".to_owned(),
        );
        assert!(matches!(
            ApiConfig::from_getter(|name| untrusted.get(name).cloned()),
            Err(ApiConfigError::NewsletterConfirmationEmailConfig(_))
        ));
    }

    #[test]
    fn should_reject_missing_or_blank_loops_key_and_list_configuration() {
        for name in [LOOPS_API_KEY_ENV, LOOPS_NEWSLETTER_LIST_ID_ENV] {
            let mut missing = valid_api_config_values();
            missing.remove(name);
            assert!(matches!(
                ApiConfig::from_getter(|candidate| missing.get(candidate).cloned()),
                Err(ApiConfigError::LoopsConfig(_))
            ));

            let mut blank = valid_api_config_values();
            blank.insert(name, "   ".to_owned());
            assert!(matches!(
                ApiConfig::from_getter(|candidate| blank.get(candidate).cloned()),
                Err(ApiConfigError::LoopsConfig(_))
            ));
        }
    }

    #[test]
    fn should_validate_required_loops_webhook_signing_secret() {
        let mut missing = valid_api_config_values();
        missing.remove(LOOPS_WEBHOOK_SIGNING_SECRET_ENV);
        assert!(matches!(
            ApiConfig::from_getter(|name| missing.get(name).cloned()),
            Err(ApiConfigError::MissingRequiredConfig {
                name: LOOPS_WEBHOOK_SIGNING_SECRET_ENV
            })
        ));

        for value in ["", "   ", "whsec_not-base64!"] {
            let mut invalid = valid_api_config_values();
            invalid.insert(LOOPS_WEBHOOK_SIGNING_SECRET_ENV, value.to_owned());
            let result = ApiConfig::from_getter(|name| invalid.get(name).cloned());
            if value.trim().is_empty() {
                assert!(matches!(
                    result,
                    Err(ApiConfigError::MissingRequiredConfig { .. })
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(ApiConfigError::InvalidLoopsWebhookSigningSecret)
                ));
            }
        }
    }

    #[test]
    fn should_require_shopify_client_secret_and_accept_previous_during_rotation() {
        let config = |set: &[(&'static str, &str)], unset: &[&'static str]| {
            let mut all = valid_api_config_values();
            for name in unset {
                all.remove(name);
            }
            for (name, value) in set {
                all.insert(name, (*value).to_owned());
            }
            ApiConfig::from_getter(|name| all.get(name).cloned())
        };
        let secrets = |current: &str, previous: Option<&str>| {
            ShopifyWebhookSecrets::new(current.to_owned(), previous.map(str::to_owned)).unwrap()
        };

        assert!(matches!(
            config(&[(SHOPIFY_APP_CLIENT_SECRET_ENV, "current")], &[]),
            Ok(config) if *config.shopify_webhook_secrets() == secrets("current", None)
        ));
        assert!(matches!(
            config(
                &[
                    (SHOPIFY_APP_CLIENT_SECRET_ENV, "current"),
                    (SHOPIFY_APP_PREVIOUS_CLIENT_SECRET_ENV, "previous"),
                ],
                &[],
            ),
            Ok(config) if *config.shopify_webhook_secrets() == secrets("current", Some("previous"))
        ));
        for (set, unset) in [
            (vec![], vec![SHOPIFY_APP_CLIENT_SECRET_ENV]),
            (
                vec![(SHOPIFY_APP_PREVIOUS_CLIENT_SECRET_ENV, "previous")],
                vec![SHOPIFY_APP_CLIENT_SECRET_ENV],
            ),
            (vec![(SHOPIFY_APP_CLIENT_SECRET_ENV, " ")], vec![]),
        ] {
            assert!(matches!(
                config(&set, &unset),
                Err(ApiConfigError::MissingRequiredConfig {
                    name: SHOPIFY_APP_CLIENT_SECRET_ENV
                })
            ));
        }
        assert!(matches!(
            config(&[(SHOPIFY_APP_PREVIOUS_CLIENT_SECRET_ENV, " ")], &[]),
            Err(ApiConfigError::InvalidShopifyAppClientSecret)
        ));
    }

    #[test]
    fn should_require_a_strong_cognito_trigger_signing_key_without_revealing_it() {
        let mut missing = valid_api_config_values();
        missing.remove(COGNITO_TRIGGER_SIGNING_KEY_ENV);
        assert!(matches!(
            ApiConfig::from_getter(|name| missing.get(name).cloned()),
            Err(ApiConfigError::MissingRequiredConfig {
                name: COGNITO_TRIGGER_SIGNING_KEY_ENV
            })
        ));

        let sentinel = "short-key-sentinel";
        for name in [
            COGNITO_TRIGGER_SIGNING_KEY_ENV,
            COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY_ENV,
        ] {
            let mut weak = valid_api_config_values();
            weak.insert(name, sentinel.to_owned());
            let Err(error) = ApiConfig::from_getter(|name| weak.get(name).cloned()) else {
                panic!("weak post-confirmation signing key unexpectedly accepted");
            };
            assert!(matches!(
                error,
                ApiConfigError::WeakCognitoTriggerSigningKey { name: rejected } if rejected == name
            ));
            assert!(!format!("{error} {error:?}").contains(sentinel));
        }
    }

    #[test]
    fn should_require_a_stripe_webhook_signing_secret_without_revealing_it() {
        let mut missing = valid_api_config_values();
        missing.remove(STRIPE_WEBHOOK_SIGNING_SECRET_ENV);
        assert!(matches!(
            ApiConfig::from_getter(|name| missing.get(name).cloned()),
            Err(ApiConfigError::MissingRequiredConfig {
                name: STRIPE_WEBHOOK_SIGNING_SECRET_ENV
            })
        ));

        let sentinel = "stripe-secret-sentinel";
        let mut invalid = valid_api_config_values();
        invalid.insert(STRIPE_WEBHOOK_SIGNING_SECRET_ENV, sentinel.to_owned());
        let Err(error) = ApiConfig::from_getter(|name| invalid.get(name).cloned()) else {
            panic!("invalid Stripe webhook secret unexpectedly accepted");
        };
        assert!(matches!(
            error,
            ApiConfigError::InvalidStripeWebhookSigningSecret
        ));
        assert!(!format!("{error} {error:?}").contains(sentinel));
    }

    #[test]
    fn should_not_reveal_loops_webhook_signing_secret_in_configuration_errors() {
        let sentinel = "whsec-secret-sentinel";
        let mut values = valid_api_config_values();
        values.insert(LOOPS_WEBHOOK_SIGNING_SECRET_ENV, sentinel.to_owned());
        let Err(error) = ApiConfig::from_getter(|name| values.get(name).cloned()) else {
            panic!("invalid Loops webhook secret unexpectedly accepted");
        };

        assert!(!error.to_string().contains(sentinel));
        assert!(!format!("{error:?}").contains(sentinel));
    }

    #[test]
    fn should_not_reveal_loops_secret_in_api_configuration_errors() {
        let sentinel = "loops-api-key-secret-sentinel";
        let mut values = valid_api_config_values();
        values.insert(LOOPS_API_KEY_ENV, format!("{sentinel}\ninvalid"));
        let Err(error) = ApiConfig::from_getter(|name| values.get(name).cloned()) else {
            panic!("invalid Loops API key unexpectedly accepted");
        };

        assert!(!error.to_string().contains(sentinel));
        assert!(!format!("{error:?}").contains(sentinel));
    }

    #[test]
    fn should_default_and_apply_bounded_public_listing_source_read_configuration() {
        let mut absent = |_| None;
        assert_eq!(
            DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT as usize,
            optional_bounded_usize_config(
                &mut absent,
                PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV,
                DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT,
                1,
                64,
            )
            .unwrap_or_default(),
        );

        let mut configured = |name| match name {
            PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV => Some("8".to_owned()),
            PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV => Some("250".to_owned()),
            _ => None,
        };
        assert_eq!(
            8,
            optional_bounded_usize_config(
                &mut configured,
                PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV,
                DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT,
                1,
                64,
            )
            .unwrap_or_default(),
        );
        assert_eq!(
            250,
            optional_bounded_u64_config(
                &mut configured,
                PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV,
                DEFAULT_PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS,
                1,
                5_000,
            )
            .unwrap_or_default(),
        );
    }

    #[test]
    fn should_reject_invalid_or_out_of_range_public_listing_source_read_configuration() {
        for (name, value, min, max) in [
            (PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV, "0", 1, 64),
            (PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV, "65", 1, 64),
            (
                PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV,
                "0",
                1,
                5_000,
            ),
            (
                PUBLIC_LISTING_SOURCE_READ_REQUEST_TIMEOUT_MS_ENV,
                "5001",
                1,
                5_000,
            ),
        ] {
            let mut get = |candidate| (candidate == name).then(|| value.to_owned());
            assert!(matches!(
                optional_bounded_u64_config(&mut get, name, 1, min, max),
                Err(ApiConfigError::OutOfRangeIntegerConfig { .. })
            ));
        }
        let mut get = |name| {
            (name == PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV).then(|| "many".to_owned())
        };
        assert!(matches!(
            optional_bounded_usize_config(
                &mut get,
                PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT_ENV,
                DEFAULT_PUBLIC_LISTING_SOURCE_READ_MAX_IN_FLIGHT,
                1,
                64,
            ),
            Err(ApiConfigError::InvalidIntegerConfig { .. })
        ));
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ApiRunError {
    #[error("failed to build API state")]
    State(#[source] ApiStateError),
    #[error("failed to bind API listener")]
    Bind(#[source] std::io::Error),
    #[error("failed to read API listener local address")]
    LocalAddr(#[source] std::io::Error),
    #[error("failed to serve API")]
    Serve(#[source] std::io::Error),
}
