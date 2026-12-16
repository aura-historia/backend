mod fakes;

pub use fakes::*;
use fakes::{
    RecordingWoocommerceIngestionPublisher, SuccessfulUserSessionRevoker, TEST_COGNITO_ISSUER,
    api_test_state, count_api_request, record_cognito_subject,
};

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
use application::operation_context::OperationContext;
use application::transaction::{Transaction, UnitOfWork};
use auction_postgres::{
    SqlxAdminAuctionSearchReader, SqlxAuctionDetailsReader, SqlxAuctionDirectoryReader,
    SqlxAuctionEventAppenderFactory, SqlxAuctionReferenceValidatorFactory,
    SqlxAuctionRepositoryFactory, SqlxPublicAuctionDetailsReader,
};
use auction_service::use_cases::{
    commands::{create_auction::CreateAuctionHandler, update_auction::UpdateAuctionHandler},
    queries::{
        get_auction::GetAuctionHandler, get_public_auction::GetPublicAuctionHandler,
        list_auctions::ListAuctionsHandler, search_admin_auctions::SearchAdminAuctionsHandler,
    },
};
use aura_historia_api::auth::{
    ApiAuthService, AuraAccessTokenAuthenticator, AuthError, AuthMethod, RequestMetadata,
    TokenAuthenticator, TransportPrincipal, UserAuthenticationAuthenticator,
};
use aura_historia_api::state::{
    AdminOverviewState, AdminOverviewUseCases, AppState, AsyncPartnerProductListingsState,
    AuctionsState, BillingState, ListingSourcesState, NewsletterState, NotificationsState,
    OAuthState, PartiesState, PartnerProductListingsState, PartnershipApplicationsState,
    PartnershipsState, ProductListingsState, PublicAuctionsState, PublicListingSourceReadBudget,
    SearchFiltersState, UsersState, WatchlistState, WebhooksState,
};
use aura_historia_api::{app, state};
use billing_service::ports::{
    CreateStripeCheckoutSessionRequest, CreateStripeCustomerRequest,
    CreateStripePortalSessionRequest, StripeBillingError, StripeCheckoutSessionCreator,
    StripeCustomerCreator, StripePortalSessionCreator,
};
use billing_service::use_cases::{
    BillingPriceIds, CreateBillingCheckoutSessionHandler, CreateBillingManagementSessionHandler,
    CreateBillingPortalSessionHandler,
};
use domain_primitives::event_id::EventId;
use embedding::{
    EmbeddingError, EmbeddingGenerator, EmbeddingImageUrl, EmbeddingText, EmbeddingVector,
};
use fxrate_core::FxRateId;
use fxrate_postgres::{SqlxFxRateSnapshotReader, SqlxFxRateSnapshotRepositoryFactory};
use fxrate_service::readers::{CachedFxRateSnapshotReader, FxSearchCacheConfig};
use listing_source_core::ListingSourceId;
use listing_source_postgres::{
    SqlxListingSourceReaders, SqlxListingSourceRepositoryFactory,
    SqlxListingSourceSearchReaderFactory,
};
use listing_source_service::use_cases::commands::create_listing_source::CreateListingSourceHandler;
use listing_source_service::use_cases::commands::delete_listing_source::DeleteListingSourceHandler;
use listing_source_service::use_cases::commands::update_listing_source::UpdateListingSourceHandler;
use listing_source_service::use_cases::queries::get_listing_source::GetListingSourceHandler;
use listing_source_service::use_cases::queries::search_listing_sources::SearchListingSourcesHandler;
use notification_postgres::{
    SqlxNotificationDeleter, SqlxNotificationDeliveryIntentRepositoryFactory,
    SqlxNotificationListReader, SqlxNotificationRepositoryFactory, SqlxNotificationSeenWriter,
};
use notification_service::use_cases::commands::delete_notification::DeleteNotificationHandler;
use notification_service::use_cases::commands::delete_notifications::DeleteNotificationsHandler;
use notification_service::use_cases::commands::update_all_notifications_seen::UpdateAllNotificationsSeenHandler;
use notification_service::use_cases::commands::update_notification_seen::UpdateNotificationSeenHandler;
use notification_service::use_cases::commands::update_notifications_seen::UpdateNotificationsSeenHandler;
use notification_service::use_cases::queries::list_notifications::ListNotificationsHandler;
use notification_service::{
    initial_external_delivery_plan_reader::InitialExternalDeliveryPlanReaderFactory,
    notification_creation::NotificationCreationCoordinatorFactory,
};
use oauth_client_metadata_http::HttpClientMetadataDocumentSource;
use oauth_core::metadata_document_client::{
    DeniedMetadataDocumentHosts, MetadataDocumentClientPolicy,
};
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
use partnership_core::{
    partnership_application_id::PartnershipApplicationId, partnership_id::PartnershipId,
};
use partnership_postgres::{
    SqlxListingSourceAuthorization, SqlxListingSourceGrantRepositoryFactory,
    SqlxPartnershipApplicationReaderFactory, SqlxPartnershipApplicationRepositoryFactory,
    SqlxPartnershipDetailsReaderFactory, SqlxPartnershipRepositoryFactory,
    SqlxPartnershipSearchReaderFactory,
};
use partnership_service::use_cases::{
    commands::{
        approve_partnership_application::ApprovePartnershipApplicationHandler,
        dissolve_partnership::DissolvePartnershipHandler,
        grant_partnership_listing_source::GrantPartnershipListingSourceHandler,
        grant_partnership_membership::GrantPartnershipMembershipHandler,
        mark_partnership_application_in_review::MarkPartnershipApplicationInReviewHandler,
        put_listing_source_ingestion_configuration::PutListingSourceIngestionConfigurationHandler,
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
        list_administered_listing_sources::ListAdministeredListingSourcesHandler,
        list_own_partnership_applications::ListOwnPartnershipApplicationsHandler,
    },
};
use party_core::party_id::PartyId;
use party_postgres::{SqlxPartyRepositoryFactory, SqlxPartySearchReaderFactory};
use party_service::use_cases::commands::create_party::CreatePartyHandler;
use party_service::use_cases::commands::delete_party::DeletePartyHandler;
use party_service::use_cases::commands::update_party::UpdatePartyHandler;
use party_service::use_cases::queries::get_party::GetPartyHandler;
use party_service::use_cases::queries::search_parties::SearchPartiesHandler;
use platform_postgres::SqlxUnitOfWork;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_core::product_listing_slug_id::ProductListingSlugId;
use product_listing_opensearch::{
    OpenSearchProductListingSearchReader, OpenSearchProductListingSimilarProductListingsReader,
};
use product_listing_postgres::SqlxAdminProductListingReader;
use product_listing_postgres::{
    SqlxAuctionCatalogueReaderFactory, SqlxListingSourceSummaryReader,
    SqlxPartnerProductListingAuthorizerFactory, SqlxProductListingContentAssessmentReader,
    SqlxProductListingDetailsBatchReader, SqlxProductListingDetailsReaderFactory,
    SqlxProductListingEmbeddingReaderFactory, SqlxProductListingEventAppenderFactory,
    SqlxProductListingHistoryReaderFactory, SqlxProductListingLifecycleGuardFactory,
    SqlxProductListingRepositoryFactory, SqlxProductListingUserStateReader,
    SqlxProductListingWatchlistDetailsReaderFactory,
};
use product_listing_service::ports::{
    ProductListingIngestionPublishError, ProductListingIngestionPublisher,
};
use product_listing_service::use_cases::{
    commands::admin_product_listings::AdminProductListingMutationHandler,
    queries::admin_product_listings::{
        GetAdminProductListingHandler, SearchAdminProductListingsHandler,
    },
};
use product_listing_service::use_cases::{
    commands::partner_product_listings::PartnerProductListingMutationHandler,
    queries::partner_product_listings::{
        GetPartnerProductListingHandler, ListPartnerProductListingsHandler,
    },
};
use user_core::stripe_customer_id::StripeCustomerId;
use user_core::user_id::UserId;
use woocommerce_service::WoocommerceWebhookIntake;

use fakes::postgres_pool as get_postgres_client;
use product_listing_service::use_cases::{
    AuthorizeProductListingRawCaptureHandler, GetAuctionCatalogueHandler, GetProductListingHandler,
    GetProductListingHistoryHandler, GetSimilarProductListingsHandler,
    ProductListingIngestionItemOutcome, ProductListingIngestionMessage,
    ProductListingIngestionOutcome, SearchProductListingsHandler,
    SubmitPartnerProductListingIngestionHandler,
};
use search_filter_postgres::{
    SqlxSearchFilterMatchRepositoryFactory, SqlxSearchFilterQuotaReaderFactory,
    SqlxSearchFilterReader, SqlxSearchFilterRepositoryFactory,
};
use search_filter_service::use_cases::{
    CreateSearchFilterHandler, DeleteOwnedSearchFilterHandler, GetOwnedSearchFilterHandler,
    ListOwnedSearchFiltersHandler, ListSearchFilterMatchesHandler,
    PreviewSearchFilterMatchesHandler, SEARCH_FILTER_MATCH_PREVIEW_CLASSIFICATION_DEADLINE,
    SearchFilterMatchPreviewPolicy, UpdateOwnedSearchFilterHandler,
    UpdateSearchFilterMatchFeedbackHandler,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use test_api::get_opensearch_client;
use time::OffsetDateTime;
use url::Url;
use user_core::access_token::{
    AccessToken, AccessTokenId, AccessTokenName, AccessTokenOrigin, NewAccessToken, RawAccessToken,
    Scope,
};
use user_core::tier::UserTier;
use user_service::ports::{
    AccessTokenRepository, AccessTokenRepositoryFactory, CognitoIdentity, CognitoIssuer,
    CognitoSubject, UserSessionRevocationError, UserSessionRevoker,
};
use user_service::use_cases::commands::associate_user_stripe_customer_id::AssociateUserStripeCustomerIdHandler;
use user_service::use_cases::commands::change_user_role::ChangeUserRoleHandler;
use user_service::use_cases::commands::change_user_tier::ChangeUserTierHandler;
use user_service::use_cases::commands::create_access_token::CreateAccessTokenHandler;
use user_service::use_cases::commands::delete_access_token::DeleteAccessTokenHandler;
use user_service::use_cases::commands::delete_access_tokens::DeleteAccessTokensHandler;
use user_service::use_cases::commands::delete_user::DeleteUserHandler;
use user_service::use_cases::commands::revoke_user_sessions::RevokeUserSessionsHandler;
use user_service::use_cases::commands::update_access_token::UpdateAccessTokenHandler;
use user_service::use_cases::commands::update_user_profile::UpdateUserProfileHandler;
use user_service::use_cases::queries::admin_get_user::AdminGetUserHandler;
use user_service::use_cases::queries::check_user_admin::CheckUserAdminHandler;
use user_service::use_cases::queries::get_access_token::GetAccessTokenHandler;
use user_service::use_cases::queries::get_own_user::GetOwnUserHandler;
use user_service::use_cases::queries::list_access_tokens::ListAccessTokensHandler;
use user_service::use_cases::queries::list_admin_access_tokens::ListAdminAccessTokensHandler;
use user_service::use_cases::queries::search_users::SearchUsersHandler;
use user_service::use_cases::{
    AuthenticateUserHandler, ConfirmNewsletterSubscriptionError,
    ConfirmNewsletterSubscriptionHandler, ConfirmNewsletterSubscriptionUseCase,
    RequestNewsletterSubscriptionCommand, RequestNewsletterSubscriptionError,
    RequestNewsletterSubscriptionHandler, RequestNewsletterSubscriptionUseCase, SuspendUserHandler,
    UnsuspendUserHandler,
};
use watchlist_postgres::{SqlxWatchlistQuotaReaderFactory, SqlxWatchlistRepositoryFactory};
use watchlist_service::use_cases::{
    ListWatchlistHandler, UnwatchProductListingHandler, UpdateWatchlistProductListingHandler,
    WatchProductListingHandler,
};

/// Accepts every candidate, so previews expose retrieval and presentation composition.
struct AcceptingTestClassifier;

#[async_trait::async_trait]
impl classifier_model::ClassifierModel for AcceptingTestClassifier {
    async fn classify(
        &self,
        _: classifier_model::ClassificationRequest,
    ) -> Result<classifier_model::ClassificationResponse, classifier_model::ClassificationError>
    {
        Ok(classifier_model::ClassificationResponse {
            answers: std::collections::BTreeMap::from([(
                classifier_model::QuestionId::new("should_show")
                    .map_err(|_| classifier_model::ClassificationError::InvalidResponse)?,
                classifier_model::Probability::new(1.0)
                    .map_err(|_| classifier_model::ClassificationError::InvalidResponse)?,
            )]),
            usage: Default::default(),
            diagnostics: Default::default(),
        })
    }
}

#[derive(Clone, Copy)]
enum TestEmbeddingGenerator {
    Success,
    Failure,
}

impl TestEmbeddingGenerator {
    fn embedding(&self) -> Result<EmbeddingVector, EmbeddingError> {
        match self {
            Self::Success => EmbeddingVector::try_new(vec![1.0; embedding::EMBEDDING_DIMENSIONS]),
            Self::Failure => Err(EmbeddingError::InvalidInput {
                reason: "test embedding failure",
            }),
        }
    }
}

#[async_trait::async_trait]
impl EmbeddingGenerator for TestEmbeddingGenerator {
    async fn embed_product(
        &self,
        _: &EmbeddingText,
        _: Option<&EmbeddingText>,
        _: Option<&EmbeddingImageUrl>,
    ) -> Result<EmbeddingVector, EmbeddingError> {
        self.embedding()
    }

    async fn embed_search_query(
        &self,
        _: &EmbeddingText,
    ) -> Result<EmbeddingVector, EmbeddingError> {
        self.embedding()
    }
}

/// Translates every semantic text to `ENGLISH <text>`, so API tests prove the internal
/// translation never reaches a response.
#[derive(Clone, Copy)]
struct TestSearchIntentTranslator;

#[async_trait::async_trait]
impl search_filter_service::ports::SearchIntentTranslator for TestSearchIntentTranslator {
    async fn translate(
        &self,
        search: &product_listing_core::product_listing_search::ProductListingSearch,
    ) -> Result<
        search_filter_core::SearchIntentTranslation,
        search_filter_service::ports::SearchIntentTranslatorError,
    > {
        let english = search_filter_core::EnglishSearchIntent::new(
            search
                .product_listing_query
                .iter()
                .map(|query| format!("ENGLISH {}", query.as_ref()).try_into().unwrap())
                .collect(),
            search
                .enhanced_search_description
                .as_ref()
                .map(|description| {
                    format!("ENGLISH {}", description.as_ref())
                        .try_into()
                        .unwrap()
                }),
        );
        Ok(search_filter_core::SearchIntentTranslation::english(
            search,
            english,
            search_filter_core::MatchRequirements::none(),
        )
        .unwrap())
    }
}

#[derive(Clone, Copy)]
struct TestStripeBilling;

#[async_trait::async_trait]
impl StripeCustomerCreator for TestStripeBilling {
    async fn create_customer(
        &self,
        request: CreateStripeCustomerRequest,
    ) -> Result<StripeCustomerId, StripeBillingError> {
        Ok(StripeCustomerId::from(format!(
            "cus_{}",
            request.user_id.as_uuid()
        )))
    }
}

#[async_trait::async_trait]
impl StripeCheckoutSessionCreator for TestStripeBilling {
    async fn create_checkout_session(
        &self,
        request: CreateStripeCheckoutSessionRequest,
    ) -> Result<Url, StripeBillingError> {
        Ok(url(&format!(
            "https://checkout.stripe.test/{}/{}",
            request.stripe_customer_id, request.price_id
        )))
    }
}

#[async_trait::async_trait]
impl StripePortalSessionCreator for TestStripeBilling {
    async fn create_portal_session(
        &self,
        request: CreateStripePortalSessionRequest,
    ) -> Result<Url, StripeBillingError> {
        Ok(url(&format!(
            "https://billing.stripe.test/{}",
            request.stripe_customer_id
        )))
    }
}

#[derive(Clone, Copy)]
struct SuccessfulNewsletterRequest;

#[async_trait::async_trait]
impl RequestNewsletterSubscriptionUseCase for SuccessfulNewsletterRequest {
    async fn execute(
        &self,
        _context: &OperationContext,
        _command: RequestNewsletterSubscriptionCommand,
    ) -> Result<(), RequestNewsletterSubscriptionError> {
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct SuccessfulNewsletterConfirmation;

#[async_trait::async_trait]
impl ConfirmNewsletterSubscriptionUseCase for SuccessfulNewsletterConfirmation {
    async fn execute(&self, _token: &str) -> Result<(), ConfirmNewsletterSubscriptionError> {
        Ok(())
    }
}

pub fn aura_api_app() -> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        app(test_state(
            TestEmbeddingGenerator::Success,
            ProductListingSearchCacheTestPolicy::Disabled,
        )
        .await)
        .layer(axum::middleware::from_fn_with_state(
            api_test_state(),
            count_api_request,
        ))
    })
}

pub fn watchlist_api_app_with_single_connection_pool()
-> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        let fixture_pool = get_postgres_client().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(5))
            .connect_with(fixture_pool.connect_options().as_ref().clone())
            .await
            .unwrap_or_else(|error| panic!("failed to create single-connection API pool: {error}"));
        test_api::TestContext::current()
            .expect("watchlist context")
            .register_postgres_pool(pool.clone())
            .expect("register single-connection pool");
        fixture_pool.close().await;
        let unit_of_work = SqlxUnitOfWork::new(pool.clone());
        let authenticator = Arc::new(UserAuthenticationAuthenticator::new(
            ApiAuthService::new(
                TestJwtAuthenticator,
                AuraAccessTokenAuthenticator::new(
                    user_service::use_cases::AuthenticateAccessTokenHandler::new(
                        user_postgres::SqlxAccessTokenAuthenticationReader::new(pool.clone()),
                    ),
                ),
            ),
            AuthenticateUserHandler::new(user_postgres::SqlxUserAuthenticationReader::new(
                pool.clone(),
            )),
            user_activity(&pool),
        ));
        let address_book = Arc::new(user_service::address_book::AddressBookHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAddressBookFactory,
            geo_postgres::SqlxResolutionRepositoryFactory,
        ));
        // Shipping and the watchlist use case must compete for the same connection.
        let shipping = product_listing_service::shipping::ShippingEnrichment::new(
            Arc::new(shipping_service::assessment::AssessDeliveryHandler::new(
                unit_of_work.clone(),
                shipping_postgres::assessment::SqlxAssessmentReaderFactory,
                address_book,
            )),
            Arc::new(SqlxFxRateSnapshotReader::new(pool)),
        );
        app(AppState::new().with_watchlist(WatchlistState::new(
            Arc::new(ListWatchlistHandler::new(
                unit_of_work.clone(),
                SqlxProductListingWatchlistDetailsReaderFactory::new(),
                SqlxFxRateSnapshotRepositoryFactory,
                shipping.clone(),
            )),
            Arc::new(WatchProductListingHandler::new(
                unit_of_work.clone(),
                SqlxWatchlistRepositoryFactory,
                SqlxWatchlistQuotaReaderFactory,
                user_postgres::SqlxUserTierEntitlementsFactory::new(),
                SqlxProductListingLifecycleGuardFactory::new(),
            )),
            Arc::new(UpdateWatchlistProductListingHandler::new(
                unit_of_work.clone(),
                SqlxWatchlistRepositoryFactory,
                SqlxWatchlistQuotaReaderFactory,
                user_postgres::SqlxUserTierEntitlementsFactory::new(),
                SqlxProductListingLifecycleGuardFactory::new(),
                SqlxProductListingDetailsReaderFactory::new(),
                SqlxFxRateSnapshotRepositoryFactory,
                shipping,
            )),
            Arc::new(UnwatchProductListingHandler::new(
                unit_of_work,
                SqlxWatchlistRepositoryFactory,
            )),
            authenticator,
        )))
    })
}

pub fn aura_api_app_with_failed_search_embedding()
-> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        app(test_state(
            TestEmbeddingGenerator::Failure,
            ProductListingSearchCacheTestPolicy::Disabled,
        )
        .await)
    })
}

pub fn aura_api_app_with_product_listing_search_caches()
-> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        app(test_state(
            TestEmbeddingGenerator::Success,
            ProductListingSearchCacheTestPolicy::Enabled {
                source_ttl: std::time::Duration::from_secs(30),
                fx_latest_ttl: std::time::Duration::from_secs(30),
            },
        )
        .await)
    })
}

pub fn aura_api_app_with_short_ttl_product_listing_search_caches()
-> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        app(test_state(
            TestEmbeddingGenerator::Success,
            ProductListingSearchCacheTestPolicy::Enabled {
                source_ttl: std::time::Duration::from_secs(1),
                fx_latest_ttl: std::time::Duration::from_secs(30),
            },
        )
        .await)
    })
}

pub fn aura_api_app_with_fx_rollover_product_listing_search_caches()
-> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        app(test_state(
            TestEmbeddingGenerator::Success,
            ProductListingSearchCacheTestPolicy::Enabled {
                source_ttl: std::time::Duration::from_secs(30),
                fx_latest_ttl: std::time::Duration::from_secs(1),
            },
        )
        .await)
    })
}

pub async fn json_response(
    response: reqwest::Response,
) -> (reqwest::StatusCode, serde_json::Value) {
    let status = response.status();
    let body = response
        .json::<serde_json::Value>()
        .await
        .unwrap_or_else(|error| panic!("failed to decode API response: {error}"));
    assert_no_null_members(&body, "$");
    (status, body)
}

/// Responses omit absent values instead of sending JSON `null` members.
fn assert_no_null_members(value: &serde_json::Value, path: &str) {
    match value {
        serde_json::Value::Object(members) => {
            for (name, member) in members {
                let path = format!("{path}.{name}");
                assert!(!member.is_null(), "API response contains null at {path}");
                assert_no_null_members(member, &path);
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                assert_no_null_members(item, &format!("{path}[{index}]"));
            }
        }
        _ => {}
    }
}

pub fn assert_problem(
    status: reqwest::StatusCode,
    body: &serde_json::Value,
    expected_status: reqwest::StatusCode,
    expected_error: &str,
) {
    assert_eq!(expected_status, status);
    assert_eq!(
        serde_json::json!(u16::from(expected_status)),
        body["status"]
    );
    assert_eq!(serde_json::json!(expected_error), body["error"]);
}

pub async fn seed_user(role: &'static str) -> UserId {
    seed_user_with_tier_and_consent(role, UserTier::Free, false).await
}

pub async fn seed_party(name: &str, phone: Option<&str>, email: Option<&str>) -> PartyId {
    let party_id = PartyId::new();
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        "INSERT INTO parties (party_id, party_slug_id, name, phone, email) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(party_id.as_uuid())
    .bind(format!("api-acceptance-party-{}", party_id.as_uuid()))
    .bind(name)
    .bind(phone)
    .bind(email)
    .execute(&pool)
    .await
    {
        panic!("failed to seed party: {error}");
    }
    party_id
}

pub async fn seed_partnership_application(
    applicant_user_id: UserId,
    state: &str,
    mut proposal: serde_json::Value,
    created: OffsetDateTime,
    updated: OffsetDateTime,
) -> PartnershipApplicationId {
    ensure_existing_listing_source_proposal_is_seeded(&mut proposal).await;
    let application_id = PartnershipApplicationId::new();
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        "INSERT INTO partnership_applications (partnership_application_id, applicant_user_id, business_state, proposal, created, updated) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(application_id.as_uuid())
    .bind(applicant_user_id.as_uuid())
    .bind(state)
    .bind(proposal)
    .bind(created)
    .bind(updated)
    .execute(&pool)
    .await
    {
        panic!("failed to seed partnership application: {error}");
    }
    application_id
}

pub async fn seed_partnership_for_search(
    party_name: &str,
    created: OffsetDateTime,
    updated: OffsetDateTime,
    member_user_ids: &[UserId],
    listing_source_ids: &[uuid::Uuid],
) -> (PartnershipId, PartyId) {
    let party_id = PartyId::new();
    let partnership_id = PartnershipId::new();
    let pool = get_postgres_client().await;
    let mut transaction = pool
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin partnership seed transaction: {error}"));

    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
        .bind(party_id.as_uuid())
        .bind(format!("api-partnership-party-{}", party_id.as_uuid()))
        .bind(party_name)
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed partnership party: {error}"));
    sqlx::query(
        "INSERT INTO partnerships (partnership_id, party_id, created, updated) VALUES ($1, $2, $3, $4)",
    )
    .bind(partnership_id.as_uuid())
    .bind(party_id.as_uuid())
    .bind(created)
    .bind(updated)
    .execute(&mut *transaction)
    .await
    .unwrap_or_else(|error| panic!("failed to seed partnership: {error}"));

    for user_id in member_user_ids {
        sqlx::query("INSERT INTO partnership_members (user_id, partnership_id) VALUES ($1, $2)")
            .bind(user_id.as_uuid())
            .bind(partnership_id.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_or_else(|error| panic!("failed to seed partnership member: {error}"));
    }
    for listing_source_id in listing_source_ids {
        let listing_source_id = ListingSourceId::try_from(*listing_source_id)
            .unwrap_or_else(|error| panic!("invalid ListingSource fixture ID: {error}"));
        sqlx::query(
            "INSERT INTO partnership_listing_source_grants (partnership_id, listing_source_id) VALUES ($1, $2)",
        )
        .bind(partnership_id.as_uuid())
        .bind(listing_source_id.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed partnership listing-source grant: {error}"));
    }

    transaction
        .commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit partnership seed transaction: {error}"));
    (partnership_id, party_id)
}

pub async fn seed_approved_partnership_application(
    applicant_user_id: UserId,
    created: OffsetDateTime,
    updated: OffsetDateTime,
) -> (PartnershipApplicationId, uuid::Uuid, uuid::Uuid) {
    let approved_listing_source_id = seed_listing_source_id().await;
    let pool = get_postgres_client().await;
    let approved_partnership_uuid = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT partnership.partnership_id FROM partnerships AS partnership JOIN listing_sources AS source ON source.operator_party_id = partnership.party_id WHERE source.listing_source_id = $1 ORDER BY partnership.partnership_id LIMIT 1",
    )
    .bind(approved_listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to find seeded partnership: {error}"));
    let approved_partnership_id = PartnershipId::try_from(approved_partnership_uuid)
        .unwrap_or_else(|error| panic!("invalid seeded Partnership ID: {error}"));
    let application_id = PartnershipApplicationId::new();
    if let Err(error) = sqlx::query(
        "INSERT INTO partnership_applications (partnership_application_id, applicant_user_id, business_state, proposal, approved_partnership_id, approved_listing_source_id, created, updated) VALUES ($1, $2, 'APPROVED', $3, $4, $5, $6, $7)",
    )
    .bind(application_id.as_uuid())
    .bind(applicant_user_id.as_uuid())
    .bind(serde_json::json!({
        "type": "EXISTING_LISTING_SOURCE",
        "listing_source_id": approved_listing_source_id.as_uuid(),
    }))
    .bind(approved_partnership_id.as_uuid())
    .bind(approved_listing_source_id.as_uuid())
    .bind(created)
    .bind(updated)
    .execute(&pool)
    .await
    {
        panic!("failed to seed approved partnership application: {error}");
    }
    (
        application_id,
        approved_partnership_id.into_uuid(),
        approved_listing_source_id.into_uuid(),
    )
}

pub async fn seed_user_with_consent(
    role: &'static str,
    show_unassessed_or_sensitive_content: bool,
) -> UserId {
    seed_user_with_tier_and_consent(role, UserTier::Free, show_unassessed_or_sensitive_content)
        .await
}

pub async fn seed_user_with_tier(role: &'static str, tier: UserTier) -> UserId {
    seed_user_with_tier_and_consent(role, tier, false).await
}

pub async fn seed_user_with_search_fields(
    role: &'static str,
    tier: UserTier,
    email: &str,
    first_name: &str,
    last_name: &str,
    created: OffsetDateTime,
    updated: OffsetDateTime,
) -> UserId {
    let user_id = UserId::new();
    let tier = match tier {
        UserTier::Free => "FREE",
        UserTier::Pro => "PRO",
        UserTier::Ultimate => "ULTIMATE",
    };
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO users (
            user_id, email, first_name, last_name, tier, role, created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(user_id.as_uuid())
    .bind(email)
    .bind(first_name)
    .bind(last_name)
    .bind(tier)
    .bind(role)
    .bind(created)
    .bind(updated)
    .execute(&pool)
    .await
    {
        panic!("failed to seed user search fixture: {error}");
    }
    let subject = format!("provider|opaque:{}", uuid::Uuid::new_v4());
    seed_user_cognito_identity(user_id, TEST_COGNITO_ISSUER, &subject).await;
    user_id
}

async fn seed_user_with_tier_and_consent(
    role: &'static str,
    tier: UserTier,
    show_unassessed_or_sensitive_content: bool,
) -> UserId {
    let user_id = UserId::new();
    let email = format!("{}@example.test", user_id.as_uuid());
    let tier = match tier {
        UserTier::Free => "FREE",
        UserTier::Pro => "PRO",
        UserTier::Ultimate => "ULTIMATE",
    };
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO users (user_id, email, show_unassessed_or_sensitive_content, tier, role)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(user_id.as_uuid())
    .bind(email)
    .bind(show_unassessed_or_sensitive_content)
    .bind(tier)
    .bind(role)
    .execute(&pool)
    .await
    {
        panic!("failed to seed user: {error}");
    }
    let subject = format!("provider|opaque:{}", uuid::Uuid::new_v4());
    seed_user_cognito_identity(user_id, TEST_COGNITO_ISSUER, &subject).await;
    user_id
}

pub fn cognito_access_token_for_test_user(user_id: UserId) -> String {
    format!("test-cognito-access.{user_id}.signature")
}

pub async fn seed_user_cognito_identity(
    user_id: UserId,
    issuer: &str,
    subject: &str,
) -> CognitoIdentity {
    let identity = CognitoIdentity {
        issuer: CognitoIssuer::try_from(issuer)
            .unwrap_or_else(|error| panic!("invalid Cognito issuer fixture: {error}")),
        subject: CognitoSubject::try_from(subject)
            .unwrap_or_else(|error| panic!("invalid Cognito subject fixture: {error}")),
    };
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO user_cognito_identities (issuer, subject, user_id)
        VALUES ($1, $2, $3)
        ON CONFLICT (user_id) DO UPDATE
        SET issuer = EXCLUDED.issuer, subject = EXCLUDED.subject
        "#,
    )
    .bind(identity.issuer.as_str())
    .bind(identity.subject.as_str())
    .bind(user_id.as_uuid())
    .execute(&pool)
    .await
    {
        panic!("failed to seed Cognito identity: {error}");
    }

    record_cognito_subject(user_id, identity.subject.clone());
    identity
}

pub async fn set_user_stripe_customer_id(user_id: UserId, stripe_customer_id: &str) {
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query("UPDATE users SET stripe_customer_id = $2 WHERE user_id = $1")
        .bind(user_id.as_uuid())
        .bind(stripe_customer_id)
        .execute(&pool)
        .await
    {
        panic!("failed to set user Stripe customer ID: {error}");
    }
}

pub async fn seed_active_watchlist_entries(user_id: UserId, count: usize) {
    for _ in 0..count {
        let product_listing_id = seed_product().await;
        seed_watchlist_entry(user_id, product_listing_id, "ACTIVE").await;
    }
}

pub async fn seed_inactive_watchlist_entry(user_id: UserId) -> ProductListingId {
    let product_listing_id = seed_product().await;
    seed_watchlist_entry(user_id, product_listing_id, "INACTIVE_BY_USER").await;
    product_listing_id
}

async fn seed_watchlist_entry(
    user_id: UserId,
    product_listing_id: ProductListingId,
    state: &'static str,
) {
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        "INSERT INTO product_listing_watchlist (user_id, product_listing_id, notifications, state, active_since, notifications_enabled_since) VALUES ($1, $2, true, $3, CASE WHEN $3 = 'ACTIVE' THEN now() ELSE NULL END, now())",
    )
    .bind(user_id.as_uuid())
    .bind(product_listing_id.as_uuid())
    .bind(state)
    .execute(&pool)
    .await
    {
        panic!("failed to seed watchlist entry: {error}");
    }
}

pub async fn seed_partnership_membership(user_id: UserId, listing_source_id: uuid::Uuid) {
    let listing_source_id = ListingSourceId::try_from(listing_source_id)
        .unwrap_or_else(|error| panic!("invalid ListingSource fixture ID: {error}"));
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO partnership_members (user_id, partnership_id)
        SELECT $1, partnership.partnership_id
        FROM listing_sources source
        JOIN partnerships partnership ON partnership.party_id = source.operator_party_id
        WHERE source.listing_source_id = $2
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(user_id.as_uuid())
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    {
        panic!("failed to seed partnership membership: {error}");
    }
}

pub async fn seed_operator_partnership_listing_source_grant(listing_source_id: uuid::Uuid) {
    let listing_source_id = ListingSourceId::try_from(listing_source_id)
        .unwrap_or_else(|error| panic!("invalid ListingSource fixture ID: {error}"));
    let pool = get_postgres_client().await;
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO partnership_listing_source_grants (partnership_id, listing_source_id)
        SELECT partnership.partnership_id, source.listing_source_id
        FROM listing_sources source
        JOIN partnerships partnership ON partnership.party_id = source.operator_party_id
        WHERE source.listing_source_id = $1
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    {
        panic!("failed to seed operator listing-source grant: {error}");
    }
}

pub async fn seed_access_token_for(user_id: UserId, scopes: HashSet<Scope>) -> RawAccessToken {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let repository_factory = user_postgres::SqlxAccessTokenRepositoryFactory::new();
    let raw = RawAccessToken::new();
    let token = AccessToken::create(NewAccessToken {
        id: AccessTokenId::new(),
        hashed_token: raw.clone().into(),
        user_id,
        name: AccessTokenName::from("api acceptance"),
        scopes,
        origin: AccessTokenOrigin::User,
        expires: None,
    });
    let mut tx = match unit_of_work.begin().await {
        Ok(tx) => tx,
        Err(error) => panic!("failed to begin access-token seed transaction: {error}"),
    };
    if let Err(error) = repository_factory
        .in_transaction(&mut tx)
        .insert(&token)
        .await
    {
        panic!("failed to seed access token: {error:?}");
    }
    if let Err(error) = tx.commit().await {
        panic!("failed to commit access-token seed transaction: {error}");
    }
    raw
}

pub async fn seed_listing_source() -> uuid::Uuid {
    seed_listing_source_id().await.into_uuid()
}

async fn seed_listing_source_id() -> ListingSourceId {
    let listing_source_id = ListingSourceId::new();
    seed_listing_source_with_id(listing_source_id).await;
    listing_source_id
}

async fn seed_listing_source_with_id(listing_source_id: ListingSourceId) {
    let party_id = PartyId::new();
    let partnership_id = PartnershipId::new();
    let pool = get_postgres_client().await;
    let mut transaction = pool
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin listing-source seed transaction: {error}"));

    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
        .bind(party_id.as_uuid())
        .bind(format!("api-acceptance-party-{}", party_id.as_uuid()))
        .bind(format!("API Acceptance Party {}", party_id.as_uuid()))
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed party: {error}"));
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, url, listing_source_type) VALUES ($1, $2, $3, $4, $5, 'DEALER')",
    )
    .bind(listing_source_id.as_uuid())
    .bind(format!(
        "api-acceptance-source-{}",
        listing_source_id.as_uuid()
    ))
    .bind(format!(
        "API Acceptance Listing Source {}",
        listing_source_id.as_uuid()
    ))
    .bind(party_id.as_uuid())
    .bind("https://api-acceptance.example/")
    .execute(&mut *transaction)
    .await
    .unwrap_or_else(|error| panic!("failed to seed listing source: {error}"));
    sqlx::query(
        "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, 'PARTNER_API')",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&mut *transaction)
    .await
    .unwrap_or_else(|error| panic!("failed to seed listing-source ingestion method: {error}"));
    sqlx::query("INSERT INTO partnerships (partnership_id, party_id) VALUES ($1, $2)")
        .bind(partnership_id.as_uuid())
        .bind(party_id.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed partnership: {error}"));
    transaction.commit().await.unwrap_or_else(|error| {
        panic!("failed to commit listing-source seed transaction: {error}")
    });
}

async fn ensure_existing_listing_source_proposal_is_seeded(proposal: &mut serde_json::Value) {
    let Some(listing_source_uuid) = proposal
        .get("type")
        .filter(|proposal_type| *proposal_type == "EXISTING_LISTING_SOURCE")
        .and_then(|_| proposal.get("listing_source_id"))
        .cloned()
        .and_then(|value| serde_json::from_value::<uuid::Uuid>(value).ok())
    else {
        return;
    };
    let listing_source_id = ListingSourceId::try_from(listing_source_uuid).unwrap_or_else(|_| {
        let listing_source_id = ListingSourceId::new();
        proposal["listing_source_id"] = serde_json::json!(listing_source_id.as_uuid());
        listing_source_id
    });

    let pool = get_postgres_client().await;
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM listing_sources WHERE listing_source_id = $1)",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to check existing proposal ListingSource: {error}"));
    if !exists {
        seed_listing_source_with_id(listing_source_id).await;
    }
}

pub async fn seed_listing_source_for_search(
    name: &str,
    operator_name: &str,
    ingestion_method: &str,
    referral_configuration: Option<serde_json::Value>,
) -> (uuid::Uuid, uuid::Uuid, String) {
    let party_id = PartyId::new();
    let listing_source_id = ListingSourceId::new();
    let listing_source_slug_id = format!("api-search-source-{}", listing_source_id.as_uuid());
    let pool = get_postgres_client().await;
    let mut transaction = pool.begin().await.unwrap_or_else(|error| {
        panic!("failed to begin search listing-source seed transaction: {error}")
    });

    sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
        .bind(party_id.as_uuid())
        .bind(format!("api-search-party-{}", party_id.as_uuid()))
        .bind(operator_name)
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed search operator party: {error}"));
    sqlx::query(
        "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, url, image, referral_configuration, listing_source_type) VALUES ($1, $2, $3, $4, $5, $6, $7, 'DEALER')",
    )
    .bind(listing_source_id.as_uuid())
    .bind(&listing_source_slug_id)
    .bind(name)
    .bind(party_id.as_uuid())
    .bind("https://listing-source-search.example/")
    .bind("https://listing-source-search.example/image.jpg")
    .bind(referral_configuration)
    .execute(&mut *transaction)
    .await
    .unwrap_or_else(|error| panic!("failed to seed search listing source: {error}"));
    sqlx::query(
        "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(ingestion_method)
    .execute(&mut *transaction)
    .await
    .unwrap_or_else(|error| panic!("failed to seed search ingestion method: {error}"));
    if ingestion_method == "WOOCOMMERCE" {
        sqlx::query(
            "INSERT INTO listing_source_woocommerce_ingestion_configurations (listing_source_id, webhook_secret) VALUES ($1, $2)",
        )
        .bind(listing_source_id.as_uuid())
        .bind("provider-secret")
        .execute(&mut *transaction)
        .await
        .unwrap_or_else(|error| panic!("failed to seed search provider secret: {error}"));
    }
    transaction.commit().await.unwrap_or_else(|error| {
        panic!("failed to commit search listing-source seed transaction: {error}")
    });

    (
        listing_source_id.into_uuid(),
        party_id.into_uuid(),
        listing_source_slug_id,
    )
}

pub async fn seed_product() -> ProductListingId {
    let listing_source_id = seed_listing_source_id().await;
    let product_listing_id = ProductListingId::new();
    let product_listing_title_slug_id = ProductListingSlugId::from_title_and_suffix(
        "acceptance product",
        &product_listing_id.as_uuid().simple().to_string()[26..],
    )
    .unwrap_or_else(|error| panic!("valid fixture title slug: {error}"));
    let event_id = EventId::new();
    let pool = get_postgres_client().await;
    seed_current_fx_snapshot(&pool).await;
    let mut tx = pool
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin product seed transaction: {error}"));
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO product_listings (
            product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id,
            embedding_source_event_id, listing_source_id, source_listing_id, availability, lifecycle, url
        ) VALUES ($1, $2, $3, $3, $3, $4, $5, 'AVAILABLE', 'ACTIVE', $6)
        "#,
    )
    .bind(product_listing_id.as_uuid())
    .bind(product_listing_title_slug_id.as_ref())
    .bind(event_id.as_uuid())
    .bind(listing_source_id.as_uuid())
    .bind(format!(
        "listing-source-product-{}",
        product_listing_id.as_uuid()
    ))
    .bind("https://api-acceptance.example/product")
    .execute(&mut *tx)
    .await
    {
        panic!("failed to seed product: {error}");
    }
    if let Err(error) = sqlx::query(
        r#"
        INSERT INTO product_listing_events (
            event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time
        )
        VALUES ($1, $2, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', $3, $4, now())
        "#,
    )
    .bind(event_id.as_uuid())
    .bind(product_listing_id.as_uuid())
    .bind(1_i16)
    .bind(serde_json::json!({
        "title": null,
        "description": null,
        "listingSourceId": listing_source_id.as_uuid().to_string(),
        "sourceListingId": format!("listing-source-product-{}", product_listing_id.as_uuid()),
        "pricing": {
            "price": null,
            "priceEstimateMin": null,
            "priceEstimateMax": null
        },
        "availability": "AVAILABLE",
        "url": "https://api-acceptance.example/product",
        "imageCount": 0,
        "auction": null
    }))
    .execute(&mut *tx)
    .await
    {
        panic!("failed to seed product event: {error}");
    }
    if let Err(error) = tx.commit().await {
        panic!("failed to commit product seed transaction: {error}");
    }
    product_listing_id
}

pub(super) async fn seed_current_fx_snapshot(pool: &sqlx::PgPool) {
    let fx_rate_id = FxRateId::new();
    if let Err(error) = sqlx::query(
        "INSERT INTO fx_rates (fx_rate_id, captured_at, source, source_event_id) VALUES ($1, now(), $2, $3)",
    )
    .bind(fx_rate_id.as_uuid())
    .bind("fxratesapi")
    .bind(fx_rate_id.as_uuid().to_string())
    .execute(pool)
    .await
    {
        panic!("failed to seed current FX snapshot: {error}");
    }

    for currency in [
        "EUR", "GBP", "USD", "AUD", "CAD", "NZD", "CNY", "BRL", "PLN", "TRY", "JPY", "CZK", "RUB",
        "AED", "SAR", "HKD", "SGD", "CHF", "ZAR", "SEK", "DKK", "NOK", "KRW", "INR", "TWD", "HUF",
        "RON", "MXN", "THB", "ARS",
    ] {
        if let Err(error) = sqlx::query(
            "INSERT INTO fx_rate_quotes (fx_rate_id, currency, units_per_eur) VALUES ($1, $2, $3)",
        )
        .bind(fx_rate_id.as_uuid())
        .bind(currency)
        .bind(if currency == "EUR" {
            1_000_000_i64
        } else {
            1_250_000_i64
        })
        .execute(pool)
        .await
        {
            panic!("failed to seed current FX quote: {error}");
        }
    }
}

fn url(value: &str) -> Url {
    match Url::parse(value) {
        Ok(url) => url,
        Err(error) => panic!("invalid test URL: {error}"),
    }
}

enum ProductListingSearchCacheTestPolicy {
    Disabled,
    Enabled {
        source_ttl: std::time::Duration,
        fx_latest_ttl: std::time::Duration,
    },
}

impl ProductListingSearchCacheTestPolicy {
    fn fx_cache_config(&self) -> FxSearchCacheConfig {
        let (enabled, latest_ttl) = match self {
            Self::Disabled => (false, std::time::Duration::from_secs(30)),
            Self::Enabled { fx_latest_ttl, .. } => (true, *fx_latest_ttl),
        };
        match FxSearchCacheConfig::new(enabled, 512, latest_ttl) {
            Ok(config) => config,
            Err(error) => panic!("invalid test FX cache policy: {error}"),
        }
    }

    fn source_cache_config(&self) -> product_listing_service::readers::SourceSearchCacheConfig {
        let (enabled, ttl) = match self {
            Self::Disabled => (false, std::time::Duration::from_secs(60)),
            Self::Enabled { source_ttl, .. } => (true, *source_ttl),
        };
        match product_listing_service::readers::SourceSearchCacheConfig::new(
            enabled,
            4_096,
            8 * 1024 * 1024,
            ttl,
        ) {
            Ok(config) => config,
            Err(error) => panic!("invalid test source cache policy: {error}"),
        }
    }
}

async fn test_state(
    search_embeddings: TestEmbeddingGenerator,
    search_cache_policy: ProductListingSearchCacheTestPolicy,
) -> AppState {
    let pool = get_postgres_client().await;
    seed_current_fx_snapshot(&pool).await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let authenticator = test_token_authenticator(&pool);
    let opensearch_client = get_opensearch_client().await;
    let product_listings_index = test_api::TestContext::current()
        .expect("search context")
        .product_listings_index()
        .expect("search index");
    let auctions_state = AuctionsState::new(
        Arc::new(CreateAuctionHandler::new(
            unit_of_work.clone(),
            SqlxAuctionRepositoryFactory::new(),
            SqlxAuctionEventAppenderFactory::new(),
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(GetAuctionHandler::new(
            SqlxAuctionDetailsReader::new(pool.clone()),
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(UpdateAuctionHandler::new(
            unit_of_work.clone(),
            SqlxAuctionRepositoryFactory::new(),
            SqlxAuctionEventAppenderFactory::new(),
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(SearchAdminAuctionsHandler::new(
            SqlxAdminAuctionSearchReader::new(pool.clone()),
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let admin_reader = SqlxAdminProductListingReader::new(pool.clone());
    let admin_mutations = Arc::new(AdminProductListingMutationHandler::new(
        unit_of_work.clone(),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
        SqlxAuctionReferenceValidatorFactory::new(),
        product_listing_postgres::SqlxListingSourceLifecycleGuardFactory::new(),
    ));
    let admin_product_listings_state = aura_historia_api::state::AdminProductListingsState::new(
        Arc::new(GetAdminProductListingHandler::new(
            admin_reader.clone(),
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(SearchAdminProductListingsHandler::new(
            admin_reader,
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        admin_mutations,
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let partner_management_reader = SqlxAdminProductListingReader::new(pool.clone());
    let partner_management_mutations = Arc::new(PartnerProductListingMutationHandler::new(
        unit_of_work.clone(),
        SqlxProductListingRepositoryFactory::new(),
        SqlxProductListingEventAppenderFactory::new(),
        partnership_postgres::SqlxListingSourceAuthorization::new(pool.clone()),
        SqlxAuctionReferenceValidatorFactory::new(),
        product_listing_postgres::SqlxListingSourceLifecycleGuardFactory::new(),
    ));
    let partner_product_listing_management_state =
        aura_historia_api::state::PartnerProductListingManagementState::new(
            Arc::new(GetPartnerProductListingHandler::new(
                partner_management_reader.clone(),
                partnership_postgres::SqlxListingSourceAuthorization::new(pool.clone()),
            )),
            Arc::new(ListPartnerProductListingsHandler::new(
                partner_management_reader,
                partnership_postgres::SqlxListingSourceAuthorization::new(pool.clone()),
            )),
            partner_management_mutations.clone(),
            partner_management_mutations.clone(),
            partner_management_mutations,
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        );
    let address_book = Arc::new(user_service::address_book::AddressBookHandler::new(
        unit_of_work.clone(),
        user_postgres::SqlxAddressBookFactory,
        geo_postgres::SqlxResolutionRepositoryFactory,
    ));
    let shipping = product_listing_service::shipping::ShippingEnrichment::new(
        Arc::new(shipping_service::assessment::AssessDeliveryHandler::new(
            unit_of_work.clone(),
            shipping_postgres::assessment::SqlxAssessmentReaderFactory,
            address_book.clone(),
        )),
        Arc::new(fxrate_postgres::SqlxFxRateSnapshotReader::new(pool.clone())),
    );
    let public_auctions_state = PublicAuctionsState::new(
        Arc::new(GetPublicAuctionHandler::new(
            SqlxPublicAuctionDetailsReader::new(pool.clone()),
        )),
        Arc::new(ListAuctionsHandler::new(SqlxAuctionDirectoryReader::new(
            pool.clone(),
        ))),
        Arc::new(GetAuctionCatalogueHandler::new(
            unit_of_work.clone(),
            SqlxAuctionCatalogueReaderFactory::new(),
            SqlxFxRateSnapshotRepositoryFactory,
            SqlxPublicAuctionDetailsReader::new(pool.clone()),
            shipping.clone(),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let create_listing_source = CreateListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let get_listing_source = GetListingSourceHandler::new(
        SqlxListingSourceReaders::new(pool.clone()),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let update_listing_source = UpdateListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let list_administered_listing_sources = ListAdministeredListingSourcesHandler::new(
        SqlxListingSourceAuthorization::new(pool.clone()),
    );
    let search_listing_sources = SearchListingSourcesHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceSearchReaderFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let create_party = CreatePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let get_party = GetPartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        party_postgres::SqlxPartyPartnershipReaderFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let update_party = UpdatePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        party_postgres::SqlxPartyPartnershipReaderFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let delete_party = DeletePartyHandler::new(
        unit_of_work.clone(),
        SqlxPartyRepositoryFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    );
    let search_parties = SearchPartiesHandler::new(
        unit_of_work.clone(),
        SqlxPartySearchReaderFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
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
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let list_admin_partnerships = ListAdminPartnershipsHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipSearchReaderFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let get_admin_partnership = GetAdminPartnershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipDetailsReaderFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let dissolve_partnership = DissolvePartnershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let grant_partnership_membership = GrantPartnershipMembershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        user_postgres::SqlxUserAccountReaderFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let revoke_partnership_membership = RevokePartnershipMembershipHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        user_postgres::SqlxUserAccountReaderFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let grant_partnership_listing_source = GrantPartnershipListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let revoke_partnership_listing_source = RevokePartnershipListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let get_partnership_application = GetPartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let mark_partnership_application_in_review = MarkPartnershipApplicationInReviewHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
    );
    let approve_partnership_application = ApprovePartnershipApplicationHandler::new(
        unit_of_work.clone(),
        SqlxPartnershipApplicationRepositoryFactory::new(),
        SqlxPartyRepositoryFactory::new(),
        SqlxListingSourceRepositoryFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxPartnershipRepositoryFactory::new(),
        SqlxListingSourceGrantRepositoryFactory::new(),
        user_postgres::SqlxUserAdminReaderFactory::new(),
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
        user_postgres::SqlxUserAdminReaderFactory::new(),
        NotificationCreationCoordinatorFactory::new(
            SqlxNotificationRepositoryFactory::new(),
            InitialExternalDeliveryPlanReaderFactory,
            SqlxNotificationDeliveryIntentRepositoryFactory::new(),
        ),
    );

    let products_state = ProductListingsState::new(
        Arc::new(GetProductListingHandler::new(
            unit_of_work.clone(),
            SqlxProductListingDetailsReaderFactory::new(),
            SqlxFxRateSnapshotRepositoryFactory,
            shipping.clone(),
        )),
        Arc::new(GetSimilarProductListingsHandler::new(
            unit_of_work.clone(),
            SqlxProductListingEmbeddingReaderFactory::new(),
            SqlxFxRateSnapshotRepositoryFactory,
            OpenSearchProductListingSimilarProductListingsReader::with_index(
                opensearch_client.clone(),
                product_listings_index.clone(),
            ),
            SqlxListingSourceSummaryReader::new(pool.clone()),
            SqlxProductListingUserStateReader::new(pool.clone()),
            SqlxProductListingContentAssessmentReader::new(pool.clone()),
            shipping.clone(),
        )),
        Arc::new(SearchProductListingsHandler::new(
            OpenSearchProductListingSearchReader::with_index(
                opensearch_client.clone(),
                product_listings_index.clone(),
            ),
            CachedFxRateSnapshotReader::new(
                SqlxFxRateSnapshotReader::new(pool.clone()),
                search_cache_policy.fx_cache_config(),
            ),
            search_embeddings,
            product_listing_service::readers::CachedListingSourceSummaryReader::new(
                SqlxListingSourceSummaryReader::new(pool.clone()),
                search_cache_policy.source_cache_config(),
            ),
            SqlxProductListingUserStateReader::new(pool.clone()),
            SqlxProductListingContentAssessmentReader::new(pool.clone()),
            shipping.clone(),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    )
    .with_product_listing_history(Arc::new(GetProductListingHistoryHandler::new(
        unit_of_work.clone(),
        SqlxProductListingHistoryReaderFactory::new(),
        SqlxFxRateSnapshotReader::new(pool.clone()),
    )));

    let runtime = aura_historia_runtime::Runtime::from_pool(pool.clone());
    let partner_product_listings_state = PartnerProductListingsState::new(
        runtime.partner_product_listing_batches().batches.clone(),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let webhooks_state = WebhooksState::new(
        Arc::new(WoocommerceWebhookIntake::new(
            SqlxListingSourceReaders::new(pool.clone()),
            SqlxListingSourceReaders::new(pool.clone()),
            SubmitPartnerProductListingIngestionHandler::new(
                RecordingWoocommerceIngestionPublisher::new(),
            ),
            AuthorizeProductListingRawCaptureHandler::new(
                unit_of_work.clone(),
                SqlxPartnerProductListingAuthorizerFactory::new(),
            ),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let public_listing_sources = runtime.public_listing_sources();
    let listing_sources_state = ListingSourcesState::new(
        Arc::new(create_listing_source),
        Arc::new(get_listing_source),
        Arc::new(update_listing_source),
        Arc::new(list_administered_listing_sources),
        Arc::new(search_listing_sources),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    )
    .with_ingestion_configuration(Arc::new(
        PutListingSourceIngestionConfigurationHandler::new(
            unit_of_work.clone(),
            SqlxListingSourceRepositoryFactory::new(),
            SqlxListingSourceAuthorization::new(pool.clone()),
        ),
    ))
    .with_delete(Arc::new(DeleteListingSourceHandler::new(
        unit_of_work.clone(),
        SqlxListingSourceRepositoryFactory::new(),
        CheckUserAdminHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        ),
    )))
    .with_public_reads(
        Arc::clone(&public_listing_sources.search),
        Arc::clone(&public_listing_sources.get_by_slug),
        Arc::clone(&public_listing_sources.coverage),
        PublicListingSourceReadBudget::new(4, std::time::Duration::from_millis(500)),
    );
    let coverage_estimates_state = {
        use listing_source_service::use_cases::coverage_estimates::*;
        let admin = || {
            CheckUserAdminHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            )
        };
        aura_historia_api::state::CoverageEstimatesState {
            list: Arc::new(ListCoverageEstimatesHandler::new(
                unit_of_work.clone(),
                listing_source_postgres::SqlxListingSourceCoverageEstimateFactory,
                admin(),
            )),
            replace: Arc::new(ReplaceCoverageEstimateHandler::new(
                unit_of_work.clone(),
                listing_source_postgres::SqlxListingSourceCoverageEstimateFactory,
                admin(),
            )),
            remove: Arc::new(RemoveCoverageEstimateHandler::new(
                unit_of_work.clone(),
                listing_source_postgres::SqlxListingSourceCoverageEstimateFactory,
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

    let users_state = UsersState::new(
        Arc::new(GetOwnUserHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAccountReaderFactory::new(),
        )),
        Arc::new(AdminGetUserHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAccountReaderFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(SearchUsersHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserSearchReaderFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(UpdateUserProfileHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(UpdateUserProfileHandler::new_admin_only(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(ChangeUserRoleHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(ChangeUserTierHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserTierEntitlementsFactory::new(),
        )),
        Arc::new(DeleteUserHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxMarketingConsentIntentRepository::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserIdentityDeletionStoreFactory,
        )),
        Arc::new(DeleteUserHandler::new_admin_only(
            unit_of_work.clone(),
            user_postgres::SqlxMarketingConsentIntentRepository::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserIdentityDeletionStoreFactory,
        )),
        Arc::new(SuspendUserHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(UnsuspendUserHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(RevokeUserSessionsHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserCognitoIdentityRegistryFactory::new(),
            SuccessfulUserSessionRevoker::new(),
        )),
        Arc::new(CreateAccessTokenHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
        )),
        Arc::new(ListAccessTokensHandler::new(
            user_postgres::SqlxAccessTokenListReader::new(pool.clone()),
        )),
        Arc::new(ListAdminAccessTokensHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAdminAccessTokenListReaderFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserAccountReaderFactory::new(),
        )),
        Arc::new(GetAccessTokenHandler::new(
            user_postgres::SqlxAccessTokenDetailsReader::new(pool.clone()),
        )),
        Arc::new(UpdateAccessTokenHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
        )),
        Arc::new(DeleteAccessTokenHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(DeleteAccessTokenHandler::new_admin_only(
            unit_of_work.clone(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
        )),
        Arc::new(DeleteAccessTokensHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
            user_postgres::SqlxUserAdminReaderFactory::new(),
            user_postgres::SqlxUserAccountReaderFactory::new(),
        )),
        Arc::new(DisconnectOAuthClientHandler::new(
            unit_of_work.clone(),
            SqlxAuthorizationCodeRepositoryFactory::new(),
            SqlxOAuthConnectionRepositoryFactory::new(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let search_filter_reader = SqlxSearchFilterReader::new(pool.clone());
    let search_filter_listing_sources: Arc<
        dyn listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::GetPublicListingSourcesByIdsUseCase,
    > = Arc::new(
        listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::GetPublicListingSourcesByIdsHandler::new(
            unit_of_work.clone(),
            listing_source_postgres::SqlxPublicListingSourceDetailsReaderFactory::new(),
        ),
    );
    let admin_search_filters_state = state::AdminSearchFiltersState::new(
        Arc::new(
            search_filter_service::use_cases::GetAdminSearchFilterHandler::new(
                search_filter_reader.clone(),
                CheckUserAdminHandler::new(
                    unit_of_work.clone(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                ),
                Arc::clone(&search_filter_listing_sources),
            ),
        ),
        Arc::new(
            search_filter_service::use_cases::SearchAdminSearchFiltersHandler::new(
                search_filter_reader.clone(),
                CheckUserAdminHandler::new(
                    unit_of_work.clone(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                ),
                Arc::clone(&search_filter_listing_sources),
            ),
        ),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );
    let search_filters_state = SearchFiltersState::new(
        Arc::new(ListOwnedSearchFiltersHandler::new(
            search_filter_reader.clone(),
            Arc::clone(&search_filter_listing_sources),
        )),
        Arc::new(
            CreateSearchFilterHandler::new(
                unit_of_work.clone(),
                SqlxSearchFilterRepositoryFactory,
                TestEmbeddingGenerator::Success,
                TestSearchIntentTranslator,
                SqlxSearchFilterQuotaReaderFactory,
                user_postgres::SqlxUserTierEntitlementsFactory::new(),
                Arc::clone(&search_filter_listing_sources),
            )
            .with_shipping_destinations(address_book.clone()),
        ),
        Arc::new(GetOwnedSearchFilterHandler::new(
            search_filter_reader.clone(),
            Arc::clone(&search_filter_listing_sources),
        )),
        Arc::new(
            UpdateOwnedSearchFilterHandler::new(
                unit_of_work.clone(),
                SqlxSearchFilterRepositoryFactory,
                TestEmbeddingGenerator::Success,
                TestSearchIntentTranslator,
                search_filter_reader.clone(),
                SqlxSearchFilterQuotaReaderFactory,
                user_postgres::SqlxUserTierEntitlementsFactory::new(),
                search_filter_listing_sources,
            )
            .with_shipping_destinations(address_book.clone()),
        ),
        Arc::new(DeleteOwnedSearchFilterHandler::new(
            unit_of_work.clone(),
            SqlxSearchFilterRepositoryFactory,
        )),
        Arc::new(ListSearchFilterMatchesHandler::new(
            unit_of_work.clone(),
            search_filter_reader.clone(),
            SqlxProductListingDetailsBatchReader::new(pool.clone()),
            SqlxFxRateSnapshotRepositoryFactory,
            shipping.clone(),
        )),
        Arc::new(UpdateSearchFilterMatchFeedbackHandler::new(
            unit_of_work.clone(),
            SqlxSearchFilterRepositoryFactory,
            SqlxSearchFilterMatchRepositoryFactory,
        )),
        Arc::new(PreviewSearchFilterMatchesHandler::new(
            unit_of_work.clone(),
            user_postgres::SqlxUserTierEntitlementsFactory::new(),
            TestEmbeddingGenerator::Success,
            TestSearchIntentTranslator,
            SqlxFxRateSnapshotReader::new(pool.clone()),
            OpenSearchProductListingSearchReader::with_index(
                opensearch_client.clone(),
                product_listings_index.clone(),
            ),
            product_listing_postgres::SqlxProductListingSearchFilterMatchSourceReaderFactory::new(),
            AcceptingTestClassifier,
            product_listing_service::use_cases::ProductListingSearchPresentation::new(
                SqlxListingSourceSummaryReader::new(pool.clone()),
                SqlxProductListingUserStateReader::new(pool.clone()),
                SqlxProductListingContentAssessmentReader::new(pool.clone()),
                shipping.clone(),
            ),
            SearchFilterMatchPreviewPolicy {
                should_show_threshold: classifier_model::Probability::new(0.5)
                    .unwrap_or_else(|error| panic!("invalid preview threshold: {error}")),
                classification_deadline: SEARCH_FILTER_MATCH_PREVIEW_CLASSIFICATION_DEADLINE,
            },
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let notifications_state = NotificationsState::new(
        Arc::new(ListNotificationsHandler::new(
            SqlxNotificationListReader::new(pool.clone()),
        )),
        Arc::new(UpdateNotificationSeenHandler::new(
            SqlxNotificationSeenWriter::new(pool.clone()),
        )),
        Arc::new(UpdateNotificationsSeenHandler::new(
            SqlxNotificationSeenWriter::new(pool.clone()),
        )),
        Arc::new(UpdateAllNotificationsSeenHandler::new(
            SqlxNotificationSeenWriter::new(pool.clone()),
        )),
        Arc::new(DeleteNotificationHandler::new(
            SqlxNotificationDeleter::new(pool.clone()),
        )),
        Arc::new(DeleteNotificationsHandler::new(
            SqlxNotificationDeleter::new(pool.clone()),
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let watchlist_state = WatchlistState::new(
        Arc::new(ListWatchlistHandler::new(
            unit_of_work.clone(),
            SqlxProductListingWatchlistDetailsReaderFactory::new(),
            SqlxFxRateSnapshotRepositoryFactory,
            shipping.clone(),
        )),
        Arc::new(WatchProductListingHandler::new(
            unit_of_work.clone(),
            SqlxWatchlistRepositoryFactory,
            SqlxWatchlistQuotaReaderFactory,
            user_postgres::SqlxUserTierEntitlementsFactory::new(),
            SqlxProductListingLifecycleGuardFactory::new(),
        )),
        Arc::new(UpdateWatchlistProductListingHandler::new(
            unit_of_work.clone(),
            SqlxWatchlistRepositoryFactory,
            SqlxWatchlistQuotaReaderFactory,
            user_postgres::SqlxUserTierEntitlementsFactory::new(),
            SqlxProductListingLifecycleGuardFactory::new(),
            SqlxProductListingDetailsReaderFactory::new(),
            SqlxFxRateSnapshotRepositoryFactory,
            shipping.clone(),
        )),
        Arc::new(UnwatchProductListingHandler::new(
            unit_of_work.clone(),
            SqlxWatchlistRepositoryFactory,
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let partnership_applications_state = PartnershipApplicationsState::new(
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

    let billing_prices = BillingPriceIds {
        pro_monthly: "price_pro_monthly".to_owned(),
        pro_yearly: "price_pro_yearly".to_owned(),
        ultimate_monthly: "price_ultimate_monthly".to_owned(),
        ultimate_yearly: "price_ultimate_yearly".to_owned(),
    };
    let billing_state = BillingState::new(
        Arc::new(CreateBillingCheckoutSessionHandler::new(
            GetOwnUserHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAccountReaderFactory::new(),
            ),
            AssociateUserStripeCustomerIdHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserRepositoryFactory::new(),
            ),
            TestStripeBilling,
            TestStripeBilling,
            billing_prices.clone(),
        )),
        Arc::new(CreateBillingPortalSessionHandler::new(
            GetOwnUserHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAccountReaderFactory::new(),
            ),
            TestStripeBilling,
        )),
        Arc::new(CreateBillingManagementSessionHandler::new(
            GetOwnUserHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserAccountReaderFactory::new(),
            ),
            AssociateUserStripeCustomerIdHandler::new(
                unit_of_work.clone(),
                user_postgres::SqlxUserRepositoryFactory::new(),
            ),
            TestStripeBilling,
            TestStripeBilling,
            TestStripeBilling,
            billing_prices,
        )),
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
    );

    let oauth_state = oauth_state(
        &pool,
        Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        MetadataDocumentClients::new(
            MetadataDocumentClientPolicy::Disabled,
            HttpClientMetadataDocumentSource::new(),
        ),
    );
    state::AppState::new()
        .with_auctions(auctions_state)
        .with_admin_product_listings(admin_product_listings_state)
        .with_admin_search_filters(admin_search_filters_state)
        .with_public_auctions(public_auctions_state)
        .with_admin_overview(AdminOverviewState::new(
            AdminOverviewUseCases {
                get_overview: Arc::new(GetAdminOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
                get_listing_source_overview: Arc::new(GetAdminListingSourceOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminListingSourceOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
                get_product_listing_overview: Arc::new(GetAdminProductListingOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminProductListingOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
                get_user_overview: Arc::new(GetAdminUserOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminUserOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
                get_search_filter_overview: Arc::new(GetAdminSearchFilterOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminSearchFilterOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
                get_watchlist_overview: Arc::new(GetAdminWatchlistOverviewHandler::new(
                    unit_of_work.clone(),
                    SqlxAdminWatchlistOverviewReaderFactory::new(),
                    SqlxAdminDailyStatisticsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                )),
            },
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_public_overview(state::PublicOverviewState::new(Arc::new(
            product_listing_service::use_cases::GetPublicCatalogueOverviewHandler::new(
                unit_of_work.clone(),
                product_listing_postgres::SqlxPublicCatalogueOverviewReaderFactory::new(),
            ),
        )))
        .with_parties(parties_state)
        .with_users(users_state)
        .with_user_addresses(state::UserAddressesState {
            commands: runtime.private_addresses().commands.clone(),
            queries: runtime.private_addresses().queries.clone(),
            authenticator: Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        })
        .with_watchlist(watchlist_state)
        .with_partnership_applications(partnership_applications_state)
        .with_content_notices(state::ContentNoticesState::new(
            Arc::new(
                content_notice_service::use_cases::commands::submit_content_notice::SubmitContentNoticeHandler::new(
                    unit_of_work.clone(),
                    content_notice_postgres::SqlxContentNoticeTargetReaderFactory::new(),
                    content_notice_postgres::SqlxContentNoticeRepositoryFactory::new(),
                    content_notice_postgres::SqlxContentNoticeSubmissionHistoryFactory::new(),
                    notification_postgres::SqlxExternalEmailOutboxFactory::new(),
                    content_notice_service::ports::SystemContentNoticeClock,
                ),
            ),
            Arc::new(
                content_notice_service::use_cases::queries::list_admin_content_notices::ListAdminContentNoticesHandler::new(
                    unit_of_work.clone(),
                    content_notice_postgres::SqlxContentNoticeAdminSearchReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                ),
            ),
            Arc::new(
                content_notice_service::use_cases::queries::get_admin_content_notice::GetAdminContentNoticeHandler::new(
                    unit_of_work.clone(),
                    content_notice_postgres::SqlxContentNoticeDetailsReaderFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                ),
            ),
            Arc::new(
                content_notice_service::use_cases::commands::decide_content_notice::DecideContentNoticeHandler::new(
                    unit_of_work.clone(),
                    content_notice_postgres::SqlxContentNoticeRepositoryFactory::new(),
                    user_postgres::SqlxUserAdminReaderFactory::new(),
                    content_notice_service::target_removal::ContentNoticeTargetRemovals::new(
                        listing_source_postgres::SqlxListingSourceRepositoryFactory::new(),
                        product_listing_postgres::SqlxListingSourceListingJobsFactory::new(),
                        product_listing_postgres::SqlxProductListingRepositoryFactory::new(),
                        product_listing_postgres::SqlxProductListingEventAppenderFactory::new(),
                    ),
                    notification_postgres::SqlxExternalEmailOutboxFactory::new(),
                    content_notice_service::ports::SystemContentNoticeClock,
                ),
            ),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_partnerships(partnerships_state)
        .with_listing_sources(listing_sources_state)
        .with_coverage_estimates(coverage_estimates_state)
        .with_newsletter(NewsletterState::new(
            Arc::new(SuccessfulNewsletterRequest),
            Arc::new(SuccessfulNewsletterConfirmation),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_products(products_state)
        .with_partner_product_listings(partner_product_listings_state)
        .with_partner_product_listing_management(partner_product_listing_management_state)
        .with_async_partner_product_listings(AsyncPartnerProductListingsState::new(
            Arc::new(SubmitPartnerProductListingIngestionHandler::new(
                RecordingWoocommerceIngestionPublisher::new(),
            )),
            Arc::clone(&authenticator) as Arc<dyn TokenAuthenticator>,
        ))
        .with_webhooks(webhooks_state)
        .with_oauth(oauth_state)
        .with_agent_discovery(
            aura_historia_api::agent_discovery::AgentDiscoveryState::new(
                oauth_core::resource::AuraResourcePolicy::production(),
            ),
        )
        .with_search_filters(search_filters_state)
        .with_notifications(notifications_state)
        .with_billing(billing_state)
}

fn test_token_authenticator(pool: &sqlx::PgPool) -> Arc<dyn TokenAuthenticator> {
    Arc::new(UserAuthenticationAuthenticator::new(
        ApiAuthService::new(
            TestJwtAuthenticator,
            AuraAccessTokenAuthenticator::new(
                user_service::use_cases::AuthenticateAccessTokenHandler::new(
                    user_postgres::SqlxAccessTokenAuthenticationReader::new(pool.clone()),
                ),
            ),
        ),
        AuthenticateUserHandler::new(user_postgres::SqlxUserAuthenticationReader::new(
            pool.clone(),
        )),
        user_activity(pool),
    ))
}

fn user_activity(
    pool: &sqlx::PgPool,
) -> Arc<dyn user_service::use_cases::RecordUserActivityUseCase> {
    Arc::new(user_service::use_cases::RecordUserActivityHandler::new(
        user_postgres::SqlxUserActivityWriter::new(pool.clone()),
        user_service::ports::SystemUserActivityClock,
    ))
}

fn oauth_state(
    pool: &sqlx::PgPool,
    authenticator: Arc<dyn TokenAuthenticator>,
    metadata_document_clients: MetadataDocumentClients<HttpClientMetadataDocumentSource>,
) -> OAuthState {
    let credentials = MetadataDocumentClientCredentials::new(
        metadata_document_clients.policy().clone(),
        Default::default(),
    );
    OAuthState::new(
        Arc::new(CreateOAuthClientHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(ListOAuthClientsHandler::new(
            SqlxOAuthClientListReader::new(pool.clone()),
            CheckUserAdminHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(GetOAuthClientHandler::new(
            SqlxOAuthClientDetailsReader::new(pool.clone()),
            CheckUserAdminHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(GetOAuthConsentClientHandler::new(
            SqlxOAuthClientDetailsReader::new(pool.clone()),
        )),
        Arc::new(GetMetadataDocumentConsentClientHandler::new(
            metadata_document_clients.clone(),
            SqlxOAuthConnectionGrantReader::new(pool.clone()),
        )),
        Arc::new(UpdateOAuthClientHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(DeleteOAuthClientHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxOAuthClientRepositoryFactory::new(),
            CheckUserAdminHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                user_postgres::SqlxUserAdminReaderFactory::new(),
            ),
        )),
        Arc::new(AuthorizeHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxOAuthClientRepositoryFactory::new(),
            SqlxAuthorizationCodeRepositoryFactory::new(),
            SqlxOAuthConnectionRepositoryFactory::new(),
            metadata_document_clients.clone(),
            oauth_core::resource::AuraResourcePolicy::production(),
        )),
        Arc::new(TokenByAuthorizationCodeHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            TokenExchangeStores {
                clients: SqlxOAuthClientRepositoryFactory::new(),
                codes: SqlxAuthorizationCodeRepositoryFactory::new(),
                exchange_codes: SqlxThirdPartyExchangeCodeRepositoryFactory::new(),
                access_tokens: user_postgres::SqlxAccessTokenRepositoryFactory::new(),
                connections: SqlxOAuthConnectionRepositoryFactory::new(),
                refresh_token_families: SqlxRefreshTokenFamilyRepositoryFactory::new(),
            },
            credentials.clone(),
            oauth_core::resource::AuraResourcePolicy::production(),
        )),
        Arc::new(TokenByRefreshTokenHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxOAuthConnectionRepositoryFactory::new(),
            SqlxRefreshTokenFamilyRepositoryFactory::new(),
            user_postgres::SqlxAccessTokenRepositoryFactory::new(),
            credentials.clone(),
            oauth_core::resource::AuraResourcePolicy::production(),
        )),
        Arc::new(TokenByThirdPartyCodeHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxThirdPartyExchangeCodeRepositoryFactory::new(),
        )),
        Arc::new(RevokeTokenHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            RevocationStores {
                clients: SqlxOAuthClientRepositoryFactory::new(),
                access_tokens: user_postgres::SqlxAccessTokenRepositoryFactory::new(),
                connections: SqlxOAuthConnectionRepositoryFactory::new(),
                refresh_token_families: SqlxRefreshTokenFamilyRepositoryFactory::new(),
            },
            credentials,
        )),
        Arc::new(IntrospectTokenHandler::new(
            SqlxOAuthClientAuthenticationReader::new(pool.clone()),
            user_postgres::SqlxAccessTokenAuthenticationReader::new(pool.clone()),
        )),
        authenticator,
        oauth_core::resource::AuraResourcePolicy::production(),
        metadata_document_clients.policy().clone(),
    )
}

struct TestJwtAuthenticator;

#[async_trait::async_trait]
impl TokenAuthenticator for TestJwtAuthenticator {
    async fn authenticate(
        &self,
        bearer_token: &str,
        _metadata: &RequestMetadata,
    ) -> Result<TransportPrincipal, AuthError> {
        let mut parts = bearer_token.split('.');
        let (Some("test-cognito-access"), Some(user_id), Some("signature"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(AuthError::InvalidCredentials);
        };
        let user_id = user_id
            .parse::<UserId>()
            .map_err(|_| AuthError::InvalidCredentials)?;
        Ok(TransportPrincipal::User {
            user_id,
            auth_method: AuthMethod::CognitoJwt,
            capabilities: std::collections::BTreeSet::new(),
        })
    }
}

/// Host whose Client ID Metadata Documents the local acceptance origin serves.
pub const METADATA_DOCUMENT_HOST: &str = "agent.test";
/// Host the acceptance policy denies.
pub const DENIED_METADATA_DOCUMENT_HOST: &str = "denied.test";
/// The loopback callback the acceptance documents list; requests may use any port.
pub const METADATA_DOCUMENT_CALLBACK: &str = "http://127.0.0.1/callback";
const METADATA_DOCUMENT_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(750);

/// The API with metadata document clients enabled. Documents of [`METADATA_DOCUMENT_HOST`]
/// come from a context-owned loopback origin; every other host keeps the production policy.
pub fn metadata_document_api_app() -> Pin<Box<dyn Future<Output = axum::Router> + Send>> {
    Box::pin(async {
        let pool = get_postgres_client().await;
        let origin = start_metadata_document_origin().await;
        let state = test_state(
            TestEmbeddingGenerator::Success,
            ProductListingSearchCacheTestPolicy::Disabled,
        )
        .await;
        app(state.with_oauth(oauth_state(
            &pool,
            test_token_authenticator(&pool),
            MetadataDocumentClients::new(
                MetadataDocumentClientPolicy::Enabled {
                    denied_hosts: DeniedMetadataDocumentHosts::parse([
                        DENIED_METADATA_DOCUMENT_HOST,
                    ])
                    .unwrap(),
                },
                HttpClientMetadataDocumentSource::with_loopback_test_origin(
                    METADATA_DOCUMENT_HOST,
                    origin,
                    METADATA_DOCUMENT_FETCH_TIMEOUT,
                ),
            ),
        )))
    })
}

/// The document a public agent publishes at `https://agent.test{path}`.
pub fn metadata_document(path: &str) -> serde_json::Value {
    serde_json::json!({
        "client_id": format!("https://{METADATA_DOCUMENT_HOST}{path}"),
        "client_name": "Acceptance Agent",
        "client_uri": format!("https://{METADATA_DOCUMENT_HOST}"),
        "redirect_uris": [METADATA_DOCUMENT_CALLBACK, "http://localhost/callback"],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    })
}

/// Serves valid and deliberately broken documents until the context shuts down.
async fn start_metadata_document_origin() -> std::net::SocketAddr {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::get;

    fn json(document: serde_json::Value) -> axum::response::Response {
        (
            [(header::CONTENT_TYPE, "application/json")],
            document.to_string(),
        )
            .into_response()
    }
    let routes = axum::Router::new()
        .route(
            "/oauth/client.json",
            get(|| async {
                let mut response = json(metadata_document("/oauth/client.json"));
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("max-age=60"),
                );
                response
            }),
        )
        .route(
            "/oauth/mismatch.json",
            get(|| async { json(metadata_document("/oauth/other.json")) }),
        )
        .route(
            "/oauth/redirect.json",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "/oauth/client.json")],
                )
                    .into_response()
            }),
        )
        .route(
            "/oauth/oversized.json",
            get(|| async {
                let mut document = metadata_document("/oauth/oversized.json");
                document["software_statement"] = serde_json::json!("x".repeat(6 * 1024));
                json(document)
            }),
        )
        .route(
            "/oauth/slow.json",
            get(|| async {
                tokio::time::sleep(METADATA_DOCUMENT_FETCH_TIMEOUT * 2).await;
                json(metadata_document("/oauth/slow.json"))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, mut stopping) = tokio::sync::watch::channel(false);
    let (task_sender, task_receiver) =
        tokio::sync::oneshot::channel::<tokio::task::JoinHandle<()>>();
    test_api::TestContext::current()
        .expect("metadata document origin context")
        .on_shutdown(async move {
            stop.send_replace(true);
            task_receiver.await?.await?;
            Ok(())
        })
        .expect("register metadata document origin shutdown before spawning");
    let task = tokio::spawn(async move {
        axum::serve(listener, routes)
            .with_graceful_shutdown(async move {
                let _ = stopping.changed().await;
            })
            .await
            .unwrap();
    });
    if task_sender.send(task).is_err() {
        panic!("metadata document origin shutdown ownership was lost");
    }
    address
}
