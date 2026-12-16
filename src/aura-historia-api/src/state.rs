use crate::auth::TokenAuthenticator;
use admin_overview_service::{
    GetAdminListingSourceOverviewUseCase, GetAdminOverviewUseCase,
    GetAdminProductListingOverviewUseCase, GetAdminSearchFilterOverviewUseCase,
    GetAdminUserOverviewUseCase, GetAdminWatchlistOverviewUseCase,
};
use async_trait::async_trait;
use auction_service::use_cases::{
    commands::{create_auction::CreateAuctionUseCase, update_auction::UpdateAuctionUseCase},
    queries::{
        get_auction::GetAuctionUseCase, get_public_auction::GetPublicAuctionUseCase,
        list_auctions::ListAuctionsUseCase, search_admin_auctions::SearchAdminAuctionsUseCase,
    },
};
use billing_service::use_cases::{
    CreateBillingCheckoutSessionUseCase, CreateBillingManagementSessionUseCase,
    CreateBillingPortalSessionUseCase,
};
use content_notice_service::use_cases::queries::get_admin_content_notice::GetAdminContentNoticeUseCase;
use content_notice_service::use_cases::queries::list_admin_content_notices::ListAdminContentNoticesUseCase;
use listing_source_service::use_cases::commands::create_listing_source::CreateListingSourceUseCase;
use listing_source_service::use_cases::commands::delete_listing_source::DeleteListingSourceUseCase;
use listing_source_service::use_cases::commands::listing_source_lifecycle::{
    ReinstateListingSourceUseCase, WithdrawListingSourceUseCase,
};
use listing_source_service::use_cases::commands::update_listing_source::UpdateListingSourceUseCase;
use listing_source_service::use_cases::queries::get_listing_source::GetListingSourceUseCase;
use listing_source_service::use_cases::queries::get_public_listing_source_by_slug::GetPublicListingSourceBySlugUseCase;
use listing_source_service::use_cases::queries::get_public_listing_source_coverage::GetPublicListingSourceCoverageUseCase;
use listing_source_service::use_cases::queries::search_listing_sources::SearchListingSourcesUseCase;
use listing_source_service::use_cases::queries::search_public_listing_sources::SearchPublicListingSourcesUseCase;
use notification_service::use_cases::commands::delete_notification::DeleteNotificationUseCase;
use notification_service::use_cases::commands::delete_notifications::DeleteNotificationsUseCase;
use notification_service::use_cases::commands::update_all_notifications_seen::UpdateAllNotificationsSeenUseCase;
use notification_service::use_cases::commands::update_notification_seen::UpdateNotificationSeenUseCase;
use notification_service::use_cases::commands::update_notifications_seen::UpdateNotificationsSeenUseCase;
use notification_service::use_cases::queries::list_notifications::ListNotificationsUseCase;
use oauth_core::metadata_document_client::MetadataDocumentClientPolicy;
use oauth_service::use_cases::{
    AuthorizeUseCase, CreateOAuthClientUseCase, DeleteOAuthClientUseCase,
    DisconnectOAuthClientUseCase, GetMetadataDocumentConsentClientUseCase, GetOAuthClientUseCase,
    GetOAuthConsentClientUseCase, IntrospectTokenUseCase, ListOAuthClientsUseCase,
    RevokeTokenUseCase, TokenByAuthorizationCodeUseCase, TokenByRefreshTokenUseCase,
    TokenByThirdPartyCodeUseCase, UpdateOAuthClientUseCase,
};
use partnership_service::use_cases::commands::put_listing_source_ingestion_configuration::PutListingSourceIngestionConfigurationUseCase;
use partnership_service::use_cases::queries::get_admin_partnership::GetAdminPartnershipUseCase;
use partnership_service::use_cases::queries::list_admin_partnerships::ListAdminPartnershipsUseCase;
use partnership_service::use_cases::queries::list_administered_listing_sources::ListAdministeredListingSourcesUseCase;
use partnership_service::use_cases::{
    commands::{
        approve_partnership_application::ApprovePartnershipApplicationUseCase,
        dissolve_partnership::DissolvePartnershipUseCase,
        grant_partnership_listing_source::GrantPartnershipListingSourceUseCase,
        grant_partnership_membership::GrantPartnershipMembershipUseCase,
        mark_partnership_application_in_review::MarkPartnershipApplicationInReviewUseCase,
        reject_partnership_application::RejectPartnershipApplicationUseCase,
        revoke_partnership_listing_source::RevokePartnershipListingSourceUseCase,
        revoke_partnership_membership::RevokePartnershipMembershipUseCase,
        submit_partnership_application::SubmitPartnershipApplicationUseCase,
        withdraw_partnership_application::WithdrawPartnershipApplicationUseCase,
    },
    queries::{
        get_own_partnership_application::GetOwnPartnershipApplicationUseCase,
        get_partnership_application::GetPartnershipApplicationUseCase,
        list_admin_partnership_applications::ListAdminPartnershipApplicationsUseCase,
        list_own_partnership_applications::ListOwnPartnershipApplicationsUseCase,
    },
};
use party_service::use_cases::commands::create_party::CreatePartyUseCase;
use party_service::use_cases::commands::delete_party::DeletePartyUseCase;
use party_service::use_cases::commands::update_party::UpdatePartyUseCase;
use party_service::use_cases::queries::get_party::GetPartyUseCase;
use party_service::use_cases::queries::list_managed_parties::ListManagedPartiesUseCase;
use party_service::use_cases::queries::list_party_location_managers::ListPartyLocationManagersUseCase;
use party_service::use_cases::queries::search_parties::SearchPartiesUseCase;
use product_listing_service::ports::shopify_webhook_verifier::ShopifyWebhookVerifier;
use product_listing_service::use_cases::commands::partner_product_listing_batches::PartnerProductListingBatchesUseCase;
use product_listing_service::use_cases::commands::process_shopify_product_listing::ProcessShopifyProductListingUseCase;
use product_listing_service::use_cases::{
    GetAuctionCatalogueUseCase, GetProductListingHistoryUseCase, GetProductListingUseCase,
    GetPublicCatalogueOverviewUseCase, GetSimilarProductListingsUseCase,
    SearchProductListingsUseCase, SubmitPartnerProductListingIngestionUseCase,
};
use product_listing_service::use_cases::{
    commands::admin_product_listings::{
        LiftAdminProductListingTakedownUseCase, RestoreAdminProductListingUseCase,
        TakeDownAdminProductListingUseCase, UpdateAdminProductListingUseCase,
        WithdrawAdminProductListingUseCase,
    },
    queries::admin_product_listings::{
        GetAdminProductListingUseCase, SearchAdminProductListingsUseCase,
    },
};
use product_listing_service::use_cases::{
    commands::partner_product_listings::{
        RestorePartnerProductListingUseCase, UpdatePartnerProductListingUseCase,
        WithdrawPartnerProductListingUseCase,
    },
    queries::partner_product_listings::{
        GetPartnerProductListingUseCase, ListPartnerProductListingsUseCase,
    },
};
use search_filter_service::use_cases::{
    CreateSearchFilterUseCase, DeleteOwnedSearchFilterUseCase, GetAdminSearchFilterUseCase,
    GetOwnedSearchFilterUseCase, ListOwnedSearchFiltersUseCase, ListSearchFilterMatchesUseCase,
    PreviewSearchFilterMatchesUseCase, SearchAdminSearchFiltersUseCase,
    UpdateOwnedSearchFilterUseCase, UpdateSearchFilterMatchFeedbackUseCase,
};
use woocommerce_service::WoocommerceWebhookIntakeUseCase;

use content_notice_service::use_cases::commands::decide_content_notice::DecideContentNoticeUseCase;
use content_notice_service::use_cases::commands::submit_content_notice::SubmitContentNoticeUseCase;
use std::sync::Arc;
use user_service::ports::stripe_subscription_sync::StripeWebhookVerifier;
use user_service::use_cases::commands::change_user_role::ChangeUserRoleUseCase;
use user_service::use_cases::commands::change_user_tier::ChangeUserTierUseCase;
use user_service::use_cases::commands::create_access_token::CreateAccessTokenUseCase;
use user_service::use_cases::commands::delete_access_token::DeleteAccessTokenUseCase;
use user_service::use_cases::commands::delete_access_tokens::DeleteAccessTokensUseCase;
use user_service::use_cases::commands::delete_user::DeleteUserUseCase;
use user_service::use_cases::commands::update_access_token::UpdateAccessTokenUseCase;
use user_service::use_cases::commands::update_user_profile::UpdateUserProfileUseCase;
use user_service::use_cases::queries::admin_get_user::AdminGetUserUseCase;
use user_service::use_cases::queries::get_access_token::GetAccessTokenUseCase;
use user_service::use_cases::queries::get_own_user::GetOwnUserUseCase;
use user_service::use_cases::queries::list_access_tokens::ListAccessTokensUseCase;
use user_service::use_cases::queries::list_admin_access_tokens::ListAdminAccessTokensUseCase;
use user_service::use_cases::queries::search_users::SearchUsersUseCase;
use user_service::use_cases::{ApplyLoopsPreferenceEventUseCase, ApplyStripeSubscriptionUseCase};
use user_service::use_cases::{
    ConfirmNewsletterSubscriptionUseCase, RequestNewsletterSubscriptionUseCase,
};
use user_service::use_cases::{
    RevokeUserSessionsUseCase, SuspendUserUseCase, UnsuspendUserUseCase,
};
use watchlist_service::use_cases::{
    ListWatchlistUseCase, UnwatchProductListingUseCase, UpdateWatchlistProductListingUseCase,
    WatchProductListingUseCase,
};

#[async_trait]
pub(crate) trait ReadinessCheck: Send + Sync {
    async fn check(&self) -> Result<(), ()>;
}

#[derive(Clone, Copy)]
struct AlwaysReady;

#[async_trait]
impl ReadinessCheck for AlwaysReady {
    async fn check(&self) -> Result<(), ()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct AppState {
    pub(crate) product_listing_delivery:
        Option<crate::partner_product_listings::delivery::ProductListingDeliveryState>,
    pub(crate) shipping: Option<crate::shipping::ShippingState>,
    pub(crate) readiness: Arc<dyn ReadinessCheck>,
    pub(crate) product_listings: Option<ProductListingsState>,
    pub(crate) partner_product_listings: Option<PartnerProductListingsState>,
    pub(crate) partner_product_listing_management: Option<PartnerProductListingManagementState>,
    pub(crate) async_partner_product_listings: Option<AsyncPartnerProductListingsState>,
    pub(crate) listing_sources: Option<ListingSourcesState>,
    pub(crate) admin_overview: Option<AdminOverviewState>,
    pub(crate) public_overview: Option<PublicOverviewState>,
    pub(crate) parties: Option<PartiesState>,
    pub(crate) party_locations: Option<PartyLocationsState>,
    pub(crate) party_location_resolutions: Option<PartyLocationResolutionsState>,
    pub(crate) source_location_defaults: Option<SourceLocationDefaultsState>,
    pub(crate) admin_source_location_defaults: Option<SourceLocationDefaultsState>,
    pub(crate) coverage_estimates: Option<CoverageEstimatesState>,
    pub(crate) users: Option<UsersState>,
    pub(crate) user_addresses: Option<UserAddressesState>,
    pub(crate) address_suggestions: Option<AddressSuggestionsState>,
    pub(crate) watchlist: Option<WatchlistState>,
    pub(crate) partnership_applications: Option<PartnershipApplicationsState>,
    pub(crate) content_notices: Option<ContentNoticesState>,
    pub(crate) partnerships: Option<PartnershipsState>,
    pub(crate) oauth: Option<OAuthState>,
    pub(crate) search_filters: Option<SearchFiltersState>,
    pub(crate) admin_search_filters: Option<AdminSearchFiltersState>,
    pub(crate) billing: Option<BillingState>,
    pub(crate) newsletter: Option<NewsletterState>,
    pub(crate) notifications: Option<NotificationsState>,
    pub(crate) webhooks: Option<WebhooksState>,
    pub(crate) loops_webhooks: Option<LoopsWebhooksState>,
    pub(crate) shopify_webhooks: Option<ShopifyWebhooksState>,
    pub(crate) stripe_webhooks: Option<StripeWebhooksState>,
    pub(crate) cognito_post_confirmation: Option<CognitoPostConfirmationState>,
    pub(crate) cognito_pre_sign_up: Option<CognitoPreSignUpState>,
    pub(crate) auctions: Option<AuctionsState>,
    pub(crate) admin_product_listings: Option<AdminProductListingsState>,
    pub(crate) public_auctions: Option<PublicAuctionsState>,
    pub(crate) agent_discovery: Option<crate::agent_discovery::AgentDiscoveryState>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn with_product_listing_delivery(
        mut self,
        state: crate::partner_product_listings::delivery::ProductListingDeliveryState,
    ) -> Self {
        self.product_listing_delivery = Some(state);
        self
    }
    pub fn with_shipping(mut self, state: crate::shipping::ShippingState) -> Self {
        self.shipping = Some(state);
        self
    }

    pub fn new() -> Self {
        Self {
            readiness: Arc::new(AlwaysReady),
            shipping: None,
            product_listing_delivery: None,
            product_listings: None,
            partner_product_listings: None,
            partner_product_listing_management: None,
            async_partner_product_listings: None,
            listing_sources: None,
            admin_overview: None,
            public_overview: None,
            parties: None,
            party_locations: None,
            source_location_defaults: None,
            admin_source_location_defaults: None,
            coverage_estimates: None,
            party_location_resolutions: None,
            users: None,
            user_addresses: None,
            address_suggestions: None,
            watchlist: None,
            partnership_applications: None,
            content_notices: None,
            partnerships: None,
            oauth: None,
            search_filters: None,
            admin_search_filters: None,
            billing: None,
            newsletter: None,
            notifications: None,
            webhooks: None,
            loops_webhooks: None,
            cognito_post_confirmation: None,
            cognito_pre_sign_up: None,
            shopify_webhooks: None,
            stripe_webhooks: None,
            auctions: None,
            admin_product_listings: None,
            public_auctions: None,
            agent_discovery: None,
        }
    }

    pub(crate) fn with_readiness(mut self, readiness: Arc<dyn ReadinessCheck>) -> Self {
        self.readiness = readiness;
        self
    }

    pub fn with_products(mut self, product_listings: ProductListingsState) -> Self {
        self.product_listings = Some(product_listings);
        self
    }

    pub fn with_partner_product_listings(
        mut self,
        partner_product_listings: PartnerProductListingsState,
    ) -> Self {
        self.partner_product_listings = Some(partner_product_listings);
        self
    }

    pub fn with_partner_product_listing_management(
        mut self,
        state: PartnerProductListingManagementState,
    ) -> Self {
        self.partner_product_listing_management = Some(state);
        self
    }

    pub fn with_async_partner_product_listings(
        mut self,
        async_partner_product_listings: AsyncPartnerProductListingsState,
    ) -> Self {
        self.async_partner_product_listings = Some(async_partner_product_listings);
        self
    }

    pub fn with_listing_sources(mut self, listing_sources: ListingSourcesState) -> Self {
        self.listing_sources = Some(listing_sources);
        self
    }

    pub fn with_admin_overview(mut self, admin_overview: AdminOverviewState) -> Self {
        self.admin_overview = Some(admin_overview);
        self
    }

    pub fn with_public_overview(mut self, public_overview: PublicOverviewState) -> Self {
        self.public_overview = Some(public_overview);
        self
    }

    pub fn with_address_suggestions(mut self, suggestions: AddressSuggestionsState) -> Self {
        self.address_suggestions = Some(suggestions);
        self
    }

    pub fn with_user_addresses(mut self, addresses: UserAddressesState) -> Self {
        self.user_addresses = Some(addresses);
        self
    }

    pub fn with_users(mut self, users: UsersState) -> Self {
        self.users = Some(users);
        self
    }

    pub fn with_source_location_defaults(mut self, state: SourceLocationDefaultsState) -> Self {
        self.source_location_defaults = Some(state);
        self
    }

    pub fn with_admin_source_location_defaults(
        mut self,
        state: SourceLocationDefaultsState,
    ) -> Self {
        self.admin_source_location_defaults = Some(state);
        self
    }

    pub fn with_coverage_estimates(mut self, state: CoverageEstimatesState) -> Self {
        self.coverage_estimates = Some(state);
        self
    }

    pub fn with_party_location_resolutions(mut self, state: PartyLocationResolutionsState) -> Self {
        self.party_location_resolutions = Some(state);
        self
    }

    pub fn with_party_locations(mut self, state: PartyLocationsState) -> Self {
        self.party_locations = Some(state);
        self
    }

    pub fn with_parties(mut self, parties: PartiesState) -> Self {
        self.parties = Some(parties);
        self
    }

    pub fn with_watchlist(mut self, watchlist: WatchlistState) -> Self {
        self.watchlist = Some(watchlist);
        self
    }

    pub fn with_partnership_applications(
        mut self,
        partnership_applications: PartnershipApplicationsState,
    ) -> Self {
        self.partnership_applications = Some(partnership_applications);
        self
    }

    pub fn with_content_notices(mut self, content_notices: ContentNoticesState) -> Self {
        self.content_notices = Some(content_notices);
        self
    }

    pub fn with_partnerships(mut self, partnerships: PartnershipsState) -> Self {
        self.partnerships = Some(partnerships);
        self
    }

    pub fn with_oauth(mut self, oauth: OAuthState) -> Self {
        self.oauth = Some(oauth);
        self
    }

    /// Serves the API catalog and protected-resource metadata, and adds the Bearer challenge
    /// to authentication failures on routes that accept Aura access tokens.
    pub fn with_agent_discovery(
        mut self,
        agent_discovery: crate::agent_discovery::AgentDiscoveryState,
    ) -> Self {
        self.agent_discovery = Some(agent_discovery);
        self
    }

    pub fn with_admin_search_filters(mut self, state: AdminSearchFiltersState) -> Self {
        self.admin_search_filters = Some(state);
        self
    }

    pub fn with_search_filters(mut self, search_filters: SearchFiltersState) -> Self {
        self.search_filters = Some(search_filters);
        self
    }

    pub fn with_billing(mut self, billing: BillingState) -> Self {
        self.billing = Some(billing);
        self
    }

    pub fn with_newsletter(mut self, newsletter: NewsletterState) -> Self {
        self.newsletter = Some(newsletter);
        self
    }

    pub fn with_webhooks(mut self, webhooks: WebhooksState) -> Self {
        self.webhooks = Some(webhooks);
        self
    }

    pub fn with_loops_webhooks(mut self, webhooks: LoopsWebhooksState) -> Self {
        self.loops_webhooks = Some(webhooks);
        self
    }

    pub fn with_cognito_post_confirmation(mut self, state: CognitoPostConfirmationState) -> Self {
        self.cognito_post_confirmation = Some(state);
        self
    }

    pub fn with_cognito_pre_sign_up(mut self, state: CognitoPreSignUpState) -> Self {
        self.cognito_pre_sign_up = Some(state);
        self
    }

    pub fn with_shopify_webhooks(mut self, webhooks: ShopifyWebhooksState) -> Self {
        self.shopify_webhooks = Some(webhooks);
        self
    }

    pub fn with_stripe_webhooks(mut self, webhooks: StripeWebhooksState) -> Self {
        self.stripe_webhooks = Some(webhooks);
        self
    }

    pub fn with_notifications(mut self, notifications: NotificationsState) -> Self {
        self.notifications = Some(notifications);
        self
    }

    pub fn with_admin_product_listings(mut self, state: AdminProductListingsState) -> Self {
        self.admin_product_listings = Some(state);
        self
    }

    pub fn with_auctions(mut self, auctions: AuctionsState) -> Self {
        self.auctions = Some(auctions);
        self
    }

    pub fn with_public_auctions(mut self, public_auctions: PublicAuctionsState) -> Self {
        self.public_auctions = Some(public_auctions);
        self
    }
}

#[derive(Clone)]
pub struct AuctionsState {
    pub(crate) create: Arc<dyn CreateAuctionUseCase>,
    pub(crate) get: Arc<dyn GetAuctionUseCase>,
    pub(crate) update: Arc<dyn UpdateAuctionUseCase>,
    pub(crate) search: Arc<dyn SearchAdminAuctionsUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl AuctionsState {
    pub fn new(
        create: Arc<dyn CreateAuctionUseCase>,
        get: Arc<dyn GetAuctionUseCase>,
        update: Arc<dyn UpdateAuctionUseCase>,
        search: Arc<dyn SearchAdminAuctionsUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            create,
            get,
            update,
            search,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PublicAuctionsState {
    pub(crate) get: Arc<dyn GetPublicAuctionUseCase>,
    pub(crate) list: Arc<dyn ListAuctionsUseCase>,
    pub(crate) catalogue: Arc<dyn GetAuctionCatalogueUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl PublicAuctionsState {
    pub fn new(
        get: Arc<dyn GetPublicAuctionUseCase>,
        list: Arc<dyn ListAuctionsUseCase>,
        catalogue: Arc<dyn GetAuctionCatalogueUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            get,
            list,
            catalogue,
            authenticator,
        }
    }
}

/// The administrator overview queries, one per overview route.
#[derive(Clone)]
pub struct AdminOverviewUseCases {
    pub get_overview: Arc<dyn GetAdminOverviewUseCase>,
    pub get_listing_source_overview: Arc<dyn GetAdminListingSourceOverviewUseCase>,
    pub get_product_listing_overview: Arc<dyn GetAdminProductListingOverviewUseCase>,
    pub get_user_overview: Arc<dyn GetAdminUserOverviewUseCase>,
    pub get_search_filter_overview: Arc<dyn GetAdminSearchFilterOverviewUseCase>,
    pub get_watchlist_overview: Arc<dyn GetAdminWatchlistOverviewUseCase>,
}

#[derive(Clone)]
pub struct AdminOverviewState {
    pub(crate) use_cases: AdminOverviewUseCases,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl AdminOverviewState {
    pub fn new(
        use_cases: AdminOverviewUseCases,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            use_cases,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PublicOverviewState {
    pub(crate) get_overview: Arc<dyn GetPublicCatalogueOverviewUseCase>,
}

impl PublicOverviewState {
    pub fn new(get_overview: Arc<dyn GetPublicCatalogueOverviewUseCase>) -> Self {
        Self { get_overview }
    }
}

#[derive(Clone)]
pub struct NotificationsState {
    pub(crate) list_notifications: Arc<dyn ListNotificationsUseCase>,
    pub(crate) update_notification_seen: Arc<dyn UpdateNotificationSeenUseCase>,
    pub(crate) update_notifications_seen: Arc<dyn UpdateNotificationsSeenUseCase>,
    pub(crate) update_all_notifications_seen: Arc<dyn UpdateAllNotificationsSeenUseCase>,
    pub(crate) delete_notification: Arc<dyn DeleteNotificationUseCase>,
    pub(crate) delete_notifications: Arc<dyn DeleteNotificationsUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl NotificationsState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        list_notifications: Arc<dyn ListNotificationsUseCase>,
        update_notification_seen: Arc<dyn UpdateNotificationSeenUseCase>,
        update_notifications_seen: Arc<dyn UpdateNotificationsSeenUseCase>,
        update_all_notifications_seen: Arc<dyn UpdateAllNotificationsSeenUseCase>,
        delete_notification: Arc<dyn DeleteNotificationUseCase>,
        delete_notifications: Arc<dyn DeleteNotificationsUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            list_notifications,
            update_notification_seen,
            update_notifications_seen,
            update_all_notifications_seen,
            delete_notification,
            delete_notifications,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct WebhooksState {
    pub(crate) intake: Arc<dyn WoocommerceWebhookIntakeUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl WebhooksState {
    pub fn new(
        intake: Arc<dyn WoocommerceWebhookIntakeUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            intake,
            authenticator,
        }
    }
}

/// The internal endpoint Cognito's post-confirmation forwarder calls.
#[derive(Clone)]
pub struct CognitoPostConfirmationState {
    pub(crate) verifier: Arc<cognito_trigger_signing::signature::SignatureVerifier>,
    pub(crate) expected_issuer: Arc<str>,
    pub(crate) register: Arc<dyn user_service::use_cases::RegisterCognitoUserUseCase>,
}

impl CognitoPostConfirmationState {
    /// `expected_issuer` is the configured user pool's issuer; other pools' events are refused.
    pub fn new(
        verifier: cognito_trigger_signing::signature::SignatureVerifier,
        expected_issuer: impl Into<String>,
        register: Arc<dyn user_service::use_cases::RegisterCognitoUserUseCase>,
    ) -> Self {
        Self {
            verifier: Arc::new(verifier),
            expected_issuer: Arc::from(expected_issuer.into()),
            register,
        }
    }
}

/// The internal endpoint Cognito's pre-sign-up trigger calls.
#[derive(Clone)]
pub struct CognitoPreSignUpState {
    pub(crate) verifier: Arc<cognito_trigger_signing::signature::SignatureVerifier>,
    pub(crate) expected_issuer: Arc<str>,
    pub(crate) resolve: Arc<dyn user_service::use_cases::ResolveFederatedAccountUseCase>,
}

impl CognitoPreSignUpState {
    /// `expected_issuer` is the configured user pool's issuer; other pools' requests are refused.
    pub fn new(
        verifier: cognito_trigger_signing::signature::SignatureVerifier,
        expected_issuer: impl Into<String>,
        resolve: Arc<dyn user_service::use_cases::ResolveFederatedAccountUseCase>,
    ) -> Self {
        Self {
            verifier: Arc::new(verifier),
            expected_issuer: Arc::from(expected_issuer.into()),
            resolve,
        }
    }
}

#[derive(Clone)]
pub struct LoopsWebhooksState {
    pub(crate) signing_secret: Arc<str>,
    pub(crate) verifier: Arc<dyn user_service::ports::NewsletterWebhookVerifier>,
    pub(crate) apply_preference_event: Arc<dyn ApplyLoopsPreferenceEventUseCase>,
}

impl LoopsWebhooksState {
    pub fn new(
        signing_secret: impl Into<String>,
        verifier: Arc<dyn user_service::ports::NewsletterWebhookVerifier>,
        apply_preference_event: Arc<dyn ApplyLoopsPreferenceEventUseCase>,
    ) -> Self {
        Self {
            signing_secret: Arc::from(signing_secret.into()),
            verifier,
            apply_preference_event,
        }
    }
}

#[derive(Clone)]
pub struct ShopifyWebhooksState {
    pub(crate) verifier: Arc<dyn ShopifyWebhookVerifier>,
    pub(crate) process: Arc<dyn ProcessShopifyProductListingUseCase>,
}

impl ShopifyWebhooksState {
    pub fn new(
        verifier: Arc<dyn ShopifyWebhookVerifier>,
        process: Arc<dyn ProcessShopifyProductListingUseCase>,
    ) -> Self {
        Self { verifier, process }
    }
}

#[derive(Clone)]
pub struct StripeWebhooksState {
    pub(crate) verifier: Arc<dyn StripeWebhookVerifier>,
    pub(crate) apply_subscription: Arc<dyn ApplyStripeSubscriptionUseCase>,
}

impl StripeWebhooksState {
    pub fn new(
        verifier: Arc<dyn StripeWebhookVerifier>,
        apply_subscription: Arc<dyn ApplyStripeSubscriptionUseCase>,
    ) -> Self {
        Self {
            verifier,
            apply_subscription,
        }
    }
}

#[derive(Clone)]
pub struct BillingState {
    pub(crate) checkout: Arc<dyn CreateBillingCheckoutSessionUseCase>,
    pub(crate) portal: Arc<dyn CreateBillingPortalSessionUseCase>,
    pub(crate) manage: Arc<dyn CreateBillingManagementSessionUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl BillingState {
    pub fn new(
        checkout: Arc<dyn CreateBillingCheckoutSessionUseCase>,
        portal: Arc<dyn CreateBillingPortalSessionUseCase>,
        manage: Arc<dyn CreateBillingManagementSessionUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            checkout,
            portal,
            manage,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct NewsletterState {
    pub(crate) request_subscription: Arc<dyn RequestNewsletterSubscriptionUseCase>,
    pub(crate) confirm_subscription: Arc<dyn ConfirmNewsletterSubscriptionUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl NewsletterState {
    pub fn new(
        request_subscription: Arc<dyn RequestNewsletterSubscriptionUseCase>,
        confirm_subscription: Arc<dyn ConfirmNewsletterSubscriptionUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            request_subscription,
            confirm_subscription,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct SearchFiltersState {
    pub(crate) list_owned_search_filters: Arc<dyn ListOwnedSearchFiltersUseCase>,
    pub(crate) create_search_filter: Arc<dyn CreateSearchFilterUseCase>,
    pub(crate) get_owned_search_filter: Arc<dyn GetOwnedSearchFilterUseCase>,
    pub(crate) update_owned_search_filter: Arc<dyn UpdateOwnedSearchFilterUseCase>,
    pub(crate) delete_owned_search_filter: Arc<dyn DeleteOwnedSearchFilterUseCase>,
    pub(crate) list_search_filter_matches: Arc<dyn ListSearchFilterMatchesUseCase>,
    pub(crate) update_search_filter_match_feedback: Arc<dyn UpdateSearchFilterMatchFeedbackUseCase>,
    pub(crate) preview_search_filter_matches: Arc<dyn PreviewSearchFilterMatchesUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl SearchFiltersState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        list_owned_search_filters: Arc<dyn ListOwnedSearchFiltersUseCase>,
        create_search_filter: Arc<dyn CreateSearchFilterUseCase>,
        get_owned_search_filter: Arc<dyn GetOwnedSearchFilterUseCase>,
        update_owned_search_filter: Arc<dyn UpdateOwnedSearchFilterUseCase>,
        delete_owned_search_filter: Arc<dyn DeleteOwnedSearchFilterUseCase>,
        list_search_filter_matches: Arc<dyn ListSearchFilterMatchesUseCase>,
        update_search_filter_match_feedback: Arc<dyn UpdateSearchFilterMatchFeedbackUseCase>,
        preview_search_filter_matches: Arc<dyn PreviewSearchFilterMatchesUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            list_owned_search_filters,
            create_search_filter,
            get_owned_search_filter,
            update_owned_search_filter,
            delete_owned_search_filter,
            list_search_filter_matches,
            update_search_filter_match_feedback,
            preview_search_filter_matches,
            authenticator,
        }
    }
}

/// Read-only administrative access to every user's search filters.
#[derive(Clone)]
pub struct AdminSearchFiltersState {
    pub(crate) get: Arc<dyn GetAdminSearchFilterUseCase>,
    pub(crate) search: Arc<dyn SearchAdminSearchFiltersUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl AdminSearchFiltersState {
    pub fn new(
        get: Arc<dyn GetAdminSearchFilterUseCase>,
        search: Arc<dyn SearchAdminSearchFiltersUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            get,
            search,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct OAuthState {
    pub(crate) resource_policy: oauth_core::resource::AuraResourcePolicy,
    pub(crate) create_client: Arc<dyn CreateOAuthClientUseCase>,
    pub(crate) list_clients: Arc<dyn ListOAuthClientsUseCase>,
    pub(crate) get_client: Arc<dyn GetOAuthClientUseCase>,
    pub(crate) get_consent_client: Arc<dyn GetOAuthConsentClientUseCase>,
    pub(crate) get_metadata_document_consent_client:
        Arc<dyn GetMetadataDocumentConsentClientUseCase>,
    pub(crate) update_client: Arc<dyn UpdateOAuthClientUseCase>,
    pub(crate) delete_client: Arc<dyn DeleteOAuthClientUseCase>,
    pub(crate) authorize: Arc<dyn AuthorizeUseCase>,
    pub(crate) token_by_authorization_code: Arc<dyn TokenByAuthorizationCodeUseCase>,
    pub(crate) token_by_refresh_token: Arc<dyn TokenByRefreshTokenUseCase>,
    pub(crate) token_by_third_party_code: Arc<dyn TokenByThirdPartyCodeUseCase>,
    pub(crate) revoke: Arc<dyn RevokeTokenUseCase>,
    pub(crate) introspect: Arc<dyn IntrospectTokenUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
    pub(crate) metadata_document_client_policy: MetadataDocumentClientPolicy,
}

impl OAuthState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        create_client: Arc<dyn CreateOAuthClientUseCase>,
        list_clients: Arc<dyn ListOAuthClientsUseCase>,
        get_client: Arc<dyn GetOAuthClientUseCase>,
        get_consent_client: Arc<dyn GetOAuthConsentClientUseCase>,
        get_metadata_document_consent_client: Arc<dyn GetMetadataDocumentConsentClientUseCase>,
        update_client: Arc<dyn UpdateOAuthClientUseCase>,
        delete_client: Arc<dyn DeleteOAuthClientUseCase>,
        authorize: Arc<dyn AuthorizeUseCase>,
        token_by_authorization_code: Arc<dyn TokenByAuthorizationCodeUseCase>,
        token_by_refresh_token: Arc<dyn TokenByRefreshTokenUseCase>,
        token_by_third_party_code: Arc<dyn TokenByThirdPartyCodeUseCase>,
        revoke: Arc<dyn RevokeTokenUseCase>,
        introspect: Arc<dyn IntrospectTokenUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
        resource_policy: oauth_core::resource::AuraResourcePolicy,
        metadata_document_client_policy: MetadataDocumentClientPolicy,
    ) -> Self {
        Self {
            resource_policy,
            create_client,
            list_clients,
            get_client,
            get_consent_client,
            get_metadata_document_consent_client,
            update_client,
            delete_client,
            authorize,
            token_by_authorization_code,
            token_by_refresh_token,
            token_by_third_party_code,
            revoke,
            introspect,
            authenticator,
            metadata_document_client_policy,
        }
    }
}

#[derive(Clone)]
pub struct ProductListingsState {
    pub(crate) get_product: Arc<dyn GetProductListingUseCase>,
    pub(crate) get_product_listing_history: Option<Arc<dyn GetProductListingHistoryUseCase>>,
    pub(crate) get_similar_products: Arc<dyn GetSimilarProductListingsUseCase>,
    pub(crate) search_products: Arc<dyn SearchProductListingsUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl ProductListingsState {
    pub fn new(
        get_product: Arc<dyn GetProductListingUseCase>,
        get_similar_products: Arc<dyn GetSimilarProductListingsUseCase>,
        search_products: Arc<dyn SearchProductListingsUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            get_product,
            get_product_listing_history: None,
            get_similar_products,
            search_products,
            authenticator,
        }
    }

    pub fn with_product_listing_history(
        mut self,
        get_product_listing_history: Arc<dyn GetProductListingHistoryUseCase>,
    ) -> Self {
        self.get_product_listing_history = Some(get_product_listing_history);
        self
    }
}

pub use aura_historia_runtime::PublicListingSourceReadBudget;

/// Withdrawal and reinstatement of a ListingSource.
#[derive(Clone)]
pub struct ListingSourceLifecycleUseCases {
    pub(crate) withdraw: Arc<dyn WithdrawListingSourceUseCase>,
    pub(crate) reinstate: Arc<dyn ReinstateListingSourceUseCase>,
}

#[derive(Clone)]
pub struct ListingSourcesState {
    pub(crate) create: Arc<dyn CreateListingSourceUseCase>,
    pub(crate) get: Arc<dyn GetListingSourceUseCase>,
    pub(crate) update: Arc<dyn UpdateListingSourceUseCase>,
    pub(crate) put_ingestion_configuration:
        Option<Arc<dyn PutListingSourceIngestionConfigurationUseCase>>,
    pub(crate) delete: Option<Arc<dyn DeleteListingSourceUseCase>>,
    pub(crate) lifecycle: Option<ListingSourceLifecycleUseCases>,
    pub(crate) list_administered: Arc<dyn ListAdministeredListingSourcesUseCase>,
    pub(crate) search: Arc<dyn SearchListingSourcesUseCase>,
    pub(crate) search_public: Option<Arc<dyn SearchPublicListingSourcesUseCase>>,
    pub(crate) get_public_by_slug: Option<Arc<dyn GetPublicListingSourceBySlugUseCase>>,
    pub(crate) get_public_coverage: Option<Arc<dyn GetPublicListingSourceCoverageUseCase>>,
    pub(crate) public_read_budget: Option<PublicListingSourceReadBudget>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

#[cfg(test)]
mod public_listing_source_read_budget_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn should_share_non_queuing_permits_and_release_after_drop() {
        let budget = PublicListingSourceReadBudget::new(1, Duration::from_millis(500));
        let permit = budget.try_acquire();
        assert!(permit.is_some());
        assert!(budget.try_acquire().is_none());

        drop(permit);

        assert!(budget.try_acquire().is_some());
    }

    #[tokio::test]
    async fn should_release_public_read_permit_when_request_task_is_cancelled() {
        let budget = PublicListingSourceReadBudget::new(1, Duration::from_millis(500));
        let task_budget = budget.clone();
        let (acquired_sender, acquired_receiver) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let permit = task_budget.try_acquire();
            let _ = acquired_sender.send(permit.is_some());
            let _permit = permit;
            std::future::pending::<()>().await;
        });

        assert!(acquired_receiver.await.unwrap_or(false));
        assert!(budget.try_acquire().is_none());
        task.abort();
        let _ = task.await;

        assert!(budget.try_acquire().is_some());
    }
}

impl ListingSourcesState {
    pub fn new(
        create: Arc<dyn CreateListingSourceUseCase>,
        get: Arc<dyn GetListingSourceUseCase>,
        update: Arc<dyn UpdateListingSourceUseCase>,
        list_administered: Arc<dyn ListAdministeredListingSourcesUseCase>,
        search: Arc<dyn SearchListingSourcesUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            create,
            get,
            update,
            put_ingestion_configuration: None,
            delete: None,
            lifecycle: None,
            list_administered,
            search,
            search_public: None,
            get_public_by_slug: None,
            get_public_coverage: None,
            public_read_budget: None,
            authenticator,
        }
    }

    pub fn with_public_reads(
        mut self,
        search_public: Arc<dyn SearchPublicListingSourcesUseCase>,
        get_public_by_slug: Arc<dyn GetPublicListingSourceBySlugUseCase>,
        get_public_coverage: Arc<dyn GetPublicListingSourceCoverageUseCase>,
        public_read_budget: PublicListingSourceReadBudget,
    ) -> Self {
        self.search_public = Some(search_public);
        self.get_public_by_slug = Some(get_public_by_slug);
        self.get_public_coverage = Some(get_public_coverage);
        self.public_read_budget = Some(public_read_budget);
        self
    }

    pub fn with_delete(mut self, delete: Arc<dyn DeleteListingSourceUseCase>) -> Self {
        self.delete = Some(delete);
        self
    }

    pub fn with_lifecycle(
        mut self,
        withdraw: Arc<dyn WithdrawListingSourceUseCase>,
        reinstate: Arc<dyn ReinstateListingSourceUseCase>,
    ) -> Self {
        self.lifecycle = Some(ListingSourceLifecycleUseCases {
            withdraw,
            reinstate,
        });
        self
    }

    pub fn with_ingestion_configuration(
        mut self,
        put_ingestion_configuration: Arc<dyn PutListingSourceIngestionConfigurationUseCase>,
    ) -> Self {
        self.put_ingestion_configuration = Some(put_ingestion_configuration);
        self
    }
}

#[derive(Clone)]
pub struct PartiesState {
    pub(crate) create_party: Arc<dyn CreatePartyUseCase>,
    pub(crate) get_party: Arc<dyn GetPartyUseCase>,
    pub(crate) search_parties: Arc<dyn SearchPartiesUseCase>,
    pub(crate) update_party: Arc<dyn UpdatePartyUseCase>,
    pub(crate) delete_party: Arc<dyn DeletePartyUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl PartiesState {
    pub fn new(
        create_party: Arc<dyn CreatePartyUseCase>,
        get_party: Arc<dyn GetPartyUseCase>,
        search_parties: Arc<dyn SearchPartiesUseCase>,
        update_party: Arc<dyn UpdatePartyUseCase>,
        delete_party: Arc<dyn DeletePartyUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            create_party,
            get_party,
            search_parties,
            update_party,
            delete_party,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PartnerProductListingsState {
    pub(crate) batches: Arc<dyn PartnerProductListingBatchesUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}
impl PartnerProductListingsState {
    pub fn new(
        batches: Arc<dyn PartnerProductListingBatchesUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            batches,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct AsyncPartnerProductListingsState {
    pub(crate) submit: Arc<dyn SubmitPartnerProductListingIngestionUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl AsyncPartnerProductListingsState {
    pub fn new(
        submit: Arc<dyn SubmitPartnerProductListingIngestionUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            submit,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct UsersState {
    pub(crate) get_own_user: Arc<dyn GetOwnUserUseCase>,
    pub(crate) admin_get_user: Arc<dyn AdminGetUserUseCase>,
    pub(crate) search_users: Arc<dyn SearchUsersUseCase>,
    pub(crate) update_user_profile: Arc<dyn UpdateUserProfileUseCase>,
    pub(crate) admin_update_user_profile: Arc<dyn UpdateUserProfileUseCase>,
    pub(crate) change_user_role: Arc<dyn ChangeUserRoleUseCase>,
    pub(crate) change_user_tier: Arc<dyn ChangeUserTierUseCase>,
    pub(crate) delete_user: Arc<dyn DeleteUserUseCase>,
    pub(crate) admin_delete_user: Arc<dyn DeleteUserUseCase>,
    pub(crate) suspend_user: Arc<dyn SuspendUserUseCase>,
    pub(crate) unsuspend_user: Arc<dyn UnsuspendUserUseCase>,
    pub(crate) revoke_user_sessions: Arc<dyn RevokeUserSessionsUseCase>,
    pub(crate) create_access_token: Arc<dyn CreateAccessTokenUseCase>,
    pub(crate) list_access_tokens: Arc<dyn ListAccessTokensUseCase>,
    pub(crate) admin_list_access_tokens: Arc<dyn ListAdminAccessTokensUseCase>,
    pub(crate) get_access_token: Arc<dyn GetAccessTokenUseCase>,
    pub(crate) update_access_token: Arc<dyn UpdateAccessTokenUseCase>,
    pub(crate) delete_access_token: Arc<dyn DeleteAccessTokenUseCase>,
    pub(crate) admin_delete_access_token: Arc<dyn DeleteAccessTokenUseCase>,
    pub(crate) admin_delete_access_tokens: Arc<dyn DeleteAccessTokensUseCase>,
    pub(crate) disconnect_oauth_client: Arc<dyn DisconnectOAuthClientUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl UsersState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        get_own_user: Arc<dyn GetOwnUserUseCase>,
        admin_get_user: Arc<dyn AdminGetUserUseCase>,
        search_users: Arc<dyn SearchUsersUseCase>,
        update_user_profile: Arc<dyn UpdateUserProfileUseCase>,
        admin_update_user_profile: Arc<dyn UpdateUserProfileUseCase>,
        change_user_role: Arc<dyn ChangeUserRoleUseCase>,
        change_user_tier: Arc<dyn ChangeUserTierUseCase>,
        delete_user: Arc<dyn DeleteUserUseCase>,
        admin_delete_user: Arc<dyn DeleteUserUseCase>,
        suspend_user: Arc<dyn SuspendUserUseCase>,
        unsuspend_user: Arc<dyn UnsuspendUserUseCase>,
        revoke_user_sessions: Arc<dyn RevokeUserSessionsUseCase>,
        create_access_token: Arc<dyn CreateAccessTokenUseCase>,
        list_access_tokens: Arc<dyn ListAccessTokensUseCase>,
        admin_list_access_tokens: Arc<dyn ListAdminAccessTokensUseCase>,
        get_access_token: Arc<dyn GetAccessTokenUseCase>,
        update_access_token: Arc<dyn UpdateAccessTokenUseCase>,
        delete_access_token: Arc<dyn DeleteAccessTokenUseCase>,
        admin_delete_access_token: Arc<dyn DeleteAccessTokenUseCase>,
        admin_delete_access_tokens: Arc<dyn DeleteAccessTokensUseCase>,
        disconnect_oauth_client: Arc<dyn DisconnectOAuthClientUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            get_own_user,
            admin_get_user,
            search_users,
            update_user_profile,
            admin_update_user_profile,
            change_user_role,
            change_user_tier,
            delete_user,
            admin_delete_user,
            suspend_user,
            unsuspend_user,
            revoke_user_sessions,
            create_access_token,
            list_access_tokens,
            admin_list_access_tokens,
            get_access_token,
            update_access_token,
            delete_access_token,
            admin_delete_access_token,
            admin_delete_access_tokens,
            disconnect_oauth_client,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct WatchlistState {
    pub(crate) list_watchlist: Arc<dyn ListWatchlistUseCase>,
    pub(crate) watch_product: Arc<dyn WatchProductListingUseCase>,
    pub(crate) update_watchlist_product: Arc<dyn UpdateWatchlistProductListingUseCase>,
    pub(crate) unwatch_product: Arc<dyn UnwatchProductListingUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl WatchlistState {
    pub fn new(
        list_watchlist: Arc<dyn ListWatchlistUseCase>,
        watch_product: Arc<dyn WatchProductListingUseCase>,
        update_watchlist_product: Arc<dyn UpdateWatchlistProductListingUseCase>,
        unwatch_product: Arc<dyn UnwatchProductListingUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            list_watchlist,
            watch_product,
            update_watchlist_product,
            unwatch_product,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct ContentNoticesState {
    pub(crate) submit: Arc<dyn SubmitContentNoticeUseCase>,
    pub(crate) list_admin: Arc<dyn ListAdminContentNoticesUseCase>,
    pub(crate) get_admin: Arc<dyn GetAdminContentNoticeUseCase>,
    pub(crate) decide: Arc<dyn DecideContentNoticeUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl ContentNoticesState {
    pub fn new(
        submit: Arc<dyn SubmitContentNoticeUseCase>,
        list_admin: Arc<dyn ListAdminContentNoticesUseCase>,
        get_admin: Arc<dyn GetAdminContentNoticeUseCase>,
        decide: Arc<dyn DecideContentNoticeUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            submit,
            list_admin,
            get_admin,
            decide,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PartnershipApplicationsState {
    pub(crate) submit: Arc<dyn SubmitPartnershipApplicationUseCase>,
    pub(crate) list_own: Arc<dyn ListOwnPartnershipApplicationsUseCase>,
    pub(crate) get_own: Arc<dyn GetOwnPartnershipApplicationUseCase>,
    pub(crate) withdraw: Arc<dyn WithdrawPartnershipApplicationUseCase>,
    pub(crate) list_admin: Arc<dyn ListAdminPartnershipApplicationsUseCase>,
    pub(crate) get: Arc<dyn GetPartnershipApplicationUseCase>,
    pub(crate) mark_in_review: Arc<dyn MarkPartnershipApplicationInReviewUseCase>,
    pub(crate) approve: Arc<dyn ApprovePartnershipApplicationUseCase>,
    pub(crate) reject: Arc<dyn RejectPartnershipApplicationUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl PartnershipApplicationsState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        submit: Arc<dyn SubmitPartnershipApplicationUseCase>,
        list_own: Arc<dyn ListOwnPartnershipApplicationsUseCase>,
        get_own: Arc<dyn GetOwnPartnershipApplicationUseCase>,
        withdraw: Arc<dyn WithdrawPartnershipApplicationUseCase>,
        list_admin: Arc<dyn ListAdminPartnershipApplicationsUseCase>,
        get: Arc<dyn GetPartnershipApplicationUseCase>,
        mark_in_review: Arc<dyn MarkPartnershipApplicationInReviewUseCase>,
        approve: Arc<dyn ApprovePartnershipApplicationUseCase>,
        reject: Arc<dyn RejectPartnershipApplicationUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            submit,
            list_own,
            get_own,
            withdraw,
            list_admin,
            get,
            mark_in_review,
            approve,
            reject,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PartnershipsState {
    pub(crate) list_admin: Arc<dyn ListAdminPartnershipsUseCase>,
    pub(crate) get_admin: Arc<dyn GetAdminPartnershipUseCase>,
    pub(crate) grant_member: Arc<dyn GrantPartnershipMembershipUseCase>,
    pub(crate) revoke_member: Arc<dyn RevokePartnershipMembershipUseCase>,
    pub(crate) grant_listing_source: Arc<dyn GrantPartnershipListingSourceUseCase>,
    pub(crate) revoke_listing_source: Arc<dyn RevokePartnershipListingSourceUseCase>,
    pub(crate) dissolve: Option<Arc<dyn DissolvePartnershipUseCase>>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl PartnershipsState {
    pub fn new(
        list_admin: Arc<dyn ListAdminPartnershipsUseCase>,
        get_admin: Arc<dyn GetAdminPartnershipUseCase>,
        grant_member: Arc<dyn GrantPartnershipMembershipUseCase>,
        revoke_member: Arc<dyn RevokePartnershipMembershipUseCase>,
        grant_listing_source: Arc<dyn GrantPartnershipListingSourceUseCase>,
        revoke_listing_source: Arc<dyn RevokePartnershipListingSourceUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            list_admin,
            get_admin,
            grant_member,
            revoke_member,
            grant_listing_source,
            revoke_listing_source,
            dissolve: None,
            authenticator,
        }
    }

    pub fn with_dissolve(mut self, dissolve: Arc<dyn DissolvePartnershipUseCase>) -> Self {
        self.dissolve = Some(dissolve);
        self
    }
}

#[derive(Clone)]
pub struct PartyLocationsState {
    pub(crate) list_managers: Arc<dyn ListPartyLocationManagersUseCase>,
    /// The caller's own managed Parties (`GET /v1/me/parties`).
    pub(crate) list_managed: Arc<dyn ListManagedPartiesUseCase>,
    pub(crate) discovery: Option<Arc<dyn party_service::discovery::DiscoverPartyLocationsUseCase>>,
    pub(crate) create:
        Arc<dyn party_service::use_cases::party_locations::CreatePartyLocationUseCase>,
    pub(crate) update:
        Arc<dyn party_service::use_cases::party_locations::UpdatePartyLocationUseCase>,
    pub(crate) lifecycle:
        Arc<dyn party_service::use_cases::party_locations::SetPartyLocationLifecycleUseCase>,
    pub(crate) grant:
        Arc<dyn party_service::use_cases::party_locations::GrantPartyLocationManagementUseCase>,
    pub(crate) get: Arc<dyn party_service::use_cases::party_locations::GetPartyLocationUseCase>,
    pub(crate) list: Arc<dyn party_service::use_cases::party_locations::ListPartyLocationsUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}

impl PartyLocationsState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        create: Arc<dyn party_service::use_cases::party_locations::CreatePartyLocationUseCase>,
        update: Arc<dyn party_service::use_cases::party_locations::UpdatePartyLocationUseCase>,
        lifecycle: Arc<
            dyn party_service::use_cases::party_locations::SetPartyLocationLifecycleUseCase,
        >,
        grant: Arc<
            dyn party_service::use_cases::party_locations::GrantPartyLocationManagementUseCase,
        >,
        get: Arc<dyn party_service::use_cases::party_locations::GetPartyLocationUseCase>,
        list: Arc<dyn party_service::use_cases::party_locations::ListPartyLocationsUseCase>,
        list_managers: Arc<dyn ListPartyLocationManagersUseCase>,
        list_managed: Arc<dyn ListManagedPartiesUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            discovery: None,
            create,
            update,
            lifecycle,
            grant,
            get,
            list,
            list_managers,
            list_managed,
            authenticator,
        }
    }
}

/// Administrator review of PartyLocation geocoding.
#[derive(Clone)]
pub struct PartyLocationResolutionsState {
    pub manage: Arc<
        dyn party_service::use_cases::party_location_resolution::ManagePartyLocationResolutionUseCase,
    >,
    pub list: Arc<
        dyn party_service::use_cases::party_location_resolution::ListPartyLocationResolutionReviewsUseCase,
    >,
    pub authenticator: Arc<dyn TokenAuthenticator>,
}

#[derive(Clone)]
pub struct SourceLocationDefaultsState {
    pub assign: Arc<dyn listing_source_service::use_cases::location_default::AssignLocationDefaultUseCase>,
    pub clear: Arc<dyn listing_source_service::use_cases::location_default::ClearLocationDefaultUseCase>,
    pub change: Arc<dyn listing_source_service::use_cases::location_default::ChangeLocationDefaultApplicabilityUseCase>,
    pub get: Arc<dyn listing_source_service::use_cases::location_default::GetLocationDefaultUseCase>,
    pub authenticator: Arc<dyn TokenAuthenticator>,
}

#[derive(Clone)]
pub struct CoverageEstimatesState {
    pub list: Arc<
        dyn listing_source_service::use_cases::coverage_estimates::ListCoverageEstimatesUseCase,
    >,
    pub replace: Arc<
        dyn listing_source_service::use_cases::coverage_estimates::ReplaceCoverageEstimateUseCase,
    >,
    pub remove: Arc<
        dyn listing_source_service::use_cases::coverage_estimates::RemoveCoverageEstimateUseCase,
    >,
    pub authenticator: Arc<dyn TokenAuthenticator>,
}

#[derive(Clone)]
pub struct UserAddressesState {
    pub commands: Arc<dyn user_service::address_book::AddressBookCommands>,
    pub queries: Arc<dyn user_service::address_book::AddressBookQueries>,
    pub authenticator: Arc<dyn TokenAuthenticator>,
}

#[derive(Clone)]
pub struct AddressSuggestionsState {
    pub suggest: Arc<dyn geo_service::suggestions::SuggestAddressesUseCase>,
    pub authenticator: Arc<dyn TokenAuthenticator>,
}

#[derive(Clone)]
pub struct AdminProductListingsState {
    pub(crate) get: Arc<dyn GetAdminProductListingUseCase>,
    pub(crate) search: Arc<dyn SearchAdminProductListingsUseCase>,
    pub(crate) update: Arc<dyn UpdateAdminProductListingUseCase>,
    pub(crate) withdraw: Arc<dyn WithdrawAdminProductListingUseCase>,
    pub(crate) restore: Arc<dyn RestoreAdminProductListingUseCase>,
    pub(crate) take_down: Arc<dyn TakeDownAdminProductListingUseCase>,
    pub(crate) lift_takedown: Arc<dyn LiftAdminProductListingTakedownUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}
impl AdminProductListingsState {
    /// `mutations` serves every administrator write: update, withdraw, restore, take down and
    /// lift a takedown.
    pub fn new<M>(
        get: Arc<dyn GetAdminProductListingUseCase>,
        search: Arc<dyn SearchAdminProductListingsUseCase>,
        mutations: Arc<M>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self
    where
        M: UpdateAdminProductListingUseCase
            + WithdrawAdminProductListingUseCase
            + RestoreAdminProductListingUseCase
            + TakeDownAdminProductListingUseCase
            + LiftAdminProductListingTakedownUseCase
            + 'static,
    {
        Self {
            get,
            search,
            update: mutations.clone(),
            withdraw: mutations.clone(),
            restore: mutations.clone(),
            take_down: mutations.clone(),
            lift_takedown: mutations,
            authenticator,
        }
    }
}

#[derive(Clone)]
pub struct PartnerProductListingManagementState {
    pub(crate) get: Arc<dyn GetPartnerProductListingUseCase>,
    pub(crate) list: Arc<dyn ListPartnerProductListingsUseCase>,
    pub(crate) update: Arc<dyn UpdatePartnerProductListingUseCase>,
    pub(crate) withdraw: Arc<dyn WithdrawPartnerProductListingUseCase>,
    pub(crate) restore: Arc<dyn RestorePartnerProductListingUseCase>,
    pub(crate) authenticator: Arc<dyn TokenAuthenticator>,
}
impl PartnerProductListingManagementState {
    pub fn new(
        get: Arc<dyn GetPartnerProductListingUseCase>,
        list: Arc<dyn ListPartnerProductListingsUseCase>,
        update: Arc<dyn UpdatePartnerProductListingUseCase>,
        withdraw: Arc<dyn WithdrawPartnerProductListingUseCase>,
        restore: Arc<dyn RestorePartnerProductListingUseCase>,
        authenticator: Arc<dyn TokenAuthenticator>,
    ) -> Self {
        Self {
            get,
            list,
            update,
            withdraw,
            restore,
            authenticator,
        }
    }
}
