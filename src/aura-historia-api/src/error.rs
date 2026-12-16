use crate::auth::AuthError;
use admin_overview_service::AdminOverviewQueryError;
use auction_service::use_cases::{
    commands::{create_auction::CreateAuctionError, update_auction::UpdateAuctionError},
    queries::get_auction::GetAuctionError,
};
use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use billing_service::use_cases::{
    CreateBillingCheckoutSessionError, CreateBillingManagementSessionError,
    CreateBillingPortalSessionError,
};
use content_notice_service::use_cases::commands::decide_content_notice::DecideContentNoticeError;
use content_notice_service::use_cases::queries::get_admin_content_notice::GetAdminContentNoticeError;
use content_notice_service::use_cases::queries::list_admin_content_notices::ListAdminContentNoticesError;
use listing_source_service::use_cases::commands::create_listing_source::CreateListingSourceError;
use listing_source_service::use_cases::commands::delete_listing_source::DeleteListingSourceError;
use listing_source_service::use_cases::commands::update_listing_source::UpdateListingSourceError;
use listing_source_service::use_cases::queries::get_listing_source::GetListingSourceError;
use listing_source_service::use_cases::queries::get_public_listing_source_by_slug::GetPublicListingSourceBySlugError;
use listing_source_service::use_cases::queries::get_public_listing_source_coverage::GetPublicListingSourceCoverageError;
use listing_source_service::use_cases::queries::search_listing_sources::SearchListingSourcesError;
use listing_source_service::use_cases::queries::search_public_listing_sources::SearchPublicListingSourcesError;
use notification_service::use_cases::commands::delete_notification::DeleteNotificationError;
use notification_service::use_cases::commands::delete_notifications::DeleteNotificationsError;
use notification_service::use_cases::commands::update_all_notifications_seen::UpdateAllNotificationsSeenError;
use notification_service::use_cases::commands::update_notification_seen::UpdateNotificationSeenError;
use notification_service::use_cases::commands::update_notifications_seen::UpdateNotificationsSeenError;
use notification_service::use_cases::queries::list_notifications::ListNotificationsError;
use oauth_service::error::OAuthServiceError;
use partnership_service::use_cases::queries::list_administered_listing_sources::ListAdministeredListingSourcesError;
use partnership_service::use_cases::{
    commands::{
        approve_partnership_application::ApprovePartnershipApplicationError,
        dissolve_partnership::DissolvePartnershipError,
        grant_partnership_listing_source::GrantPartnershipListingSourceError,
        grant_partnership_membership::GrantPartnershipMembershipError,
        mark_partnership_application_in_review::MarkPartnershipApplicationInReviewError,
        put_listing_source_ingestion_configuration::PutListingSourceIngestionConfigurationError,
        reject_partnership_application::RejectPartnershipApplicationError,
        revoke_partnership_listing_source::RevokePartnershipListingSourceError,
        revoke_partnership_membership::RevokePartnershipMembershipError,
        submit_partnership_application::SubmitPartnershipApplicationError,
        withdraw_partnership_application::WithdrawPartnershipApplicationError,
    },
    queries::{
        get_admin_partnership::GetAdminPartnershipError,
        get_own_partnership_application::GetOwnPartnershipApplicationError,
        get_partnership_application::GetPartnershipApplicationError,
        list_admin_partnership_applications::ListAdminPartnershipApplicationsError,
        list_admin_partnerships::ListAdminPartnershipsError,
        list_own_partnership_applications::ListOwnPartnershipApplicationsError,
    },
};
use party_service::use_cases::commands::create_party::CreatePartyError;
use party_service::use_cases::commands::delete_party::DeletePartyError;
use party_service::use_cases::commands::update_party::UpdatePartyError;
use party_service::use_cases::queries::get_party::GetPartyError;
use party_service::use_cases::queries::search_parties::SearchPartiesError;
use product_listing_service::use_cases::{
    AuthorizeProductListingRawCaptureError, CreateProductListingError, GetProductListingError,
    GetProductListingHistoryError, GetPublicCatalogueOverviewError, GetSimilarProductListingsError,
    ProductListingIngestionSubmissionError, SearchProductListingsError, UpdateProductListingError,
    UpsertProductListingError, WithdrawProductListingError,
};
use search_filter_service::use_cases::{
    CreateSearchFilterError, DeleteOwnedSearchFilterError, GetOwnedSearchFilterError,
    ListOwnedSearchFiltersError, ListSearchFilterMatchesError, PreviewSearchFilterMatchesError,
    UpdateOwnedSearchFilterError, UpdateSearchFilterMatchFeedbackError,
};
use serde::Serialize;
use woocommerce_service::WoocommerceWebhookIntakeError;

use content_notice_core::content_notice::ContentNoticeInvariantError;
use content_notice_service::use_cases::commands::submit_content_notice::SubmitContentNoticeError;
use std::borrow::Cow;
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::num::NonZeroU32;
use user_service::use_cases::commands::change_user_role::ChangeUserRoleError;
use user_service::use_cases::commands::change_user_tier::ChangeUserTierError;
use user_service::use_cases::commands::create_access_token::CreateAccessTokenError;
use user_service::use_cases::commands::delete_access_token::DeleteAccessTokenError;
use user_service::use_cases::commands::delete_access_tokens::DeleteAccessTokensError;
use user_service::use_cases::commands::delete_user::DeleteUserError;
use user_service::use_cases::commands::revoke_user_sessions::RevokeUserSessionsError;
use user_service::use_cases::commands::update_access_token::UpdateAccessTokenError;
use user_service::use_cases::commands::update_user_profile::UpdateUserProfileError;
use user_service::use_cases::queries::admin_get_user::AdminGetUserError;
use user_service::use_cases::queries::check_user_admin::CheckUserAdminError;
use user_service::use_cases::queries::get_access_token::GetAccessTokenError;
use user_service::use_cases::queries::get_own_user::GetOwnUserError;
use user_service::use_cases::queries::list_access_tokens::ListAccessTokensError;
use user_service::use_cases::queries::list_admin_access_tokens::ListAdminAccessTokensError;
use user_service::use_cases::queries::search_users::SearchUsersError;
use user_service::use_cases::{SuspendUserError, UnsuspendUserError};
use watchlist_service::use_cases::{
    ListWatchlistError, UnwatchProductListingError, UpdateWatchlistProductListingError,
    WatchProductListingError,
};

#[derive(Debug, Serialize)]
pub(crate) struct ApiError {
    status: u16,
    title: &'static str,
    error: ApiErrorCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<ApiErrorSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip)]
    cause: Option<Box<dyn Error + Send + Sync>>,
    /// The request presented a bearer credential that is malformed, invalid or expired.
    #[serde(skip)]
    bearer_credential_rejected: bool,
    /// Seconds after which the client may retry, sent as `Retry-After`. 32 bits fit into the
    /// struct's padding, which keeps `Result<_, ApiError>` small.
    #[serde(skip)]
    retry_after_seconds: Option<NonZeroU32>,
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(transparent)]
pub(crate) struct ApiErrorCode(&'static str);

pub(crate) const ADMIN_OVERVIEW_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("ADMIN_OVERVIEW_INTERNAL_ERROR");
pub(crate) const ADMIN_OVERVIEW_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("ADMIN_OVERVIEW_TEMPORARILY_UNAVAILABLE");
pub(crate) const OVERVIEW_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("OVERVIEW_INTERNAL_ERROR");
pub(crate) const OVERVIEW_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("OVERVIEW_TEMPORARILY_UNAVAILABLE");
pub(crate) const AUCTION_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("AUCTION_INTERNAL_ERROR");
pub(crate) const AUCTION_NOT_FOUND: ApiErrorCode = ApiErrorCode("AUCTION_NOT_FOUND");
pub(crate) const AUCTION_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("AUCTION_TEMPORARILY_UNAVAILABLE");
pub(crate) const AUTH_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("AUTH_INTERNAL_ERROR");
pub(crate) const AUTH_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("AUTH_TEMPORARILY_UNAVAILABLE");
pub(crate) const ACCESS_TOKEN_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("ACCESS_TOKEN_INTERNAL_ERROR");
pub(crate) const ACCESS_TOKEN_NOT_FOUND: ApiErrorCode = ApiErrorCode("ACCESS_TOKEN_NOT_FOUND");
pub(crate) const ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE");
pub(crate) const INVALID_CREDENTIALS: ApiErrorCode = ApiErrorCode("INVALID_CREDENTIALS");
pub(crate) const SHIPPING_PROFILE_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("SHIPPING_PROFILE_NOT_FOUND");
pub(crate) const SHIPPING_LOCATION_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("SHIPPING_LOCATION_NOT_FOUND");
pub(crate) const SHIPPING_REFERENCE_INELIGIBLE: ApiErrorCode =
    ApiErrorCode("SHIPPING_REFERENCE_INELIGIBLE");
pub(crate) const SHIPPING_IMPORT_AUTHORITY_STALE: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_AUTHORITY_STALE");
pub(crate) const SHIPPING_IMPORT_OWNERSHIP_CONFLICT: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_OWNERSHIP_CONFLICT");
pub(crate) const SHIPPING_IMPORT_REQUEST_CONFLICT: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_REQUEST_CONFLICT");
pub(crate) const SHIPPING_IMPORT_OUT_OF_ORDER: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_OUT_OF_ORDER");
pub(crate) const SHIPPING_IMPORT_IDENTITY_EXISTS: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_IDENTITY_EXISTS");
pub(crate) const SHIPPING_IMPORT_DEPENDENCY_MISSING: ApiErrorCode =
    ApiErrorCode("SHIPPING_IMPORT_DEPENDENCY_MISSING");
pub(crate) const SHIPPING_STALE_REVISION: ApiErrorCode = ApiErrorCode("SHIPPING_STALE_REVISION");
pub(crate) const SHIPPING_CREATION_KEY_CONFLICT: ApiErrorCode =
    ApiErrorCode("SHIPPING_CREATION_KEY_CONFLICT");
pub(crate) const SHIPPING_REVISION_EXHAUSTED: ApiErrorCode =
    ApiErrorCode("SHIPPING_REVISION_EXHAUSTED");
pub(crate) const SHIPPING_PROFILE_RETIRED: ApiErrorCode = ApiErrorCode("SHIPPING_PROFILE_RETIRED");
pub(crate) const SHIPPING_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("SHIPPING_TEMPORARILY_UNAVAILABLE");
pub(crate) const SHIPPING_STORAGE_ERROR: ApiErrorCode = ApiErrorCode("SHIPPING_STORAGE_ERROR");
pub(crate) const BAD_BODY_VALUE: ApiErrorCode = ApiErrorCode("BAD_BODY_VALUE");
pub(crate) const BAD_HEADER_VALUE: ApiErrorCode = ApiErrorCode("BAD_HEADER_VALUE");
pub(crate) const BILLING_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("BILLING_INTERNAL_ERROR");
pub(crate) const BILLING_PROVIDER_FAILURE: ApiErrorCode = ApiErrorCode("BILLING_PROVIDER_FAILURE");
pub(crate) const BILLING_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("BILLING_TEMPORARILY_UNAVAILABLE");
pub(crate) const STRIPE_CUSTOMER_ALREADY_EXISTS: ApiErrorCode =
    ApiErrorCode("STRIPE_CUSTOMER_ALREADY_EXISTS");
pub(crate) const STRIPE_CUSTOMER_ASSOCIATION_CONFLICT: ApiErrorCode =
    ApiErrorCode("STRIPE_CUSTOMER_ASSOCIATION_CONFLICT");
pub(crate) const STRIPE_CUSTOMER_DOES_NOT_EXIST: ApiErrorCode =
    ApiErrorCode("STRIPE_CUSTOMER_DOES_NOT_EXIST");
pub(crate) const BAD_ORDER_VALUE: ApiErrorCode = ApiErrorCode("BAD_ORDER_VALUE");
pub(crate) const BAD_PATH_PARAMETER_VALUE: ApiErrorCode = ApiErrorCode("BAD_PATH_PARAMETER_VALUE");
pub(crate) const BAD_QUERY_PARAMETER_VALUE: ApiErrorCode =
    ApiErrorCode("BAD_QUERY_PARAMETER_VALUE");
pub(crate) const BAD_SORT_VALUE: ApiErrorCode = ApiErrorCode("BAD_SORT_VALUE");
pub(crate) const CONFLICT: ApiErrorCode = ApiErrorCode("CONFLICT");
pub(crate) const CONTENT_NOTICE_ALREADY_DECIDED: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_ALREADY_DECIDED");
pub(crate) const CONTENT_NOTICE_CONCURRENCY_CONFLICT: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_CONCURRENCY_CONFLICT");
pub(crate) const CONTENT_NOTICE_CONTACT_REQUIRED: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_CONTACT_REQUIRED");
pub(crate) const CONTENT_NOTICE_EXPLANATION_REQUIRED: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_EXPLANATION_REQUIRED");
pub(crate) const CONTENT_NOTICE_GOOD_FAITH_NOT_CONFIRMED: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_GOOD_FAITH_NOT_CONFIRMED");
pub(crate) const CONTENT_NOTICE_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_INTERNAL_ERROR");
pub(crate) const CONTENT_NOTICE_INVALID_FIELD: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_INVALID_FIELD");
pub(crate) const CONTENT_NOTICE_NOT_FOUND: ApiErrorCode = ApiErrorCode("CONTENT_NOTICE_NOT_FOUND");
pub(crate) const CONTENT_NOTICE_PROVIDER_OPT_OUT_REQUIRES_PROVIDER: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_PROVIDER_OPT_OUT_REQUIRES_PROVIDER");
pub(crate) const CONTENT_NOTICE_RATE_LIMITED: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_RATE_LIMITED");
pub(crate) const CONTENT_NOTICE_TARGET_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_TARGET_NOT_FOUND");
pub(crate) const CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE");
pub(crate) const PRODUCT_LISTING_INGESTION_PAYLOAD_TOO_LARGE: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_INGESTION_PAYLOAD_TOO_LARGE");
pub(crate) const FORBIDDEN: ApiErrorCode = ApiErrorCode("FORBIDDEN");
pub(crate) const INVALID_OBJECT_ID: ApiErrorCode = ApiErrorCode("INVALID_OBJECT_ID");
pub(crate) const LISTING_SOURCE_COVERAGE_ESTIMATE_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("LISTING_SOURCE_COVERAGE_ESTIMATE_NOT_FOUND");
pub(crate) const LISTING_SOURCE_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("LISTING_SOURCE_INTERNAL_ERROR");
pub(crate) const LISTING_SOURCE_NOT_FOUND: ApiErrorCode = ApiErrorCode("LISTING_SOURCE_NOT_FOUND");
pub(crate) const LISTING_SOURCE_CONCURRENCY_CONFLICT: ApiErrorCode =
    ApiErrorCode("LISTING_SOURCE_CONCURRENCY_CONFLICT");
pub(crate) const LISTING_SOURCE_WITHDRAWN: ApiErrorCode = ApiErrorCode("LISTING_SOURCE_WITHDRAWN");
pub(crate) const LISTING_SOURCE_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("LISTING_SOURCE_TEMPORARILY_UNAVAILABLE");
pub(crate) const PARTY_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("PARTY_INTERNAL_ERROR");
pub(crate) const PARTY_NOT_FOUND: ApiErrorCode = ApiErrorCode("PARTY_NOT_FOUND");
pub(crate) const PARTY_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PARTY_TEMPORARILY_UNAVAILABLE");
pub(crate) const PRODUCT_LISTING_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_INTERNAL_ERROR");
pub(crate) const PRODUCT_LISTING_CONCURRENCY_CONFLICT: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_CONCURRENCY_CONFLICT");
pub(crate) const PRODUCT_LISTING_WITHDRAWN: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_WITHDRAWN");
pub(crate) const PRODUCT_LISTING_TAKEN_DOWN: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_TAKEN_DOWN");
pub(crate) const PRODUCT_LISTING_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_NOT_FOUND");
pub(crate) const PRODUCT_LISTING_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_UNAVAILABLE");
pub(crate) const PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE");
pub(crate) const SEARCH_FILTER_ALREADY_EXISTS: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_ALREADY_EXISTS");
pub(crate) const SEARCH_FILTER_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_INTERNAL_ERROR");
pub(crate) const SEARCH_FILTER_INVALID_PATCH: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_INVALID_PATCH");
pub(crate) const SEARCH_FILTER_MATCH_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_MATCH_NOT_FOUND");
pub(crate) const SEARCH_FILTER_NOT_FOUND: ApiErrorCode = ApiErrorCode("SEARCH_FILTER_NOT_FOUND");
pub(crate) const SEARCH_FILTER_QUOTA_EXCEEDED: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_QUOTA_EXCEEDED");
pub(crate) const SEARCH_FILTER_RESTRICTED_FEATURE: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_RESTRICTED_FEATURE");
pub(crate) const SEARCH_FILTER_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("SEARCH_FILTER_TEMPORARILY_UNAVAILABLE");
pub(crate) const NEWSLETTER_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("NEWSLETTER_INTERNAL_ERROR");
pub(crate) const NEWSLETTER_CONFIRMATION_INVALID: ApiErrorCode =
    ApiErrorCode("NEWSLETTER_CONFIRMATION_INVALID");
pub(crate) const NEWSLETTER_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("NEWSLETTER_TEMPORARILY_UNAVAILABLE");
pub(crate) const LOOPS_WEBHOOK_CONFLICT: ApiErrorCode = ApiErrorCode("LOOPS_WEBHOOK_CONFLICT");
pub(crate) const LOOPS_WEBHOOK_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("LOOPS_WEBHOOK_INTERNAL_ERROR");
pub(crate) const LOOPS_WEBHOOK_INVALID_BODY: ApiErrorCode =
    ApiErrorCode("LOOPS_WEBHOOK_INVALID_BODY");
pub(crate) const LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE: ApiErrorCode =
    ApiErrorCode("LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE");
pub(crate) const LOOPS_WEBHOOK_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("LOOPS_WEBHOOK_TEMPORARILY_UNAVAILABLE");
pub(crate) const LOOPS_WEBHOOK_UNAUTHORIZED: ApiErrorCode =
    ApiErrorCode("LOOPS_WEBHOOK_UNAUTHORIZED");
pub(crate) const STRIPE_WEBHOOK_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("STRIPE_WEBHOOK_INTERNAL_ERROR");
pub(crate) const STRIPE_WEBHOOK_INVALID_BODY: ApiErrorCode =
    ApiErrorCode("STRIPE_WEBHOOK_INVALID_BODY");
pub(crate) const STRIPE_WEBHOOK_PAYLOAD_TOO_LARGE: ApiErrorCode =
    ApiErrorCode("STRIPE_WEBHOOK_PAYLOAD_TOO_LARGE");
pub(crate) const STRIPE_WEBHOOK_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("STRIPE_WEBHOOK_TEMPORARILY_UNAVAILABLE");
pub(crate) const STRIPE_WEBHOOK_UNAUTHORIZED: ApiErrorCode =
    ApiErrorCode("STRIPE_WEBHOOK_UNAUTHORIZED");
// The internal post-confirmation endpoint's codes; it is not part of the public API contract.
pub(crate) const POST_CONFIRMATION_CONFLICT: ApiErrorCode =
    ApiErrorCode("POST_CONFIRMATION_CONFLICT");
pub(crate) const POST_CONFIRMATION_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("POST_CONFIRMATION_INTERNAL_ERROR");
pub(crate) const POST_CONFIRMATION_INVALID_EVENT: ApiErrorCode =
    ApiErrorCode("POST_CONFIRMATION_INVALID_EVENT");
pub(crate) const POST_CONFIRMATION_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("POST_CONFIRMATION_TEMPORARILY_UNAVAILABLE");
pub(crate) const POST_CONFIRMATION_UNAUTHORIZED: ApiErrorCode =
    ApiErrorCode("POST_CONFIRMATION_UNAUTHORIZED");
// The internal pre-sign-up endpoint's codes; it is not part of the public API contract.
pub(crate) const PRE_SIGN_UP_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("PRE_SIGN_UP_INTERNAL_ERROR");
pub(crate) const PRE_SIGN_UP_INVALID_REQUEST: ApiErrorCode =
    ApiErrorCode("PRE_SIGN_UP_INVALID_REQUEST");
pub(crate) const PRE_SIGN_UP_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PRE_SIGN_UP_TEMPORARILY_UNAVAILABLE");
pub(crate) const PRE_SIGN_UP_UNAUTHORIZED: ApiErrorCode = ApiErrorCode("PRE_SIGN_UP_UNAUTHORIZED");
pub(crate) const NOTIFICATION_NOT_FOUND: ApiErrorCode = ApiErrorCode("NOTIFICATION_NOT_FOUND");
pub(crate) const NOTIFICATION_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("NOTIFICATION_TEMPORARILY_UNAVAILABLE");
pub(crate) const USER_ADDRESS_NOT_FOUND: ApiErrorCode = ApiErrorCode("USER_ADDRESS_NOT_FOUND");
/// A process-wide request-rate limit is exhausted; see `rate_limit`.
pub(crate) const REQUEST_RATE_LIMITED: ApiErrorCode = ApiErrorCode("REQUEST_RATE_LIMITED");
pub(crate) const ADDRESS_SUGGESTIONS_RATE_LIMITED: ApiErrorCode =
    ApiErrorCode("ADDRESS_SUGGESTIONS_RATE_LIMITED");
pub(crate) const ADDRESS_SUGGESTIONS_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("ADDRESS_SUGGESTIONS_UNAVAILABLE");
pub(crate) const ADDRESS_SUGGESTIONS_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("ADDRESS_SUGGESTIONS_INTERNAL_ERROR");
pub(crate) const ADDRESS_BOOK_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("ADDRESS_BOOK_INTERNAL_ERROR");
pub(crate) const ADDRESS_BOOK_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("ADDRESS_BOOK_TEMPORARILY_UNAVAILABLE");
pub(crate) const USER_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("USER_INTERNAL_ERROR");
pub(crate) const USER_NOT_FOUND: ApiErrorCode = ApiErrorCode("USER_NOT_FOUND");
pub(crate) const USER_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("USER_TEMPORARILY_UNAVAILABLE");
pub(crate) const WATCHLIST_ENTRY_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("WATCHLIST_ENTRY_NOT_FOUND");
pub(crate) const WATCHLIST_QUOTA_EXCEEDED: ApiErrorCode = ApiErrorCode("WATCHLIST_QUOTA_EXCEEDED");
pub(crate) const WATCHLIST_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("WATCHLIST_INTERNAL_ERROR");
pub(crate) const WATCHLIST_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("WATCHLIST_TEMPORARILY_UNAVAILABLE");
pub(crate) const PARTNERSHIP_APPLICATION_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_APPLICATION_NOT_FOUND");
pub(crate) const PARTNERSHIP_APPLICATION_LISTING_SOURCE_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_APPLICATION_LISTING_SOURCE_NOT_FOUND");
pub(crate) const PARTNERSHIP_APPLICATION_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_APPLICATION_INTERNAL_ERROR");
pub(crate) const PARTNERSHIP_APPLICATION_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_APPLICATION_TEMPORARILY_UNAVAILABLE");
pub(crate) const PARTNERSHIP_INTERNAL_ERROR: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_INTERNAL_ERROR");
pub(crate) const PARTNERSHIP_NOT_FOUND: ApiErrorCode = ApiErrorCode("PARTNERSHIP_NOT_FOUND");
pub(crate) const PARTNERSHIP_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("PARTNERSHIP_TEMPORARILY_UNAVAILABLE");
pub(crate) const OAUTH_AUTHORIZATION_CODE_EXPIRED: ApiErrorCode =
    ApiErrorCode("OAUTH_AUTHORIZATION_CODE_EXPIRED");
pub(crate) const OAUTH_AUTHORIZATION_CODE_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("OAUTH_AUTHORIZATION_CODE_NOT_FOUND");
pub(crate) const OAUTH_CLIENT_NOT_FOUND: ApiErrorCode = ApiErrorCode("OAUTH_CLIENT_NOT_FOUND");
pub(crate) const OAUTH_INTERNAL_ERROR: ApiErrorCode = ApiErrorCode("OAUTH_INTERNAL_ERROR");
pub(crate) const OAUTH_INVALID_CLIENT: ApiErrorCode = ApiErrorCode("OAUTH_INVALID_CLIENT");
pub(crate) const OAUTH_INVALID_CLIENT_METADATA: ApiErrorCode =
    ApiErrorCode("OAUTH_INVALID_CLIENT_METADATA");
pub(crate) const OAUTH_INVALID_CLIENT_SECRET: ApiErrorCode =
    ApiErrorCode("OAUTH_INVALID_CLIENT_SECRET");
pub(crate) const OAUTH_INVALID_CODE_VERIFIER: ApiErrorCode =
    ApiErrorCode("OAUTH_INVALID_CODE_VERIFIER");
pub(crate) const OAUTH_INVALID_REDIRECT_URI: ApiErrorCode =
    ApiErrorCode("OAUTH_INVALID_REDIRECT_URI");
pub(crate) const OAUTH_INVALID_RESOURCE: ApiErrorCode = ApiErrorCode("OAUTH_INVALID_RESOURCE");
pub(crate) const OAUTH_INVALID_SCOPE: ApiErrorCode = ApiErrorCode("OAUTH_INVALID_SCOPE");
pub(crate) const OAUTH_TEMPORARILY_UNAVAILABLE: ApiErrorCode =
    ApiErrorCode("OAUTH_TEMPORARILY_UNAVAILABLE");
pub(crate) const OAUTH_THIRD_PARTY_EXCHANGE_CODE_NOT_FOUND: ApiErrorCode =
    ApiErrorCode("OAUTH_THIRD_PARTY_EXCHANGE_CODE_NOT_FOUND");

impl Display for ApiErrorCode {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone)]
pub(crate) struct ApiErrorSource {
    field: Cow<'static, str>,
    #[serde(rename = "type")]
    source_type: ApiErrorSourceType,
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "UPPERCASE")]
enum ApiErrorSourceType {
    Body,
    Header,
    Path,
    Query,
}

impl ApiError {
    pub(crate) fn code(&self) -> ApiErrorCode {
        self.error
    }

    pub(crate) fn new(status: StatusCode, title: &'static str, error: ApiErrorCode) -> Self {
        Self {
            status: status.as_u16(),
            title,
            error,
            source: None,
            detail: None,
            cause: None,
            bearer_credential_rejected: false,
            retry_after_seconds: None,
        }
    }

    pub(crate) fn bad_request(error: ApiErrorCode) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "Bad Request", error)
    }

    pub(crate) fn unauthorized(error: ApiErrorCode) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Unauthorized", error)
    }

    pub(crate) fn forbidden(error: ApiErrorCode) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden", error)
    }

    pub(crate) fn not_found(error: ApiErrorCode) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found", error)
    }

    pub(crate) fn conflict(error: ApiErrorCode) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", error)
    }

    pub(crate) fn unprocessable_content(error: ApiErrorCode) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unprocessable Content",
            error,
        )
    }

    /// A `429` with `Retry-After`, at least one second and saturating at `u32::MAX`.
    pub(crate) fn too_many_requests(error: ApiErrorCode, retry_after_seconds: u64) -> Self {
        let seconds = u32::try_from(retry_after_seconds).unwrap_or(u32::MAX);
        Self {
            retry_after_seconds: Some(NonZeroU32::new(seconds).unwrap_or(NonZeroU32::MIN)),
            ..Self::new(StatusCode::TOO_MANY_REQUESTS, "Too Many Requests", error)
        }
    }

    pub(crate) fn internal_server_error(error: ApiErrorCode) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            error,
        )
    }

    pub(crate) fn service_unavailable(error: ApiErrorCode) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service Unavailable",
            error,
        )
    }

    pub(crate) fn with_body_field(mut self, field: impl Into<Cow<'static, str>>) -> Self {
        self.source = Some(ApiErrorSource {
            field: field.into(),
            source_type: ApiErrorSourceType::Body,
        });
        self
    }

    pub(crate) fn with_header_field(mut self, field: &'static str) -> Self {
        self.source = Some(ApiErrorSource {
            field: Cow::Borrowed(field),
            source_type: ApiErrorSourceType::Header,
        });
        self
    }

    pub(crate) fn with_query_field(mut self, field: &'static str) -> Self {
        self.source = Some(ApiErrorSource {
            field: Cow::Borrowed(field),
            source_type: ApiErrorSourceType::Query,
        });
        self
    }

    pub(crate) fn with_path_field(mut self, field: &'static str) -> Self {
        self.source = Some(ApiErrorSource {
            field: Cow::Borrowed(field),
            source_type: ApiErrorSourceType::Path,
        });
        self
    }

    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub(crate) fn with_cause(mut self, cause: application::error::BoxError) -> Self {
        self.cause = Some(cause);
        self
    }

    fn status_code(&self) -> StatusCode {
        match StatusCode::from_u16(self.status) {
            Ok(status) => status,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl Display for ApiError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {} - {}", self.status, self.error)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl Error for ApiError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause.as_deref().map(|cause| cause as &dyn Error)
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        use aura_historia_auth::AccessTokenAuthenticationError;

        let mut response = match &error {
            AuthError::TemporarilyUnavailable
            | AuthError::AuraAccessToken(
                AccessTokenAuthenticationError::TemporarilyUnavailable { .. },
            ) => ApiError::service_unavailable(AUTH_TEMPORARILY_UNAVAILABLE)
                .with_detail("Authentication is temporarily unavailable."),
            AuthError::Internal(_)
            | AuthError::AuraAccessToken(AccessTokenAuthenticationError::Internal { .. }) => {
                ApiError::internal_server_error(AUTH_INTERNAL_ERROR)
                    .with_detail("Authentication failed internally.")
            }
            AuthError::MissingCredentials | AuthError::InvalidAuthorizationHeader => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is invalid.")
            }
            AuthError::MalformedCredentials
            | AuthError::InvalidCredentials
            | AuthError::MissingClaim(_)
            | AuthError::InvalidClaimType(_)
            | AuthError::JwksKeyNotFound
            | AuthError::AuraAccessToken(
                AccessTokenAuthenticationError::MalformedCredentials { .. }
                | AccessTokenAuthenticationError::InvalidCredentials,
            ) => ApiError {
                bearer_credential_rejected: true,
                ..ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is invalid.")
            },
        };
        response.cause = Some(application::error::box_error(error));
        response
    }
}

impl From<AdminOverviewQueryError> for ApiError {
    fn from(error: AdminOverviewQueryError) -> Self {
        match error {
            AdminOverviewQueryError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            AdminOverviewQueryError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            AdminOverviewQueryError::AdminAuthorizationTemporarilyUnavailable { .. }
            | AdminOverviewQueryError::ReaderTemporarilyUnavailable { .. }
            | AdminOverviewQueryError::BeginTransaction { .. }
            | AdminOverviewQueryError::CommitTransaction { .. } => {
                ApiError::service_unavailable(ADMIN_OVERVIEW_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Admin overview is temporarily unavailable.")
            }
            AdminOverviewQueryError::AdminAuthorizationInvalidReadModel { .. }
            | AdminOverviewQueryError::AdminAuthorizationInternal { .. }
            | AdminOverviewQueryError::ReaderInvalidReadModel { .. }
            | AdminOverviewQueryError::ReaderInternal { .. } => {
                ApiError::internal_server_error(ADMIN_OVERVIEW_INTERNAL_ERROR)
                    .with_detail("Admin overview failed internally.")
            }
        }
    }
}

impl From<GetPublicCatalogueOverviewError> for ApiError {
    fn from(error: GetPublicCatalogueOverviewError) -> Self {
        match error {
            GetPublicCatalogueOverviewError::NotYetCalculated => {
                ApiError::service_unavailable(OVERVIEW_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Overview has not been calculated yet.")
            }
            GetPublicCatalogueOverviewError::ReaderTemporarilyUnavailable { .. }
            | GetPublicCatalogueOverviewError::BeginTransaction { .. }
            | GetPublicCatalogueOverviewError::CommitTransaction { .. } => {
                ApiError::service_unavailable(OVERVIEW_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Overview is temporarily unavailable.")
            }
            GetPublicCatalogueOverviewError::ReaderInvalidReadModel { .. } => {
                ApiError::internal_server_error(OVERVIEW_INTERNAL_ERROR)
                    .with_detail("Overview failed internally.")
            }
        }
    }
}

impl From<CreateAuctionError> for ApiError {
    fn from(error: CreateAuctionError) -> Self {
        match error {
            CreateAuctionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateAuctionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateAuctionError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            CreateAuctionError::SourceAuctionAlreadyExists => ApiError::conflict(CONFLICT)
                .with_detail(
                    "An Auction already exists for this listing source and source auction ID.",
                ),
            CreateAuctionError::TemporarilyUnavailable { .. }
            | CreateAuctionError::BeginTransactionFailed(_)
            | CreateAuctionError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction could not be created right now.")
            }
            CreateAuctionError::InvalidPersistedState { .. }
            | CreateAuctionError::EventPersistenceFailed { .. }
            | CreateAuctionError::Internal { .. } => {
                ApiError::internal_server_error(AUCTION_INTERNAL_ERROR)
                    .with_detail("Auction create failed internally.")
            }
        }
    }
}

impl From<GetAuctionError> for ApiError {
    fn from(error: GetAuctionError) -> Self {
        match error {
            GetAuctionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetAuctionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetAuctionError::NotFound => {
                ApiError::not_found(AUCTION_NOT_FOUND).with_detail("Auction was not found.")
            }
            GetAuctionError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction is temporarily unavailable.")
            }
            GetAuctionError::InvalidPersistedState { .. } | GetAuctionError::Internal { .. } => {
                ApiError::internal_server_error(AUCTION_INTERNAL_ERROR)
                    .with_detail("Auction details failed internally.")
            }
        }
    }
}

impl From<UpdateAuctionError> for ApiError {
    fn from(error: UpdateAuctionError) -> Self {
        match error {
            UpdateAuctionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateAuctionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateAuctionError::NotFound => {
                ApiError::not_found(AUCTION_NOT_FOUND).with_detail("Auction was not found.")
            }
            UpdateAuctionError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Auction was changed concurrently.")
            }
            UpdateAuctionError::InvalidSchedule { .. } => ApiError::bad_request(BAD_BODY_VALUE)
                .with_detail("schedule has invalid comparable bounds."),
            UpdateAuctionError::TemporarilyUnavailable { .. }
            | UpdateAuctionError::BeginTransactionFailed(_)
            | UpdateAuctionError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction could not be updated right now.")
            }
            UpdateAuctionError::InvalidPersistedState { .. }
            | UpdateAuctionError::EventPersistenceFailed { .. }
            | UpdateAuctionError::Internal { .. } => {
                ApiError::internal_server_error(AUCTION_INTERNAL_ERROR)
                    .with_detail("Auction update failed internally.")
            }
        }
    }
}

impl From<ListNotificationsError> for ApiError {
    fn from(error: ListNotificationsError) -> Self {
        match error {
            ListNotificationsError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListNotificationsError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListNotificationsError::ReadFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<UpdateNotificationSeenError> for ApiError {
    fn from(error: UpdateNotificationSeenError) -> Self {
        match error {
            UpdateNotificationSeenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateNotificationSeenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateNotificationSeenError::NotFound => ApiError::not_found(NOTIFICATION_NOT_FOUND)
                .with_detail("Notification was not found."),
            UpdateNotificationSeenError::UpdateFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<UpdateNotificationsSeenError> for ApiError {
    fn from(error: UpdateNotificationsSeenError) -> Self {
        match error {
            UpdateNotificationsSeenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateNotificationsSeenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateNotificationsSeenError::EmptyNotificationIds => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("notificationIds must contain at least one Notification ID.")
            }
            UpdateNotificationsSeenError::UpdateFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<UpdateAllNotificationsSeenError> for ApiError {
    fn from(error: UpdateAllNotificationsSeenError) -> Self {
        match error {
            UpdateAllNotificationsSeenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateAllNotificationsSeenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateAllNotificationsSeenError::UpdateFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<DeleteNotificationError> for ApiError {
    fn from(error: DeleteNotificationError) -> Self {
        match error {
            DeleteNotificationError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteNotificationError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteNotificationError::NotFound => ApiError::not_found(NOTIFICATION_NOT_FOUND)
                .with_detail("Notification was not found."),
            DeleteNotificationError::DeleteFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<DeleteNotificationsError> for ApiError {
    fn from(error: DeleteNotificationsError) -> Self {
        match error {
            DeleteNotificationsError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteNotificationsError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteNotificationsError::DeleteFailed(error) => {
                ApiError::service_unavailable(NOTIFICATION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Notifications are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<ListOwnedSearchFiltersError> for ApiError {
    fn from(error: ListOwnedSearchFiltersError) -> Self {
        match error {
            ListOwnedSearchFiltersError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListOwnedSearchFiltersError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            error @ (ListOwnedSearchFiltersError::SearchFilterListReadFailed { .. }
            | ListOwnedSearchFiltersError::ListingSourceReadFailed { .. }) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filters are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
            error @ ListOwnedSearchFiltersError::ListingSourceStateInvalid { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filters failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<GetOwnedSearchFilterError> for ApiError {
    fn from(error: GetOwnedSearchFilterError) -> Self {
        match error {
            GetOwnedSearchFilterError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetOwnedSearchFilterError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetOwnedSearchFilterError::SearchFilterNotFound => {
                ApiError::not_found(SEARCH_FILTER_NOT_FOUND)
                    .with_detail("Search filter was not found.")
            }
            error @ (GetOwnedSearchFilterError::SearchFilterReadFailed { .. }
            | GetOwnedSearchFilterError::ListingSourceReadFailed { .. }) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter is temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
            error @ GetOwnedSearchFilterError::ListingSourceStateInvalid { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<CreateSearchFilterError> for ApiError {
    fn from(error: CreateSearchFilterError) -> Self {
        match error {
            CreateSearchFilterError::ShippingDestination(error) => error.into(),
            CreateSearchFilterError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateSearchFilterError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateSearchFilterError::SearchFilterAlreadyExists => {
                ApiError::conflict(SEARCH_FILTER_ALREADY_EXISTS)
                    .with_detail("Search filter already exists.")
            }
            CreateSearchFilterError::UserNotFound => ApiError::not_found(USER_NOT_FOUND)
                .with_detail("User was not found."),
            CreateSearchFilterError::SearchFilterQuotaExceeded {
                active_count,
                quota,
            } => ApiError::unprocessable_content(SEARCH_FILTER_QUOTA_EXCEEDED).with_detail(
                format!(
                    "Exceeded the maximum amount of search filters. There are already {active_count}/{quota} active search filters occupied."
                ),
            ),
            CreateSearchFilterError::SearchFilterFeatureRestricted { feature } => {
                ApiError::unprocessable_content(SEARCH_FILTER_RESTRICTED_FEATURE).with_detail(
                    format!(
                        "Search filter contains forbidden search field '{feature}' which requires a higher user tier."
                    ),
                )
            }
            CreateSearchFilterError::PersistedSearchFilterStateInvalid { .. }
            | CreateSearchFilterError::ListingSourceStateInvalid { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter state is invalid.")
            }
            CreateSearchFilterError::EmbeddingGenerationFailed { .. }
            | CreateSearchFilterError::ListingSourceReadFailed { .. }
            | CreateSearchFilterError::UserTierEntitlementsLockFailed { .. }
            | CreateSearchFilterError::SearchFilterQuotaReadFailed { .. }
            | CreateSearchFilterError::SearchFilterInsertFailed { .. }
            | CreateSearchFilterError::BeginTransactionFailed(_)
            | CreateSearchFilterError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter could not be created right now.")
            }
        }
    }
}

impl From<PreviewSearchFilterMatchesError> for ApiError {
    fn from(error: PreviewSearchFilterMatchesError) -> Self {
        match error {
            PreviewSearchFilterMatchesError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            PreviewSearchFilterMatchesError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            PreviewSearchFilterMatchesError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            PreviewSearchFilterMatchesError::SearchFilterFeatureRestricted { feature } => {
                ApiError::unprocessable_content(SEARCH_FILTER_RESTRICTED_FEATURE).with_detail(
                    format!(
                        "Search filter contains forbidden search field '{feature}' which requires a higher user tier."
                    ),
                )
            }
            // Shipping keeps its own codes, as on the other search-filter listing routes.
            PreviewSearchFilterMatchesError::Presentation(SearchProductListingsError::Shipping(
                error,
            )) => error.into(),
            error @ (PreviewSearchFilterMatchesError::ClassifierUnavailable { .. }
            | PreviewSearchFilterMatchesError::UserTierReadFailed { .. }
            | PreviewSearchFilterMatchesError::EmbeddingGenerationFailed { .. }
            | PreviewSearchFilterMatchesError::FxRateSnapshotReadFailed { .. }
            | PreviewSearchFilterMatchesError::FxRateSnapshotMissing
            | PreviewSearchFilterMatchesError::ProductListingSearchFailed { .. }
            | PreviewSearchFilterMatchesError::ProductListingSourceReadFailed { .. }
            | PreviewSearchFilterMatchesError::BeginTransactionFailed(_)
            | PreviewSearchFilterMatchesError::CommitTransactionFailed(_)
            | PreviewSearchFilterMatchesError::Presentation(
                SearchProductListingsError::ListingSourceSummaryQueryFailed { .. }
                | SearchProductListingsError::ProductListingUserStateQueryFailed { .. }
                | SearchProductListingsError::ContentAssessmentQueryFailed { .. },
            )) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter preview is temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
            error @ (PreviewSearchFilterMatchesError::ClassifierMisconfigured { .. }
            | PreviewSearchFilterMatchesError::FxRateSnapshotInvalid { .. }
            | PreviewSearchFilterMatchesError::ProductListingSearchResultInvalid { .. }
            | PreviewSearchFilterMatchesError::ProductListingSourceStateInvalid { .. }
            | PreviewSearchFilterMatchesError::ProductListingSourceMismatch
            | PreviewSearchFilterMatchesError::Presentation(_)) => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter preview failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<UpdateOwnedSearchFilterError> for ApiError {
    fn from(error: UpdateOwnedSearchFilterError) -> Self {
        match error {
            UpdateOwnedSearchFilterError::ShippingDestination(error) => error.into(),
            UpdateOwnedSearchFilterError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateOwnedSearchFilterError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateOwnedSearchFilterError::SearchFilterNotFound => {
                ApiError::not_found(SEARCH_FILTER_NOT_FOUND)
                    .with_detail("Search filter was not found.")
            }
            UpdateOwnedSearchFilterError::UserNotFound => ApiError::not_found(USER_NOT_FOUND)
                .with_detail("User was not found."),
            UpdateOwnedSearchFilterError::SearchFilterQuotaExceeded {
                active_count,
                quota,
            } => ApiError::unprocessable_content(SEARCH_FILTER_QUOTA_EXCEEDED).with_detail(
                format!(
                    "Exceeded the maximum amount of search filters. There are already {active_count}/{quota} active search filters occupied."
                ),
            ),
            UpdateOwnedSearchFilterError::SearchFilterFeatureRestricted { feature } => {
                ApiError::unprocessable_content(SEARCH_FILTER_RESTRICTED_FEATURE).with_detail(
                    format!(
                        "Search filter contains forbidden search field '{feature}' which requires a higher user tier."
                    ),
                )
            }
            UpdateOwnedSearchFilterError::InvalidSearchFilterPatch => {
                ApiError::bad_request(SEARCH_FILTER_INVALID_PATCH)
                    .with_detail("Search filter patch is invalid.")
            }
            UpdateOwnedSearchFilterError::SearchFilterConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Search filter was changed concurrently.")
            }
            UpdateOwnedSearchFilterError::PersistedSearchFilterStateInvalid { .. }
            | UpdateOwnedSearchFilterError::ListingSourceStateInvalid { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter state is invalid.")
            }
            UpdateOwnedSearchFilterError::EmbeddingGenerationFailed { .. }
            | UpdateOwnedSearchFilterError::ListingSourceReadFailed { .. }
            | UpdateOwnedSearchFilterError::UserTierEntitlementsLockFailed { .. }
            | UpdateOwnedSearchFilterError::SearchFilterQuotaReadFailed { .. }
            | UpdateOwnedSearchFilterError::SearchFilterLookupFailed { .. }
            | UpdateOwnedSearchFilterError::SearchFilterUpdateFailed { .. }
            | UpdateOwnedSearchFilterError::BeginTransactionFailed(_)
            | UpdateOwnedSearchFilterError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter could not be updated right now.")
            }
        }
    }
}

impl From<DeleteOwnedSearchFilterError> for ApiError {
    fn from(error: DeleteOwnedSearchFilterError) -> Self {
        match error {
            DeleteOwnedSearchFilterError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteOwnedSearchFilterError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteOwnedSearchFilterError::SearchFilterNotFound => {
                ApiError::not_found(SEARCH_FILTER_NOT_FOUND)
                    .with_detail("Search filter was not found.")
            }
            DeleteOwnedSearchFilterError::PersistedSearchFilterStateInvalid { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter state is invalid.")
            }
            DeleteOwnedSearchFilterError::SearchFilterLookupFailed { .. }
            | DeleteOwnedSearchFilterError::SearchFilterDeletionFailed { .. }
            | DeleteOwnedSearchFilterError::BeginTransactionFailed(_)
            | DeleteOwnedSearchFilterError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter could not be deleted right now.")
            }
        }
    }
}

impl From<aura_historia_contracts::saved_searches::MatchCursorOutputError> for ApiError {
    fn from(error: aura_historia_contracts::saved_searches::MatchCursorOutputError) -> Self {
        let mut response = Self::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
            .with_detail("Search-filter match cursor failed internally.");
        response.cause = Some(application::error::box_error(error));
        response
    }
}

impl From<ListSearchFilterMatchesError> for ApiError {
    fn from(error: ListSearchFilterMatchesError) -> Self {
        match error {
            ListSearchFilterMatchesError::Shipping(error) => error.into(),
            ListSearchFilterMatchesError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListSearchFilterMatchesError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListSearchFilterMatchesError::SearchFilterNotFound => {
                ApiError::not_found(SEARCH_FILTER_NOT_FOUND)
                    .with_detail("Search filter was not found.")
            }
            ListSearchFilterMatchesError::ProductListingDetailsInvalid { .. }
            | ListSearchFilterMatchesError::PricingFxSnapshotInvalid { .. }
            | ListSearchFilterMatchesError::SaleFxSnapshotMismatch { .. }
            | ListSearchFilterMatchesError::ProductListingPriceConversionFailed { .. } => {
                ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter match product data is invalid.")
            }
            ListSearchFilterMatchesError::SearchFilterMatchReadFailed { .. }
            | ListSearchFilterMatchesError::ProductListingDetailsReadFailed { .. }
            | ListSearchFilterMatchesError::CurrentPricingFxSnapshotMissing
            | ListSearchFilterMatchesError::SalePricingFxSnapshotMissing { .. }
            | ListSearchFilterMatchesError::PricingFxSnapshotUnavailable { .. }
            | ListSearchFilterMatchesError::BeginPricingTransactionFailed(_)
            | ListSearchFilterMatchesError::CommitPricingTransactionFailed(_) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter matches are temporarily unavailable.")
            }
        }
    }
}

impl From<UpdateSearchFilterMatchFeedbackError> for ApiError {
    fn from(error: UpdateSearchFilterMatchFeedbackError) -> Self {
        match error {
            UpdateSearchFilterMatchFeedbackError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateSearchFilterMatchFeedbackError::ActorMayNotManageSearchFilter => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateSearchFilterMatchFeedbackError::SearchFilterNotFound => {
                ApiError::not_found(SEARCH_FILTER_NOT_FOUND)
                    .with_detail("Search filter was not found.")
            }
            UpdateSearchFilterMatchFeedbackError::SearchFilterMatchNotFound => {
                ApiError::not_found(SEARCH_FILTER_MATCH_NOT_FOUND)
                    .with_detail("Search filter match was not found.")
            }
            UpdateSearchFilterMatchFeedbackError::PersistedSearchFilterStateInvalid { .. }
            | UpdateSearchFilterMatchFeedbackError::PersistedSearchFilterMatchStateInvalid {
                ..
            } => ApiError::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                .with_detail("Search filter state is invalid."),
            UpdateSearchFilterMatchFeedbackError::SearchFilterLookupFailed { .. }
            | UpdateSearchFilterMatchFeedbackError::SearchFilterMatchLookupFailed { .. }
            | UpdateSearchFilterMatchFeedbackError::SearchFilterMatchUpdateFailed { .. }
            | UpdateSearchFilterMatchFeedbackError::BeginTransactionFailed(_)
            | UpdateSearchFilterMatchFeedbackError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter match could not be updated right now.")
            }
        }
    }
}

/// A creation would list the site of a withdrawn ListingSource, which is reinstated instead.
fn withdrawn_source_exists(listing_source_id: listing_source_core::ListingSourceId) -> ApiError {
    ApiError::conflict(LISTING_SOURCE_WITHDRAWN).with_detail(format!(
        "Withdrawn listing source {listing_source_id} already lists this site; reinstate it instead."
    ))
}

impl From<CreateListingSourceError> for ApiError {
    fn from(error: CreateListingSourceError) -> Self {
        match error {
            CreateListingSourceError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateListingSourceError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateListingSourceError::OperatorPartyNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source operator was not found.")
            }
            CreateListingSourceError::ListingIngestionConfigurationMismatch => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("Listing source ingestion configuration is invalid.")
            }
            CreateListingSourceError::WithdrawnSourceExists { listing_source_id } => {
                withdrawn_source_exists(listing_source_id)
            }
            CreateListingSourceError::OperatorPartySlugConflict { .. }
            | CreateListingSourceError::SlugConflict { .. }
            | CreateListingSourceError::ShopifyDomainConflict { .. } => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Listing source conflicts with current state.")
            }
            CreateListingSourceError::TemporarilyUnavailable { .. }
            | CreateListingSourceError::BeginTransactionFailed(_)
            | CreateListingSourceError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source could not be created right now.")
            }
            CreateListingSourceError::InvalidPersistedState { .. }
            | CreateListingSourceError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source create failed internally.")
            }
        }
    }
}

impl From<DeleteListingSourceError> for ApiError {
    fn from(error: DeleteListingSourceError) -> Self {
        match error {
            DeleteListingSourceError::AuthenticatedActorRequired => ApiError::unauthorized(INVALID_CREDENTIALS)
                .with_header_field("Authorization")
                .with_detail("Bearer token is required."),
            DeleteListingSourceError::Forbidden => ApiError::forbidden(FORBIDDEN)
                .with_detail("Operation is not permitted."),
            DeleteListingSourceError::NotFound => ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                .with_detail("Listing source was not found."),
            DeleteListingSourceError::DependencyConflict { blocker } => ApiError::conflict(CONFLICT)
                .with_detail(match blocker {
                    listing_source_service::ports::ListingSourceDeletionBlocker::Auctions => "Listing source has retained Auctions.",
                    listing_source_service::ports::ListingSourceDeletionBlocker::ProductListings => "Listing source has ProductListings.",
                    listing_source_service::ports::ListingSourceDeletionBlocker::RawStreams => "Listing source has raw-ingestion data.",
                    listing_source_service::ports::ListingSourceDeletionBlocker::ApprovedPartnershipApplication => "Listing source is retained by an approved PartnershipApplication.",
                    listing_source_service::ports::ListingSourceDeletionBlocker::ExistingSourcePartnershipApplication => "Listing source is retained by a PartnershipApplication proposal.",
                }),
            DeleteListingSourceError::ConcurrencyConflict => ApiError::conflict(CONFLICT)
                .with_detail("Listing source conflicts with current state."),
            DeleteListingSourceError::TemporarilyUnavailable { .. }
            | DeleteListingSourceError::BeginTransactionFailed(_)
            | DeleteListingSourceError::CommitTransactionFailed(_) => ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                .with_detail("Listing source could not be deleted right now."),
            DeleteListingSourceError::InvalidPersistedState { .. }
            | DeleteListingSourceError::Internal { .. } => ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                .with_detail("Listing source deletion failed internally."),
        }
    }
}

impl From<UpdateListingSourceError> for ApiError {
    fn from(error: UpdateListingSourceError) -> Self {
        match error {
            UpdateListingSourceError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateListingSourceError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateListingSourceError::NotFound => ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                .with_detail("Listing source was not found."),
            UpdateListingSourceError::OperatorPartyNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source operator was not found.")
            }
            UpdateListingSourceError::ListingIngestionConfigurationMismatch => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("Listing source ingestion configuration is invalid.")
            }
            UpdateListingSourceError::ConcurrencyConflict
            | UpdateListingSourceError::SlugConflict { .. }
            | UpdateListingSourceError::ShopifyDomainConflict { .. } => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Listing source conflicts with current state.")
            }
            UpdateListingSourceError::TemporarilyUnavailable { .. }
            | UpdateListingSourceError::BeginTransactionFailed(_)
            | UpdateListingSourceError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source could not be updated right now.")
            }
            UpdateListingSourceError::InvalidPersistedState { .. }
            | UpdateListingSourceError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source update failed internally.")
            }
        }
    }
}

impl From<PutListingSourceIngestionConfigurationError> for ApiError {
    fn from(error: PutListingSourceIngestionConfigurationError) -> Self {
        match error {
            PutListingSourceIngestionConfigurationError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            PutListingSourceIngestionConfigurationError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            PutListingSourceIngestionConfigurationError::NotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            PutListingSourceIngestionConfigurationError::InvalidConfiguration => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("Listing source ingestion configuration is invalid.")
            }
            PutListingSourceIngestionConfigurationError::ConcurrencyConflict
            | PutListingSourceIngestionConfigurationError::ShopifyDomainConflict { .. } => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Listing source conflicts with current state.")
            }
            PutListingSourceIngestionConfigurationError::TemporarilyUnavailable { .. }
            | PutListingSourceIngestionConfigurationError::BeginTransactionFailed(_)
            | PutListingSourceIngestionConfigurationError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source configuration could not be updated right now.")
            }
            PutListingSourceIngestionConfigurationError::InvalidPersistedState { .. }
            | PutListingSourceIngestionConfigurationError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source configuration failed internally.")
            }
        }
    }
}

impl From<GetListingSourceError> for ApiError {
    fn from(error: GetListingSourceError) -> Self {
        match error {
            GetListingSourceError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetListingSourceError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetListingSourceError::NotFound => ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                .with_detail("Listing source was not found."),
            GetListingSourceError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source details are temporarily unavailable.")
            }
            GetListingSourceError::InvalidReadModel { .. }
            | GetListingSourceError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source details failed internally.")
            }
        }
    }
}

impl From<GetPublicListingSourceBySlugError> for ApiError {
    fn from(error: GetPublicListingSourceBySlugError) -> Self {
        match error {
            GetPublicListingSourceBySlugError::NotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            GetPublicListingSourceBySlugError::TemporarilyUnavailable { .. }
            | GetPublicListingSourceBySlugError::BeginTransaction { .. }
            | GetPublicListingSourceBySlugError::CommitTransaction { .. } => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Public listing source details are temporarily unavailable.")
            }
            GetPublicListingSourceBySlugError::InvalidReadModel { .. }
            | GetPublicListingSourceBySlugError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Public listing source details failed internally.")
            }
        }
    }
}

impl From<SearchPublicListingSourcesError> for ApiError {
    fn from(error: SearchPublicListingSourcesError) -> Self {
        match error {
            SearchPublicListingSourcesError::TemporarilyUnavailable { .. }
            | SearchPublicListingSourcesError::BeginTransaction { .. }
            | SearchPublicListingSourcesError::CommitTransaction { .. } => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Public listing source search is temporarily unavailable.")
            }
            SearchPublicListingSourcesError::InvalidReadModel { .. }
            | SearchPublicListingSourcesError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Public listing source search failed internally.")
            }
        }
    }
}

impl From<GetPublicListingSourceCoverageError> for ApiError {
    fn from(error: GetPublicListingSourceCoverageError) -> Self {
        match error {
            GetPublicListingSourceCoverageError::TemporarilyUnavailable { .. }
            | GetPublicListingSourceCoverageError::BeginTransaction { .. }
            | GetPublicListingSourceCoverageError::CommitTransaction { .. } => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Public listing source coverage is temporarily unavailable.")
            }
            GetPublicListingSourceCoverageError::InvalidReadModel { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Public listing source coverage failed internally.")
            }
        }
    }
}

impl From<SearchListingSourcesError> for ApiError {
    fn from(error: SearchListingSourcesError) -> Self {
        match error {
            SearchListingSourcesError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            SearchListingSourcesError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            SearchListingSourcesError::CursorScopeMismatch => crate::keyset_cursor::foreign_scope(),
            SearchListingSourcesError::TemporarilyUnavailable { .. }
            | SearchListingSourcesError::BeginTransactionFailed(_)
            | SearchListingSourcesError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source search is temporarily unavailable.")
            }
            SearchListingSourcesError::InvalidReadModel { .. }
            | SearchListingSourcesError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source search failed internally.")
            }
        }
    }
}

impl From<ListAdministeredListingSourcesError> for ApiError {
    fn from(error: ListAdministeredListingSourcesError) -> Self {
        match error {
            ListAdministeredListingSourcesError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListAdministeredListingSourcesError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListAdministeredListingSourcesError::InvalidPageSize => {
                ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("size")
            }
            ListAdministeredListingSourcesError::CursorScopeMismatch => {
                ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("after")
            }
            ListAdministeredListingSourcesError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Administered listing sources are temporarily unavailable.")
            }
            ListAdministeredListingSourcesError::InvalidReadModel { .. }
            | ListAdministeredListingSourcesError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Administered listing sources failed internally.")
            }
        }
    }
}

impl From<CreateProductListingError> for ApiError {
    fn from(error: CreateProductListingError) -> Self {
        match error {
            CreateProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateProductListingError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            CreateProductListingError::AuctionNotFound => {
                ApiError::not_found(AUCTION_NOT_FOUND).with_detail("Auction was not found.")
            }
            CreateProductListingError::AuctionSourceMismatch => ApiError::conflict(CONFLICT)
                .with_detail("Auction belongs to another ListingSource."),
            CreateProductListingError::SourceListingAlreadyExists => ApiError::conflict(CONFLICT)
                .with_detail("ProductListing conflicts with current state."),
            CreateProductListingError::ProductListingTitleSlugAlreadyExists
            | CreateProductListingError::ProductListingTitleSlugGenerationExhausted => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing title slug generation is temporarily unavailable.")
            }
            CreateProductListingError::InvalidProductListing => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("ProductListing create is invalid.")
            }
            CreateProductListingError::AuctionReferenceTemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction reference validation is temporarily unavailable.")
            }
            CreateProductListingError::PartnerAuthorizationTemporarilyUnavailable { .. }
            | CreateProductListingError::PersistenceFailed { .. }
            | CreateProductListingError::ConcurrencyConflict
            | CreateProductListingError::InvalidDeliveryPersisted { .. }
            | CreateProductListingError::EventAppenderFailed { .. }
            | CreateProductListingError::BeginTransactionFailed(_)
            | CreateProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing create is temporarily unavailable.")
            }
            CreateProductListingError::PartnerAuthorizationInternal { .. }
            | CreateProductListingError::CreatedEventMissing => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing create failed internally.")
            }
        }
    }
}

impl From<UpdateProductListingError> for ApiError {
    fn from(error: UpdateProductListingError) -> Self {
        match error {
            UpdateProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateProductListingError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            UpdateProductListingError::NotFound => ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                .with_detail("ProductListing was not found."),
            UpdateProductListingError::ListingWithdrawn => {
                ApiError::conflict(CONFLICT).with_detail("ProductListing has been withdrawn.")
            }
            UpdateProductListingError::AuctionNotFound => {
                ApiError::not_found(AUCTION_NOT_FOUND).with_detail("Auction was not found.")
            }
            UpdateProductListingError::AuctionSourceMismatch => ApiError::conflict(CONFLICT)
                .with_detail("Auction belongs to another ListingSource."),
            UpdateProductListingError::UrlRequired => {
                ApiError::bad_request(BAD_BODY_VALUE).with_detail("ProductListing URL is required.")
            }
            UpdateProductListingError::InvalidProductListing => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("ProductListing update is invalid.")
            }
            UpdateProductListingError::AuctionReferenceTemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction reference validation is temporarily unavailable.")
            }
            UpdateProductListingError::PartnerAuthorizationTemporarilyUnavailable { .. }
            | UpdateProductListingError::PersistenceFailed { .. }
            | UpdateProductListingError::ConcurrencyConflict
            | UpdateProductListingError::InvalidDeliveryPersisted { .. }
            | UpdateProductListingError::EventAppenderFailed { .. }
            | UpdateProductListingError::BeginTransactionFailed(_)
            | UpdateProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing update is temporarily unavailable.")
            }
            UpdateProductListingError::PartnerAuthorizationInternal { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing update failed internally.")
            }
        }
    }
}

impl From<WithdrawProductListingError> for ApiError {
    fn from(error: WithdrawProductListingError) -> Self {
        match error {
            WithdrawProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            WithdrawProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            WithdrawProductListingError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            WithdrawProductListingError::NotFound => ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                .with_detail("ProductListing was not found."),
            WithdrawProductListingError::PartnerAuthorizationTemporarilyUnavailable { .. }
            | WithdrawProductListingError::PersistenceFailed { .. }
            | WithdrawProductListingError::ConcurrencyConflict
            | WithdrawProductListingError::InvalidDeliveryPersisted { .. }
            | WithdrawProductListingError::EventAppenderFailed { .. }
            | WithdrawProductListingError::BeginTransactionFailed(_)
            | WithdrawProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing withdrawal is temporarily unavailable.")
            }
            WithdrawProductListingError::PartnerAuthorizationInternal { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing withdrawal failed internally.")
            }
        }
    }
}

impl From<AuthorizeProductListingRawCaptureError> for ApiError {
    fn from(error: AuthorizeProductListingRawCaptureError) -> Self {
        match error {
            AuthorizeProductListingRawCaptureError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            AuthorizeProductListingRawCaptureError::Forbidden => {
                ApiError::forbidden(FORBIDDEN)
                    .with_detail("Actor is not a partner of this listing source.")
            }
            AuthorizeProductListingRawCaptureError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            AuthorizeProductListingRawCaptureError::PartnerAuthorizationTemporarilyUnavailable {
                ..
            }
            | AuthorizeProductListingRawCaptureError::BeginTransactionFailed { .. }
            | AuthorizeProductListingRawCaptureError::CommitTransactionFailed { .. } => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("WooCommerce webhook authorization is temporarily unavailable.")
            }
            AuthorizeProductListingRawCaptureError::PartnerAuthorizationInternal { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("WooCommerce webhook authorization failed internally.")
            }
        }
    }
}

impl From<WoocommerceWebhookIntakeError> for ApiError {
    fn from(error: WoocommerceWebhookIntakeError) -> Self {
        match error {
            WoocommerceWebhookIntakeError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            WoocommerceWebhookIntakeError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            WoocommerceWebhookIntakeError::MalformedPayload(_)
            | WoocommerceWebhookIntakeError::InvalidSourcePayload(_)
            | WoocommerceWebhookIntakeError::InvalidSourceTimestamp
            | WoocommerceWebhookIntakeError::MissingTitle
            | WoocommerceWebhookIntakeError::MissingUrl => ApiError::bad_request(BAD_BODY_VALUE)
                .with_detail("WooCommerce product payload is invalid."),
            WoocommerceWebhookIntakeError::InvalidProviderReceiptDeliveryId(_) => {
                ApiError::bad_request(BAD_HEADER_VALUE)
                    .with_header_field("x-wc-webhook-delivery-id")
                    .with_detail("WooCommerce delivery ID is invalid.")
            }
            WoocommerceWebhookIntakeError::InvalidProviderReceiptScope(_) => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("WooCommerce webhook validation failed internally.")
            }
            WoocommerceWebhookIntakeError::MissingListingSourceCurrency
            | WoocommerceWebhookIntakeError::MissingListingSourceLanguage => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("WooCommerce listing source configuration is incomplete.")
            }
            WoocommerceWebhookIntakeError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            WoocommerceWebhookIntakeError::WebhookSecretNotConfigured => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("WooCommerce webhook secret is not configured.")
            }
            WoocommerceWebhookIntakeError::InvalidSignature => {
                ApiError::unauthorized(BAD_HEADER_VALUE)
                    .with_header_field("x-wc-webhook-signature")
                    .with_detail("WooCommerce signature is invalid.")
            }
            WoocommerceWebhookIntakeError::ListingSourceRead(error) => match error {
                listing_source_service::ports::ListingSourceReadError::TemporarilyUnavailable {
                    ..
                } => ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("WooCommerce webhook validation is temporarily unavailable."),
                listing_source_service::ports::ListingSourceReadError::InvalidReadModel {
                    ..
                } => ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("WooCommerce webhook validation failed internally."),
            },
            WoocommerceWebhookIntakeError::Authorize(error) => error.into(),
            WoocommerceWebhookIntakeError::Submit(error) => match error {
                ProductListingIngestionSubmissionError::AuthenticationRequired => {
                    ApiError::unauthorized(INVALID_CREDENTIALS)
                        .with_header_field("Authorization")
                        .with_detail("Bearer token is required.")
                }
                ProductListingIngestionSubmissionError::Forbidden => {
                    ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
                }
                ProductListingIngestionSubmissionError::InconsistentInputIndices => {
                    woocommerce_forward_internal_error()
                }
                ProductListingIngestionSubmissionError::PublisherNotStarted { .. } => {
                    woocommerce_forward_unavailable()
                }
            },
            WoocommerceWebhookIntakeError::ForwardTooLarge => ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                PRODUCT_LISTING_INGESTION_PAYLOAD_TOO_LARGE,
            )
            .with_detail("WooCommerce ingestion message exceeds the queue size limit."),
            WoocommerceWebhookIntakeError::ForwardInputRejected => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("WooCommerce product payload is invalid.")
            }
            WoocommerceWebhookIntakeError::ForwardUnconfirmed
            | WoocommerceWebhookIntakeError::ForwardNotAttempted { retryable: true }
            | WoocommerceWebhookIntakeError::ForwardTransportRejected { retryable: true } => {
                woocommerce_forward_unavailable()
            }
            WoocommerceWebhookIntakeError::ForwardNotAttempted { retryable: false }
            | WoocommerceWebhookIntakeError::ForwardTransportRejected { retryable: false }
            | WoocommerceWebhookIntakeError::ForwardConfiguration
            | WoocommerceWebhookIntakeError::InvalidForwardReport
            | WoocommerceWebhookIntakeError::InvalidSubmissionIdentity => {
                woocommerce_forward_internal_error()
            }
        }
    }
}

fn woocommerce_forward_unavailable() -> ApiError {
    ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
        .with_detail("WooCommerce ingestion forwarding is temporarily unavailable.")
}

fn woocommerce_forward_internal_error() -> ApiError {
    ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
        .with_detail("WooCommerce ingestion forwarding failed internally.")
}

impl From<UpsertProductListingError> for ApiError {
    fn from(error: UpsertProductListingError) -> Self {
        match error {
            UpsertProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpsertProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpsertProductListingError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            UpsertProductListingError::ListingWithdrawn => {
                ApiError::conflict(CONFLICT).with_detail("ProductListing has been withdrawn.")
            }
            UpsertProductListingError::ListingTakenDown => {
                ApiError::conflict(PRODUCT_LISTING_TAKEN_DOWN)
                    .with_detail("ProductListing has been taken down.")
            }
            UpsertProductListingError::AuctionNotFound => {
                ApiError::not_found(AUCTION_NOT_FOUND).with_detail("Auction was not found.")
            }
            UpsertProductListingError::AuctionSourceMismatch => ApiError::conflict(CONFLICT)
                .with_detail("Auction belongs to another ListingSource."),
            UpsertProductListingError::InvalidProductListing { .. } => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("ProductListing upsert is invalid.")
            }
            UpsertProductListingError::AuctionReferenceTemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(AUCTION_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Auction reference validation is temporarily unavailable.")
            }
            UpsertProductListingError::PartnerAuthorizationTemporarilyUnavailable { .. }
            | UpsertProductListingError::ProductListingTitleSlugGenerationExhausted
            | UpsertProductListingError::PersistenceFailed { .. }
            | UpsertProductListingError::ConcurrencyConflict
            | UpsertProductListingError::InvalidDeliveryPersisted { .. }
            | UpsertProductListingError::EventAppenderFailed { .. }
            | UpsertProductListingError::BeginTransactionFailed(_)
            | UpsertProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing upsert is temporarily unavailable.")
            }
            UpsertProductListingError::PartnerAuthorizationInternal { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing upsert failed internally.")
            }
        }
    }
}

impl From<GetProductListingError> for ApiError {
    fn from(error: GetProductListingError) -> Self {
        match error {
            GetProductListingError::Shipping(error) => error.into(),
            GetProductListingError::NotFound => ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                .with_detail("ProductListing was not found."),
            GetProductListingError::ProductListingDetailsQueryFailed { .. }
            | GetProductListingError::PricingFxSnapshotMissing
            | GetProductListingError::PricingFxSnapshotUnavailable { .. }
            | GetProductListingError::BeginTransactionFailed(_)
            | GetProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing details are temporarily unavailable.")
            }
            GetProductListingError::ProductListingDetailsReadModelInvalid { .. }
            | GetProductListingError::PricingFxSnapshotInvalid { .. }
            | GetProductListingError::SaleObservationFxSnapshotMismatch { .. }
            | GetProductListingError::ProductListingPriceConversionFailed { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing details failed internally.")
            }
        }
    }
}

impl From<GetProductListingHistoryError> for ApiError {
    fn from(error: GetProductListingHistoryError) -> Self {
        match error {
            GetProductListingHistoryError::NotFound => {
                ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                    .with_detail("ProductListing was not found.")
            }
            GetProductListingHistoryError::QueryFailed { .. }
            | GetProductListingHistoryError::FxSnapshotUnavailable { .. }
            | GetProductListingHistoryError::BeginTransactionFailed(_)
            | GetProductListingHistoryError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing history is temporarily unavailable.")
            }
            GetProductListingHistoryError::InvalidReadModel { .. }
            | GetProductListingHistoryError::PriceConversionFailed(_) => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing history contains invalid event or pricing data.")
            }
        }
    }
}

impl From<GetSimilarProductListingsError> for ApiError {
    fn from(error: GetSimilarProductListingsError) -> Self {
        match error {
            GetSimilarProductListingsError::Shipping(error) => error.into(),
            GetSimilarProductListingsError::NotFound => {
                ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                    .with_detail("ProductListing was not found.")
            }
            GetSimilarProductListingsError::ProductListingEmbeddingQueryFailed { .. }
            | GetSimilarProductListingsError::SimilaritySearchUnavailable { .. }
            | GetSimilarProductListingsError::BeginTransactionFailed(_)
            | GetSimilarProductListingsError::CommitTransactionFailed(_)
            | GetSimilarProductListingsError::PricingFxSnapshotMissing
            | GetSimilarProductListingsError::PricingFxSnapshotUnavailable { .. }
            | GetSimilarProductListingsError::ListingSourceSummaryQueryFailed { .. }
            | GetSimilarProductListingsError::ProductListingUserStateQueryFailed { .. }
            | GetSimilarProductListingsError::ContentAssessmentQueryFailed { .. } => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Similar products are temporarily unavailable.")
            }
            GetSimilarProductListingsError::PricingFxSnapshotInvalid { .. }
            | GetSimilarProductListingsError::ListingSourceSummaryReadModelInvalid { .. }
            | GetSimilarProductListingsError::ListingSourceSummaryMissing { .. }
            | GetSimilarProductListingsError::ProductListingUserStateReadModelInvalid { .. }
            | GetSimilarProductListingsError::ProductListingUserStateMissing
            | GetSimilarProductListingsError::ContentAssessmentStateInvalid { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("Similar product personalization failed internally.")
            }
        }
    }
}

impl From<SearchProductListingsError> for ApiError {
    fn from(error: SearchProductListingsError) -> Self {
        match error {
            SearchProductListingsError::Shipping(error) => error.into(),
            SearchProductListingsError::InvalidCursor => Self::bad_request(
                BAD_QUERY_PARAMETER_VALUE,
            )
            .with_query_field("searchAfter")
            .with_detail(
                "searchAfter contains invalid sort values or an incorrect number of sort values.",
            ),
            SearchProductListingsError::InvalidGeographicQuery => {
                Self::bad_request(BAD_QUERY_PARAMETER_VALUE)
            }
            SearchProductListingsError::ProductListingSearchQueryFailed { .. }
            | SearchProductListingsError::QueryEmbeddingFailed { .. }
            | SearchProductListingsError::FxRateSnapshotMissing
            | SearchProductListingsError::FxRateSnapshotReadFailed { .. }
            | SearchProductListingsError::ListingSourceSummaryQueryFailed { .. }
            | SearchProductListingsError::ProductListingUserStateQueryFailed { .. }
            | SearchProductListingsError::ContentAssessmentQueryFailed { .. } => {
                ApiError::service_unavailable(PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("ProductListing search is temporarily unavailable.")
            }
            SearchProductListingsError::ProductListingSearchReadModelInvalid { .. }
            | SearchProductListingsError::FxRateSnapshotInvalid { .. }
            | SearchProductListingsError::ListingSourceSummaryReadModelInvalid { .. }
            | SearchProductListingsError::ListingSourceSummaryMissing { .. }
            | SearchProductListingsError::ProductListingUserStateReadModelInvalid { .. }
            | SearchProductListingsError::ProductListingUserStateMissing
            | SearchProductListingsError::ContentAssessmentStateInvalid { .. } => {
                ApiError::internal_server_error(PRODUCT_LISTING_INTERNAL_ERROR)
                    .with_detail("ProductListing search failed internally.")
            }
        }
    }
}

impl From<CheckUserAdminError> for ApiError {
    fn from(error: CheckUserAdminError) -> Self {
        match error {
            CheckUserAdminError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CheckUserAdminError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CheckUserAdminError::TemporarilyUnavailable { .. }
            | CheckUserAdminError::BeginTransactionFailed(_)
            | CheckUserAdminError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User details are temporarily unavailable.")
            }
            CheckUserAdminError::InvalidReadModel { .. } | CheckUserAdminError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User details failed internally.")
            }
        }
    }
}

impl From<GetOwnUserError> for ApiError {
    fn from(error: GetOwnUserError) -> Self {
        match error {
            GetOwnUserError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetOwnUserError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetOwnUserError::NotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            error @ (GetOwnUserError::TemporarilyUnavailable { .. }
            | GetOwnUserError::BeginTransactionFailed(_)
            | GetOwnUserError::CommitTransactionFailed(_)) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User details are temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
            error @ (GetOwnUserError::InvalidReadModel { .. }
            | GetOwnUserError::Internal { .. }) => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User details failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<AdminGetUserError> for ApiError {
    fn from(error: AdminGetUserError) -> Self {
        match error {
            AdminGetUserError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            AdminGetUserError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            AdminGetUserError::NotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            AdminGetUserError::TemporarilyUnavailable { .. }
            | AdminGetUserError::BeginTransactionFailed(_)
            | AdminGetUserError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User details are temporarily unavailable.")
            }
            AdminGetUserError::InvalidReadModel { .. } | AdminGetUserError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User details failed internally.")
            }
        }
    }
}

impl From<CreatePartyError> for ApiError {
    fn from(error: CreatePartyError) -> Self {
        match error {
            CreatePartyError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreatePartyError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreatePartyError::SlugConflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Party conflicts with current state.")
            }
            CreatePartyError::TemporarilyUnavailable { .. }
            | CreatePartyError::BeginTransactionFailed(_)
            | CreatePartyError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Party could not be created right now.")
            }
            CreatePartyError::InvalidPersistedState { .. } | CreatePartyError::Internal { .. } => {
                ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                    .with_detail("Party create failed internally.")
            }
        }
    }
}

impl From<DeletePartyError> for ApiError {
    fn from(error: DeletePartyError) -> Self {
        match error {
            DeletePartyError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeletePartyError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeletePartyError::NotFound => {
                ApiError::not_found(PARTY_NOT_FOUND).with_detail("Party was not found.")
            }
            DeletePartyError::DependencyConflict { blocker } => ApiError::conflict(CONFLICT)
                .with_detail(match blocker {
                    party_service::ports::PartyDeletionBlocker::Locations => {
                        "Party has retained locations or location management grants."
                    }
                    party_service::ports::PartyDeletionBlocker::ListingSources => {
                        "Party operates one or more ListingSources."
                    }
                    party_service::ports::PartyDeletionBlocker::Partnership => {
                        "Party has a retained Partnership."
                    }
                }),
            DeletePartyError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Party conflicts with current state.")
            }
            DeletePartyError::TemporarilyUnavailable { .. }
            | DeletePartyError::BeginTransactionFailed(_)
            | DeletePartyError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Party could not be deleted right now.")
            }
            DeletePartyError::InvalidPersistedState { .. } | DeletePartyError::Internal { .. } => {
                ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                    .with_detail("Party deletion failed internally.")
            }
        }
    }
}

impl From<UpdatePartyError> for ApiError {
    fn from(error: UpdatePartyError) -> Self {
        match error {
            UpdatePartyError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdatePartyError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdatePartyError::NotFound => {
                ApiError::not_found(PARTY_NOT_FOUND).with_detail("Party was not found.")
            }
            UpdatePartyError::ConcurrencyConflict | UpdatePartyError::SlugConflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Party conflicts with current state.")
            }
            UpdatePartyError::TemporarilyUnavailable { .. }
            | UpdatePartyError::BeginTransactionFailed(_)
            | UpdatePartyError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Party could not be updated right now.")
            }
            UpdatePartyError::InvalidPersistedState { .. } | UpdatePartyError::Internal { .. } => {
                ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                    .with_detail("Party update failed internally.")
            }
        }
    }
}

impl From<GetPartyError> for ApiError {
    fn from(error: GetPartyError) -> Self {
        match error {
            GetPartyError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetPartyError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetPartyError::NotFound => {
                ApiError::not_found(PARTY_NOT_FOUND).with_detail("Party was not found.")
            }
            GetPartyError::TemporarilyUnavailable { .. }
            | GetPartyError::BeginTransactionFailed(_)
            | GetPartyError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Party details are temporarily unavailable.")
            }
            GetPartyError::InvalidPersistedState { .. } | GetPartyError::Internal { .. } => {
                ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                    .with_detail("Party details failed internally.")
            }
        }
    }
}

impl From<SearchPartiesError> for ApiError {
    fn from(error: SearchPartiesError) -> Self {
        match error {
            SearchPartiesError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            SearchPartiesError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            SearchPartiesError::CursorScopeMismatch => crate::keyset_cursor::foreign_scope(),
            SearchPartiesError::TemporarilyUnavailable { .. }
            | SearchPartiesError::BeginTransactionFailed(_)
            | SearchPartiesError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Party search is temporarily unavailable.")
            }
            SearchPartiesError::InvalidReadModel { .. } | SearchPartiesError::Internal { .. } => {
                ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                    .with_detail("Party search failed internally.")
            }
        }
    }
}

impl From<SearchUsersError> for ApiError {
    fn from(error: SearchUsersError) -> Self {
        match error {
            SearchUsersError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            SearchUsersError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            SearchUsersError::CursorScopeMismatch => crate::keyset_cursor::foreign_scope(),
            SearchUsersError::TemporarilyUnavailable { .. }
            | SearchUsersError::BeginTransactionFailed(_)
            | SearchUsersError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User search is temporarily unavailable.")
            }
            SearchUsersError::InvalidReadModel { .. } | SearchUsersError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User search failed internally.")
            }
        }
    }
}

impl From<UpdateUserProfileError> for ApiError {
    fn from(error: UpdateUserProfileError) -> Self {
        match error {
            UpdateUserProfileError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateUserProfileError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateUserProfileError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            UpdateUserProfileError::ConcurrencyConflict => ApiError::conflict(CONFLICT)
                .with_detail("User update conflicts with current state."),
            error @ UpdateUserProfileError::InvalidUserState { .. } => {
                ApiError::bad_request(BAD_BODY_VALUE)
                    .with_detail("User update is invalid.")
                    .with_cause(Box::new(error))
            }
            error @ (UpdateUserProfileError::TemporarilyUnavailable { .. }
            | UpdateUserProfileError::BeginTransactionFailed(_)
            | UpdateUserProfileError::CommitTransactionFailed(_)) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be updated right now.")
                    .with_cause(Box::new(error))
            }
            error @ (UpdateUserProfileError::InvalidPersistedState { .. }
            | UpdateUserProfileError::Internal { .. }) => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User update failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<ChangeUserRoleError> for ApiError {
    fn from(error: ChangeUserRoleError) -> Self {
        match error {
            ChangeUserRoleError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ChangeUserRoleError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ChangeUserRoleError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            ChangeUserRoleError::LastAdminProtected => ApiError::conflict(CONFLICT)
                .with_detail("At least one active administrator must remain."),
            ChangeUserRoleError::ConcurrencyConflict
            | ChangeUserRoleError::EmailConflict { .. }
            | ChangeUserRoleError::StripeCustomerConflict { .. } => ApiError::conflict(CONFLICT)
                .with_detail("User update conflicts with current state."),
            ChangeUserRoleError::TemporarilyUnavailable { .. }
            | ChangeUserRoleError::BeginTransactionFailed(_)
            | ChangeUserRoleError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be updated right now.")
            }
            ChangeUserRoleError::InvalidPersistedState { .. }
            | ChangeUserRoleError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User update failed internally.")
            }
        }
    }
}

impl From<ChangeUserTierError> for ApiError {
    fn from(error: ChangeUserTierError) -> Self {
        match error {
            ChangeUserTierError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ChangeUserTierError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ChangeUserTierError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            ChangeUserTierError::ConcurrencyConflict
            | ChangeUserTierError::EmailConflict { .. }
            | ChangeUserTierError::StripeCustomerConflict { .. } => ApiError::conflict(CONFLICT)
                .with_detail("User update conflicts with current state."),
            ChangeUserTierError::TemporarilyUnavailable { .. }
            | ChangeUserTierError::TierEntitlementsLockFailed { .. }
            | ChangeUserTierError::TierEntitlementsReconciliationFailed { .. }
            | ChangeUserTierError::BeginTransactionFailed(_)
            | ChangeUserTierError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be updated right now.")
            }
            ChangeUserTierError::InvalidPersistedState { .. }
            | ChangeUserTierError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User update failed internally.")
            }
        }
    }
}

impl From<DeleteUserError> for ApiError {
    fn from(error: DeleteUserError) -> Self {
        match error {
            DeleteUserError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteUserError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteUserError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            DeleteUserError::LastAdminProtected => ApiError::conflict(CONFLICT)
                .with_detail("At least one active administrator must remain."),
            DeleteUserError::ConcurrencyConflict
            | DeleteUserError::EmailConflict { .. }
            | DeleteUserError::StripeCustomerConflict { .. } => ApiError::conflict(CONFLICT)
                .with_detail("User delete conflicts with current state."),
            DeleteUserError::TemporarilyUnavailable { .. }
            | DeleteUserError::BeginTransactionFailed(_)
            | DeleteUserError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be deleted right now.")
            }
            DeleteUserError::InvalidPersistedState { .. } | DeleteUserError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User delete failed internally.")
            }
        }
    }
}

impl From<SuspendUserError> for ApiError {
    fn from(error: SuspendUserError) -> Self {
        match error {
            SuspendUserError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            SuspendUserError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            SuspendUserError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            SuspendUserError::LastAdminProtected => ApiError::conflict(CONFLICT)
                .with_detail("At least one active administrator must remain."),
            SuspendUserError::ConcurrencyConflict
            | SuspendUserError::EmailConflict { .. }
            | SuspendUserError::StripeCustomerConflict { .. } => ApiError::conflict(CONFLICT)
                .with_detail("User suspension conflicts with current state."),
            SuspendUserError::InvalidReason => {
                ApiError::bad_request(BAD_BODY_VALUE).with_detail("Suspension reason is invalid.")
            }
            SuspendUserError::TemporarilyUnavailable { .. }
            | SuspendUserError::BeginTransactionFailed(_)
            | SuspendUserError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be suspended right now.")
            }
            SuspendUserError::InvalidPersistedState { .. } | SuspendUserError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User suspension failed internally.")
            }
        }
    }
}

impl From<RevokeUserSessionsError> for ApiError {
    fn from(error: RevokeUserSessionsError) -> Self {
        match error {
            RevokeUserSessionsError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            RevokeUserSessionsError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            RevokeUserSessionsError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            RevokeUserSessionsError::TemporarilyUnavailable { .. }
            | RevokeUserSessionsError::BeginTransactionFailed(_)
            | RevokeUserSessionsError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User sessions could not be revoked right now.")
            }
            RevokeUserSessionsError::InvalidPersistedState { .. }
            | RevokeUserSessionsError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User session revocation failed internally.")
            }
        }
    }
}

impl From<UnsuspendUserError> for ApiError {
    fn from(error: UnsuspendUserError) -> Self {
        match error {
            UnsuspendUserError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UnsuspendUserError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UnsuspendUserError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            UnsuspendUserError::ConcurrencyConflict
            | UnsuspendUserError::EmailConflict { .. }
            | UnsuspendUserError::StripeCustomerConflict { .. } => ApiError::conflict(CONFLICT)
                .with_detail("User reactivation conflicts with current state."),
            UnsuspendUserError::TemporarilyUnavailable { .. }
            | UnsuspendUserError::BeginTransactionFailed(_)
            | UnsuspendUserError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be reactivated right now.")
            }
            UnsuspendUserError::InvalidPersistedState { .. }
            | UnsuspendUserError::Internal { .. } => {
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User reactivation failed internally.")
            }
        }
    }
}

impl From<CreateAccessTokenError> for ApiError {
    fn from(error: CreateAccessTokenError) -> Self {
        match error {
            CreateAccessTokenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateAccessTokenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateAccessTokenError::DelegatedIssuanceForbidden => ApiError::forbidden(FORBIDDEN)
                .with_detail(
                    "Aura Historia access tokens cannot create access tokens; use a Cognito access JWT.",
                ),
            CreateAccessTokenError::Conflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Access token already exists.")
            }
            CreateAccessTokenError::TemporarilyUnavailable { .. }
            | CreateAccessTokenError::BeginTransactionFailed(_)
            | CreateAccessTokenError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            CreateAccessTokenError::InvalidPersistedState { .. }
            | CreateAccessTokenError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<ListAccessTokensError> for ApiError {
    fn from(error: ListAccessTokensError) -> Self {
        match error {
            ListAccessTokensError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListAccessTokensError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListAccessTokensError::Conflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Access token conflict.")
            }
            ListAccessTokensError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            ListAccessTokensError::InvalidPersistedState { .. }
            | ListAccessTokensError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<ListAdminAccessTokensError> for ApiError {
    fn from(error: ListAdminAccessTokensError) -> Self {
        match error {
            ListAdminAccessTokensError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListAdminAccessTokensError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListAdminAccessTokensError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            ListAdminAccessTokensError::TemporarilyUnavailable { .. }
            | ListAdminAccessTokensError::BeginTransactionFailed(_)
            | ListAdminAccessTokensError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            ListAdminAccessTokensError::InvalidPersistedState { .. }
            | ListAdminAccessTokensError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<GetAccessTokenError> for ApiError {
    fn from(error: GetAccessTokenError) -> Self {
        match error {
            GetAccessTokenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetAccessTokenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetAccessTokenError::NotFound => ApiError::not_found(ACCESS_TOKEN_NOT_FOUND)
                .with_detail("Access token was not found."),
            GetAccessTokenError::Conflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Access token conflict.")
            }
            GetAccessTokenError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            GetAccessTokenError::InvalidPersistedState { .. }
            | GetAccessTokenError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<UpdateAccessTokenError> for ApiError {
    fn from(error: UpdateAccessTokenError) -> Self {
        match error {
            UpdateAccessTokenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateAccessTokenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateAccessTokenError::DelegatedAuthorityExpansionForbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail(
                    "Aura Historia access tokens cannot add scopes to an access token or extend or remove its expiry.",
                )
            }
            UpdateAccessTokenError::PublicClientAuthorityExpansionForbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail(
                    "Access tokens of agent clients that sign in with a metadata document cannot gain scopes or extend or remove their expiry.",
                )
            }
            UpdateAccessTokenError::AccessTokenNotFound => {
                ApiError::not_found(ACCESS_TOKEN_NOT_FOUND)
                    .with_detail("Access token was not found.")
            }
            UpdateAccessTokenError::NameRequired => {
                ApiError::bad_request(BAD_BODY_VALUE).with_detail("Access token name is required.")
            }
            UpdateAccessTokenError::Conflict { .. }
            | UpdateAccessTokenError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Access token conflict.")
            }
            UpdateAccessTokenError::TemporarilyUnavailable { .. }
            | UpdateAccessTokenError::BeginTransactionFailed(_)
            | UpdateAccessTokenError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            UpdateAccessTokenError::InvalidPersistedState { .. }
            | UpdateAccessTokenError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<DeleteAccessTokensError> for ApiError {
    fn from(error: DeleteAccessTokensError) -> Self {
        match error {
            DeleteAccessTokensError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteAccessTokensError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteAccessTokensError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            DeleteAccessTokensError::TemporarilyUnavailable { .. }
            | DeleteAccessTokensError::BeginTransactionFailed(_)
            | DeleteAccessTokensError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            DeleteAccessTokensError::InvalidPersistedState { .. }
            | DeleteAccessTokensError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}
impl From<DeleteAccessTokenError> for ApiError {
    fn from(error: DeleteAccessTokenError) -> Self {
        match error {
            DeleteAccessTokenError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DeleteAccessTokenError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DeleteAccessTokenError::Conflict { .. } => {
                ApiError::conflict(CONFLICT).with_detail("Access token conflict.")
            }
            DeleteAccessTokenError::TemporarilyUnavailable { .. }
            | DeleteAccessTokenError::BeginTransactionFailed(_)
            | DeleteAccessTokenError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(ACCESS_TOKEN_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Access token store is temporarily unavailable.")
            }
            DeleteAccessTokenError::InvalidPersistedState { .. }
            | DeleteAccessTokenError::Internal { .. } => {
                ApiError::internal_server_error(ACCESS_TOKEN_INTERNAL_ERROR)
                    .with_detail("Access token operation failed internally.")
            }
        }
    }
}

impl From<ListWatchlistError> for ApiError {
    fn from(error: ListWatchlistError) -> Self {
        match error {
            ListWatchlistError::Shipping(error) => error.into(),
            ListWatchlistError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListWatchlistError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListWatchlistError::TemporarilyUnavailable { .. }
            | ListWatchlistError::CurrentPricingFxSnapshotMissing
            | ListWatchlistError::SalePricingFxSnapshotMissing { .. }
            | ListWatchlistError::PricingFxSnapshotUnavailable { .. }
            | ListWatchlistError::BeginTransactionFailed(_)
            | ListWatchlistError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(WATCHLIST_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Watchlist is temporarily unavailable.")
            }
            ListWatchlistError::InvalidPersistedState { .. }
            | ListWatchlistError::PricingFxSnapshotInvalid { .. }
            | ListWatchlistError::SaleFxSnapshotMismatch { .. }
            | ListWatchlistError::ProductListingPriceConversionFailed { .. } => {
                ApiError::internal_server_error(WATCHLIST_INTERNAL_ERROR)
                    .with_detail("Watchlist failed internally.")
            }
        }
    }
}
impl From<WatchProductListingError> for ApiError {
    fn from(error: WatchProductListingError) -> Self {
        match error {
            WatchProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            WatchProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            WatchProductListingError::AlreadyExists => {
                ApiError::conflict(CONFLICT).with_detail("Watchlist entry already exists.")
            }
            WatchProductListingError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            WatchProductListingError::ProductListingNotFound => {
                ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                    .with_detail("ProductListing was not found.")
            }
            WatchProductListingError::ProductListingUnavailable => {
                ApiError::conflict(PRODUCT_LISTING_UNAVAILABLE)
                    .with_detail("ProductListing is unavailable.")
            }
            WatchProductListingError::WatchlistQuotaExceeded {
                active_count,
                quota,
            } => ApiError::unprocessable_content(WATCHLIST_QUOTA_EXCEEDED).with_detail(format!(
                "Exceeded the maximum amount of watchlist entries. There are already {active_count}/{quota} active watchlist entries occupied."
            )),
            WatchProductListingError::TemporarilyUnavailable { .. }
            | WatchProductListingError::UserTierEntitlementsLockFailed { .. }
            | WatchProductListingError::WatchlistQuotaReadFailed { .. }
            | WatchProductListingError::BeginTransactionFailed(_)
            | WatchProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(WATCHLIST_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Watchlist is temporarily unavailable.")
            }
            WatchProductListingError::InvalidPersistedState => {
                ApiError::internal_server_error(WATCHLIST_INTERNAL_ERROR)
                    .with_detail("Watchlist failed internally.")
            }
        }
    }
}
impl From<UpdateWatchlistProductListingError> for ApiError {
    fn from(error: UpdateWatchlistProductListingError) -> Self {
        match error {
            UpdateWatchlistProductListingError::Presentation(error) => ApiError::from(error),
            UpdateWatchlistProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UpdateWatchlistProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UpdateWatchlistProductListingError::NotFound => ApiError::not_found(WATCHLIST_ENTRY_NOT_FOUND)
                .with_detail("Watchlist entry was not found."),
            UpdateWatchlistProductListingError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Watchlist entry was changed concurrently.")
            }
            UpdateWatchlistProductListingError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            UpdateWatchlistProductListingError::ProductListingNotFound => {
                ApiError::not_found(PRODUCT_LISTING_NOT_FOUND)
                    .with_detail("ProductListing was not found.")
            }
            UpdateWatchlistProductListingError::ProductListingUnavailable => {
                ApiError::conflict(PRODUCT_LISTING_UNAVAILABLE)
                    .with_detail("ProductListing is unavailable.")
            }
            UpdateWatchlistProductListingError::WatchlistQuotaExceeded {
                active_count,
                quota,
            } => ApiError::unprocessable_content(WATCHLIST_QUOTA_EXCEEDED).with_detail(format!(
                "Exceeded the maximum amount of watchlist entries. There are already {active_count}/{quota} active watchlist entries occupied."
            )),
            UpdateWatchlistProductListingError::TemporarilyUnavailable { .. }
            | UpdateWatchlistProductListingError::UserTierEntitlementsLockFailed { .. }
            | UpdateWatchlistProductListingError::WatchlistQuotaReadFailed { .. }
            | UpdateWatchlistProductListingError::BeginTransactionFailed(_)
            | UpdateWatchlistProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(WATCHLIST_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Watchlist is temporarily unavailable.")
            }
            UpdateWatchlistProductListingError::InvalidPersistedState => {
                ApiError::internal_server_error(WATCHLIST_INTERNAL_ERROR)
                    .with_detail("Watchlist failed internally.")
            }
        }
    }
}
impl From<UnwatchProductListingError> for ApiError {
    fn from(error: UnwatchProductListingError) -> Self {
        match error {
            UnwatchProductListingError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            UnwatchProductListingError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            UnwatchProductListingError::NotFound => ApiError::not_found(WATCHLIST_ENTRY_NOT_FOUND)
                .with_detail("Watchlist entry was not found."),
            UnwatchProductListingError::ConcurrencyConflict => ApiError::conflict(CONFLICT)
                .with_detail("Watchlist entry was changed concurrently."),
            UnwatchProductListingError::TemporarilyUnavailable { .. }
            | UnwatchProductListingError::BeginTransactionFailed(_)
            | UnwatchProductListingError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(WATCHLIST_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Watchlist is temporarily unavailable.")
            }
            UnwatchProductListingError::InvalidPersistedState => {
                ApiError::internal_server_error(WATCHLIST_INTERNAL_ERROR)
                    .with_detail("Watchlist failed internally.")
            }
        }
    }
}

fn partnership_application_internal_error() -> ApiError {
    ApiError::internal_server_error(PARTNERSHIP_APPLICATION_INTERNAL_ERROR)
        .with_detail("Partnership application failed internally.")
}

fn partnership_application_temporarily_unavailable() -> ApiError {
    ApiError::service_unavailable(PARTNERSHIP_APPLICATION_TEMPORARILY_UNAVAILABLE)
        .with_detail("Partnership application is temporarily unavailable.")
}

fn partnership_application_forbidden() -> ApiError {
    ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
}

fn partnership_application_not_found() -> ApiError {
    ApiError::not_found(PARTNERSHIP_APPLICATION_NOT_FOUND)
        .with_detail("Partnership application was not found.")
}

impl From<SubmitPartnershipApplicationError> for ApiError {
    fn from(error: SubmitPartnershipApplicationError) -> Self {
        match error {
            SubmitPartnershipApplicationError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            SubmitPartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            SubmitPartnershipApplicationError::ListingSourceNotFound => {
                ApiError::not_found(PARTNERSHIP_APPLICATION_LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            SubmitPartnershipApplicationError::TemporarilyUnavailable { .. }
            | SubmitPartnershipApplicationError::BeginTransactionFailed(_)
            | SubmitPartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            SubmitPartnershipApplicationError::InvalidPersistedState { .. }
            | SubmitPartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

impl From<SubmitContentNoticeError> for ApiError {
    fn from(error: SubmitContentNoticeError) -> Self {
        match error {
            SubmitContentNoticeError::InvalidNotice(
                ContentNoticeInvariantError::ExplanationRequired { .. },
            ) => ApiError::bad_request(CONTENT_NOTICE_EXPLANATION_REQUIRED)
                .with_body_field("/explanation")
                .with_detail("An explanation is required for this reason category."),
            SubmitContentNoticeError::InvalidNotice(
                ContentNoticeInvariantError::ProviderOptOutRequiresProvider { .. },
            ) => ApiError::bad_request(CONTENT_NOTICE_PROVIDER_OPT_OUT_REQUIRES_PROVIDER)
                .with_body_field("/reasonCategory")
                .with_detail("Only submitter role PROVIDER may choose PROVIDER_OPT_OUT."),
            SubmitContentNoticeError::InvalidNotice(
                ContentNoticeInvariantError::SubmitterNameRequired { .. },
            ) => ApiError::bad_request(CONTENT_NOTICE_CONTACT_REQUIRED)
                .with_body_field("/name")
                .with_detail(
                    "A name is required unless the submitter role is ILLEGAL_CONTENT_REPORTER.",
                ),
            SubmitContentNoticeError::InvalidNotice(
                ContentNoticeInvariantError::SubmitterEmailRequired { .. },
            ) => ApiError::bad_request(CONTENT_NOTICE_CONTACT_REQUIRED)
                .with_body_field("/email")
                .with_detail(
                    "An email address is required unless the submitter role is ILLEGAL_CONTENT_REPORTER.",
                ),
            SubmitContentNoticeError::TargetNotFound => {
                ApiError::not_found(CONTENT_NOTICE_TARGET_NOT_FOUND)
                    .with_detail("The product listing or listing source was not found.")
            }
            SubmitContentNoticeError::RateLimited { retry_after } => ApiError::too_many_requests(
                CONTENT_NOTICE_RATE_LIMITED,
                retry_after.seconds(),
            )
            .with_detail(
                "Too many content notices were submitted from this email address, or anonymously about this target. Try again later.",
            ),
            SubmitContentNoticeError::TemporarilyUnavailable { source }
            | SubmitContentNoticeError::BeginTransactionFailed(source)
            | SubmitContentNoticeError::CommitTransactionFailed(source) => {
                ApiError::service_unavailable(CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("The content notice could not be submitted right now.")
                    .with_cause(source)
            }
            // A new notice always fits its snapshot and is undecided; anything else is a bug.
            error @ (SubmitContentNoticeError::InvalidNotice(
                ContentNoticeInvariantError::TargetSnapshotMismatch
                | ContentNoticeInvariantError::DecisionStateMismatch { .. },
            )
            | SubmitContentNoticeError::InvalidPersistedState { .. }
            | SubmitContentNoticeError::Internal { .. }) => {
                ApiError::internal_server_error(CONTENT_NOTICE_INTERNAL_ERROR)
                    .with_detail("Content notice submission failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<ListOwnPartnershipApplicationsError> for ApiError {
    fn from(error: ListOwnPartnershipApplicationsError) -> Self {
        match error {
            ListOwnPartnershipApplicationsError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListOwnPartnershipApplicationsError::Forbidden => partnership_application_forbidden(),
            ListOwnPartnershipApplicationsError::TemporarilyUnavailable { .. }
            | ListOwnPartnershipApplicationsError::BeginTransactionFailed(_)
            | ListOwnPartnershipApplicationsError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            ListOwnPartnershipApplicationsError::InvalidReadModel { .. }
            | ListOwnPartnershipApplicationsError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

impl From<GetOwnPartnershipApplicationError> for ApiError {
    fn from(error: GetOwnPartnershipApplicationError) -> Self {
        match error {
            GetOwnPartnershipApplicationError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            GetOwnPartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            GetOwnPartnershipApplicationError::NotFound => partnership_application_not_found(),
            GetOwnPartnershipApplicationError::TemporarilyUnavailable { .. }
            | GetOwnPartnershipApplicationError::BeginTransactionFailed(_)
            | GetOwnPartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            GetOwnPartnershipApplicationError::InvalidPersistedState { .. }
            | GetOwnPartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

impl From<WithdrawPartnershipApplicationError> for ApiError {
    fn from(error: WithdrawPartnershipApplicationError) -> Self {
        match error {
            WithdrawPartnershipApplicationError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            WithdrawPartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            WithdrawPartnershipApplicationError::NotFound => partnership_application_not_found(),
            WithdrawPartnershipApplicationError::ApplicationNotWithdrawable
            | WithdrawPartnershipApplicationError::ConcurrencyConflict => ApiError::conflict(
                CONFLICT,
            )
            .with_detail("Partnership application cannot be withdrawn in its current state."),
            WithdrawPartnershipApplicationError::TemporarilyUnavailable { .. }
            | WithdrawPartnershipApplicationError::BeginTransactionFailed(_)
            | WithdrawPartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            WithdrawPartnershipApplicationError::InvalidPersistedState { .. }
            | WithdrawPartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

macro_rules! impl_partnership_application_admin_read_error {
    ($error:ident, $invalid:ident) => {
        impl From<$error> for ApiError {
            fn from(error: $error) -> Self {
                match error {
                    $error::Forbidden => partnership_application_forbidden(),
                    $error::TemporarilyUnavailable { .. }
                    | $error::BeginTransactionFailed(_)
                    | $error::CommitTransactionFailed(_) => {
                        partnership_application_temporarily_unavailable()
                    }
                    $error::$invalid { .. } | $error::Internal { .. } => {
                        partnership_application_internal_error()
                    }
                }
            }
        }
    };
}

impl_partnership_application_admin_read_error!(
    ListAdminPartnershipApplicationsError,
    InvalidReadModel
);

impl From<ListAdminContentNoticesError> for ApiError {
    fn from(error: ListAdminContentNoticesError) -> Self {
        match error {
            ListAdminContentNoticesError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListAdminContentNoticesError::CursorScopeMismatch => {
                crate::keyset_cursor::foreign_scope()
            }
            ListAdminContentNoticesError::TemporarilyUnavailable { source }
            | ListAdminContentNoticesError::BeginTransactionFailed(source)
            | ListAdminContentNoticesError::CommitTransactionFailed(source) => {
                ApiError::service_unavailable(CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Content notices are temporarily unavailable.")
                    .with_cause(source)
            }
            error @ (ListAdminContentNoticesError::InvalidReadModel { .. }
            | ListAdminContentNoticesError::Internal { .. }) => {
                ApiError::internal_server_error(CONTENT_NOTICE_INTERNAL_ERROR)
                    .with_detail("Content notice search failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<GetAdminContentNoticeError> for ApiError {
    fn from(error: GetAdminContentNoticeError) -> Self {
        match error {
            GetAdminContentNoticeError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetAdminContentNoticeError::NotFound => ApiError::not_found(CONTENT_NOTICE_NOT_FOUND)
                .with_detail("Content notice was not found."),
            GetAdminContentNoticeError::TemporarilyUnavailable { source }
            | GetAdminContentNoticeError::BeginTransactionFailed(source)
            | GetAdminContentNoticeError::CommitTransactionFailed(source) => {
                ApiError::service_unavailable(CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Content notices are temporarily unavailable.")
                    .with_cause(source)
            }
            error @ (GetAdminContentNoticeError::InvalidReadModel { .. }
            | GetAdminContentNoticeError::Internal { .. }) => {
                ApiError::internal_server_error(CONTENT_NOTICE_INTERNAL_ERROR)
                    .with_detail("Content notice read failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<DecideContentNoticeError> for ApiError {
    fn from(error: DecideContentNoticeError) -> Self {
        match error {
            DecideContentNoticeError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            DecideContentNoticeError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DecideContentNoticeError::NotFound => ApiError::not_found(CONTENT_NOTICE_NOT_FOUND)
                .with_detail("Content notice was not found."),
            DecideContentNoticeError::AlreadyDecided => {
                ApiError::conflict(CONTENT_NOTICE_ALREADY_DECIDED)
                    .with_detail("Content notice is already decided; a decision is final.")
            }
            DecideContentNoticeError::ConcurrencyConflict => {
                ApiError::conflict(CONTENT_NOTICE_CONCURRENCY_CONFLICT)
                    .with_body_field("/expectedVersion")
                    .with_detail("Content notice changed since it was read.")
            }
            // The caller's version was current; only deciding again can help.
            DecideContentNoticeError::TargetChanged => ApiError::conflict(
                CONTENT_NOTICE_CONCURRENCY_CONFLICT,
            )
            .with_detail("Content notice target changed while it was decided; decide again."),
            DecideContentNoticeError::TemporarilyUnavailable { source }
            | DecideContentNoticeError::BeginTransactionFailed(source)
            | DecideContentNoticeError::CommitTransactionFailed(source) => {
                ApiError::service_unavailable(CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Content notice could not be decided right now.")
                    .with_cause(source)
            }
            error @ (DecideContentNoticeError::InvalidPersistedState { .. }
            | DecideContentNoticeError::Internal { .. }) => {
                ApiError::internal_server_error(CONTENT_NOTICE_INTERNAL_ERROR)
                    .with_detail("Content notice decision failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

impl From<GetAdminPartnershipError> for ApiError {
    fn from(error: GetAdminPartnershipError) -> Self {
        match error {
            GetAdminPartnershipError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GetAdminPartnershipError::NotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            GetAdminPartnershipError::TemporarilyUnavailable { .. }
            | GetAdminPartnershipError::BeginTransactionFailed(_)
            | GetAdminPartnershipError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership details are temporarily unavailable.")
            }
            GetAdminPartnershipError::InvalidReadModel { .. }
            | GetAdminPartnershipError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership details failed internally.")
            }
        }
    }
}

impl From<DissolvePartnershipError> for ApiError {
    fn from(error: DissolvePartnershipError) -> Self {
        match error {
            DissolvePartnershipError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            DissolvePartnershipError::PartnershipNotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            DissolvePartnershipError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Partnership was changed concurrently.")
            }
            DissolvePartnershipError::TemporarilyUnavailable { .. }
            | DissolvePartnershipError::BeginTransactionFailed(_)
            | DissolvePartnershipError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership dissolution is temporarily unavailable.")
            }
            DissolvePartnershipError::InvalidPersistedState { .. }
            | DissolvePartnershipError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership dissolution failed internally.")
            }
        }
    }
}

impl From<GrantPartnershipListingSourceError> for ApiError {
    fn from(error: GrantPartnershipListingSourceError) -> Self {
        match error {
            GrantPartnershipListingSourceError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GrantPartnershipListingSourceError::PartnershipNotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            GrantPartnershipListingSourceError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            GrantPartnershipListingSourceError::PartnershipPartyMismatch => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Partnership and ListingSource belong to different Parties.")
            }
            GrantPartnershipListingSourceError::TemporarilyUnavailable { .. }
            | GrantPartnershipListingSourceError::BeginTransactionFailed(_)
            | GrantPartnershipListingSourceError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership ListingSource grant is temporarily unavailable.")
            }
            GrantPartnershipListingSourceError::InvalidPersistedState { .. }
            | GrantPartnershipListingSourceError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership ListingSource grant failed internally.")
            }
        }
    }
}

impl From<RevokePartnershipListingSourceError> for ApiError {
    fn from(error: RevokePartnershipListingSourceError) -> Self {
        match error {
            RevokePartnershipListingSourceError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            RevokePartnershipListingSourceError::PartnershipNotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            RevokePartnershipListingSourceError::ListingSourceNotFound => {
                ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            RevokePartnershipListingSourceError::TemporarilyUnavailable { .. }
            | RevokePartnershipListingSourceError::BeginTransactionFailed(_)
            | RevokePartnershipListingSourceError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership ListingSource grant is temporarily unavailable.")
            }
            RevokePartnershipListingSourceError::InvalidPersistedState { .. }
            | RevokePartnershipListingSourceError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership ListingSource grant failed internally.")
            }
        }
    }
}

impl From<GrantPartnershipMembershipError> for ApiError {
    fn from(error: GrantPartnershipMembershipError) -> Self {
        match error {
            GrantPartnershipMembershipError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            GrantPartnershipMembershipError::PartnershipNotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            GrantPartnershipMembershipError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            GrantPartnershipMembershipError::TemporarilyUnavailable { .. }
            | GrantPartnershipMembershipError::BeginTransactionFailed(_)
            | GrantPartnershipMembershipError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership membership is temporarily unavailable.")
            }
            GrantPartnershipMembershipError::InvalidPersistedState { .. }
            | GrantPartnershipMembershipError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership membership failed internally.")
            }
        }
    }
}

impl From<RevokePartnershipMembershipError> for ApiError {
    fn from(error: RevokePartnershipMembershipError) -> Self {
        match error {
            RevokePartnershipMembershipError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            RevokePartnershipMembershipError::PartnershipNotFound => {
                ApiError::not_found(PARTNERSHIP_NOT_FOUND).with_detail("Partnership was not found.")
            }
            RevokePartnershipMembershipError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            RevokePartnershipMembershipError::TemporarilyUnavailable { .. }
            | RevokePartnershipMembershipError::BeginTransactionFailed(_)
            | RevokePartnershipMembershipError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnership membership is temporarily unavailable.")
            }
            RevokePartnershipMembershipError::InvalidPersistedState { .. }
            | RevokePartnershipMembershipError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership membership failed internally.")
            }
        }
    }
}

impl From<ListAdminPartnershipsError> for ApiError {
    fn from(error: ListAdminPartnershipsError) -> Self {
        match error {
            ListAdminPartnershipsError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListAdminPartnershipsError::TemporarilyUnavailable { .. }
            | ListAdminPartnershipsError::BeginTransactionFailed(_)
            | ListAdminPartnershipsError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(PARTNERSHIP_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Partnerships are temporarily unavailable.")
            }
            ListAdminPartnershipsError::InvalidReadModel { .. }
            | ListAdminPartnershipsError::Internal { .. } => {
                ApiError::internal_server_error(PARTNERSHIP_INTERNAL_ERROR)
                    .with_detail("Partnership search failed internally.")
            }
        }
    }
}

impl From<GetPartnershipApplicationError> for ApiError {
    fn from(error: GetPartnershipApplicationError) -> Self {
        match error {
            GetPartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            GetPartnershipApplicationError::NotFound => partnership_application_not_found(),
            GetPartnershipApplicationError::TemporarilyUnavailable { .. }
            | GetPartnershipApplicationError::BeginTransactionFailed(_)
            | GetPartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            GetPartnershipApplicationError::InvalidPersistedState { .. }
            | GetPartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

macro_rules! impl_partnership_application_admin_transition_error {
    ($error:ident, $invalid_state:ident) => {
        impl From<$error> for ApiError {
            fn from(error: $error) -> Self {
                match error {
                    $error::Forbidden => partnership_application_forbidden(),
                    $error::NotFound => partnership_application_not_found(),
                    $error::$invalid_state | $error::ConcurrencyConflict => ApiError::conflict(
                        CONFLICT,
                    )
                    .with_detail("Partnership application cannot change in its current state."),
                    $error::TemporarilyUnavailable { .. }
                    | $error::BeginTransactionFailed(_)
                    | $error::CommitTransactionFailed(_) => {
                        partnership_application_temporarily_unavailable()
                    }
                    $error::InvalidPersistedState { .. } | $error::Internal { .. } => {
                        partnership_application_internal_error()
                    }
                }
            }
        }
    };
}

impl_partnership_application_admin_transition_error!(
    MarkPartnershipApplicationInReviewError,
    ApplicationNotReviewable
);

impl From<ApprovePartnershipApplicationError> for ApiError {
    fn from(error: ApprovePartnershipApplicationError) -> Self {
        match error {
            ApprovePartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            ApprovePartnershipApplicationError::NotFound => partnership_application_not_found(),
            ApprovePartnershipApplicationError::ListingSourceNotFound => {
                ApiError::not_found(PARTNERSHIP_APPLICATION_LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            ApprovePartnershipApplicationError::WithdrawnListingSourceExists {
                listing_source_id,
            } => withdrawn_source_exists(listing_source_id),
            ApprovePartnershipApplicationError::ApplicationNotApprovable
            | ApprovePartnershipApplicationError::ConcurrencyConflict
            | ApprovePartnershipApplicationError::SlugConflict { .. } => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Partnership application cannot be approved in its current state.")
            }
            ApprovePartnershipApplicationError::NotificationCreateFailed { .. }
            | ApprovePartnershipApplicationError::TemporarilyUnavailable { .. }
            | ApprovePartnershipApplicationError::BeginTransactionFailed(_)
            | ApprovePartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            ApprovePartnershipApplicationError::InvalidPersistedState { .. }
            | ApprovePartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

impl From<RejectPartnershipApplicationError> for ApiError {
    fn from(error: RejectPartnershipApplicationError) -> Self {
        match error {
            RejectPartnershipApplicationError::Forbidden => partnership_application_forbidden(),
            RejectPartnershipApplicationError::NotFound => partnership_application_not_found(),
            RejectPartnershipApplicationError::ListingSourceNotFound => {
                ApiError::not_found(PARTNERSHIP_APPLICATION_LISTING_SOURCE_NOT_FOUND)
                    .with_detail("Listing source was not found.")
            }
            RejectPartnershipApplicationError::ApplicationNotRejectable
            | RejectPartnershipApplicationError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT)
                    .with_detail("Partnership application cannot be rejected in its current state.")
            }
            RejectPartnershipApplicationError::NotificationCreateFailed { .. }
            | RejectPartnershipApplicationError::TemporarilyUnavailable { .. }
            | RejectPartnershipApplicationError::BeginTransactionFailed(_)
            | RejectPartnershipApplicationError::CommitTransactionFailed(_) => {
                partnership_application_temporarily_unavailable()
            }
            RejectPartnershipApplicationError::InvalidPersistedState { .. }
            | RejectPartnershipApplicationError::Internal { .. } => {
                partnership_application_internal_error()
            }
        }
    }
}

impl From<OAuthServiceError> for ApiError {
    fn from(error: OAuthServiceError) -> Self {
        match error {
            OAuthServiceError::AuthenticatedActorRequired
            | OAuthServiceError::InvalidClientSecret => {
                ApiError::unauthorized(OAUTH_INVALID_CLIENT_SECRET).with_detail(error.to_string())
            }
            OAuthServiceError::Forbidden => ApiError::forbidden(FORBIDDEN),
            OAuthServiceError::DelegatedAuthorizationForbidden => ApiError::forbidden(FORBIDDEN)
                .with_detail(
                    "Aura Historia access tokens cannot approve OAuth authorization requests; use a Cognito access JWT.",
                ),
            OAuthServiceError::DelegatedClientRegistrationForbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail(
                    "Aura Historia access tokens cannot register OAuth clients; use a Cognito access JWT.",
                )
            }
            OAuthServiceError::DelegatedDisconnectForbidden => ApiError::forbidden(FORBIDDEN)
                .with_detail(
                    "Aura Historia access tokens cannot disconnect OAuth clients; use a Cognito access JWT.",
                ),
            OAuthServiceError::ClientNotFound => ApiError::not_found(OAUTH_CLIENT_NOT_FOUND),
            OAuthServiceError::InvalidMetadataDocumentClient { source } => {
                ApiError::bad_request(OAUTH_INVALID_CLIENT)
                    .with_detail(
                        "The client's metadata document is unavailable, invalid or not accepted.",
                    )
                    .with_cause(source)
            }
            OAuthServiceError::ConcurrencyConflict => ApiError::conflict(CONFLICT),
            OAuthServiceError::InvalidRedirectUri => {
                ApiError::bad_request(OAUTH_INVALID_REDIRECT_URI)
            }
            OAuthServiceError::InvalidScope => ApiError::bad_request(OAUTH_INVALID_SCOPE),
            OAuthServiceError::InvalidResource
            | OAuthServiceError::AuthorizationCodeResourceMismatch
            | OAuthServiceError::RefreshTokenResourceMismatch => {
                ApiError::bad_request(OAUTH_INVALID_RESOURCE)
            }
            OAuthServiceError::AuthorizationCodeNotFound
            | OAuthServiceError::ConnectionNotFound
            | OAuthServiceError::RefreshTokenInvalid
            | OAuthServiceError::RefreshTokenExpired
            | OAuthServiceError::RefreshTokenReplaced
            | OAuthServiceError::RefreshTokenReused => {
                ApiError::bad_request(OAUTH_AUTHORIZATION_CODE_NOT_FOUND)
            }
            OAuthServiceError::AuthorizationCodeExpired => {
                ApiError::bad_request(OAUTH_AUTHORIZATION_CODE_EXPIRED)
            }
            OAuthServiceError::AuthorizationCodeClientMismatch
            | OAuthServiceError::AuthorizationCodeRedirectUriMismatch => {
                ApiError::bad_request(OAUTH_AUTHORIZATION_CODE_NOT_FOUND)
            }
            OAuthServiceError::InvalidCodeVerifier => {
                ApiError::bad_request(OAUTH_INVALID_CODE_VERIFIER)
            }
            OAuthServiceError::ThirdPartyExchangeCodeNotFound
            | OAuthServiceError::ThirdPartyExchangeCodeExpired => {
                ApiError::bad_request(OAUTH_THIRD_PARTY_EXCHANGE_CODE_NOT_FOUND)
            }
            OAuthServiceError::InvalidClientMetadata(detail) => {
                ApiError::bad_request(OAUTH_INVALID_CLIENT_METADATA).with_detail(detail)
            }
            OAuthServiceError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(OAUTH_TEMPORARILY_UNAVAILABLE)
            }
            OAuthServiceError::InvalidPersistedState { .. }
            | OAuthServiceError::Internal { .. } => {
                ApiError::internal_server_error(OAUTH_INTERNAL_ERROR)
            }
        }
    }
}

impl From<CreateBillingCheckoutSessionError> for ApiError {
    fn from(error: CreateBillingCheckoutSessionError) -> Self {
        match error {
            CreateBillingCheckoutSessionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateBillingCheckoutSessionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateBillingCheckoutSessionError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            CreateBillingCheckoutSessionError::StripeCustomerAlreadyExists => {
                ApiError::conflict(STRIPE_CUSTOMER_ALREADY_EXISTS)
                    .with_detail("A Stripe customer is already associated with this user.")
            }
            CreateBillingCheckoutSessionError::StripeCustomerAssociationConflict => {
                ApiError::conflict(STRIPE_CUSTOMER_ASSOCIATION_CONFLICT)
                    .with_detail("Stripe customer association conflicts with current user state.")
            }
            CreateBillingCheckoutSessionError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Billing state changed concurrently.")
            }
            CreateBillingCheckoutSessionError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(BILLING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Billing is temporarily unavailable.")
            }
            CreateBillingCheckoutSessionError::ProviderRejected { .. }
            | CreateBillingCheckoutSessionError::ProviderInvalidResponse { .. } => {
                ApiError::internal_server_error(BILLING_PROVIDER_FAILURE)
                    .with_detail("Billing provider could not create a session.")
            }
            CreateBillingCheckoutSessionError::Internal { .. } => {
                ApiError::internal_server_error(BILLING_INTERNAL_ERROR)
                    .with_detail("Billing failed internally.")
            }
        }
    }
}

impl From<CreateBillingPortalSessionError> for ApiError {
    fn from(error: CreateBillingPortalSessionError) -> Self {
        match error {
            CreateBillingPortalSessionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateBillingPortalSessionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateBillingPortalSessionError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            CreateBillingPortalSessionError::StripeCustomerDoesNotExist => {
                ApiError::unprocessable_content(STRIPE_CUSTOMER_DOES_NOT_EXIST)
                    .with_detail("No Stripe customer is associated with this user.")
            }
            CreateBillingPortalSessionError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(BILLING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Billing is temporarily unavailable.")
            }
            CreateBillingPortalSessionError::ProviderRejected { .. }
            | CreateBillingPortalSessionError::ProviderInvalidResponse { .. } => {
                ApiError::internal_server_error(BILLING_PROVIDER_FAILURE)
                    .with_detail("Billing provider could not create a session.")
            }
            CreateBillingPortalSessionError::Internal { .. } => {
                ApiError::internal_server_error(BILLING_INTERNAL_ERROR)
                    .with_detail("Billing failed internally.")
            }
        }
    }
}

impl From<CreateBillingManagementSessionError> for ApiError {
    fn from(error: CreateBillingManagementSessionError) -> Self {
        match error {
            CreateBillingManagementSessionError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CreateBillingManagementSessionError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CreateBillingManagementSessionError::UserNotFound => {
                ApiError::not_found(USER_NOT_FOUND).with_detail("User was not found.")
            }
            CreateBillingManagementSessionError::StripeCustomerDoesNotExist => {
                ApiError::unprocessable_content(STRIPE_CUSTOMER_DOES_NOT_EXIST)
                    .with_detail("No Stripe customer is associated with this user.")
            }
            CreateBillingManagementSessionError::StripeCustomerAssociationConflict => {
                ApiError::conflict(STRIPE_CUSTOMER_ASSOCIATION_CONFLICT)
                    .with_detail("Stripe customer association conflicts with current user state.")
            }
            CreateBillingManagementSessionError::ConcurrencyConflict => {
                ApiError::conflict(CONFLICT).with_detail("Billing state changed concurrently.")
            }
            CreateBillingManagementSessionError::TemporarilyUnavailable { .. } => {
                ApiError::service_unavailable(BILLING_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Billing is temporarily unavailable.")
            }
            CreateBillingManagementSessionError::ProviderRejected { .. }
            | CreateBillingManagementSessionError::ProviderInvalidResponse { .. } => {
                ApiError::internal_server_error(BILLING_PROVIDER_FAILURE)
                    .with_detail("Billing provider could not create a session.")
            }
            CreateBillingManagementSessionError::Internal { .. } => {
                ApiError::internal_server_error(BILLING_INTERNAL_ERROR)
                    .with_detail("Billing failed internally.")
            }
        }
    }
}

/// Marks a response whose bearer credential was missing or invalid, so routes that accept
/// Aura access tokens can add their Bearer challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BearerAuthenticationFailure {
    /// No bearer credential was presented.
    Missing,
    /// The presented bearer credential is malformed, invalid, expired or revoked.
    InvalidToken,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let bearer_authentication_failure = (self.status_code() == StatusCode::UNAUTHORIZED
            && self.error == INVALID_CREDENTIALS)
            .then_some(if self.bearer_credential_rejected {
                BearerAuthenticationFailure::InvalidToken
            } else {
                BearerAuthenticationFailure::Missing
            });
        let retry_after_seconds = self.retry_after_seconds;
        let mut response = (
            self.status_code(),
            [(header::CONTENT_TYPE, "application/problem+json")],
            Json(self),
        )
            .into_response();
        if let Some(failure) = bearer_authentication_failure {
            response.extensions_mut().insert(failure);
        }
        if let Some(seconds) = retry_after_seconds {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds.get()));
        }
        response
    }
}

impl From<party_service::use_cases::queries::list_managed_parties::ListManagedPartiesError>
    for ApiError
{
    fn from(
        error: party_service::use_cases::queries::list_managed_parties::ListManagedPartiesError,
    ) -> Self {
        use party_service::use_cases::queries::list_managed_parties::ListManagedPartiesError as E;
        match error {
            E::AuthenticatedActorRequired => ApiError::unauthorized(INVALID_CREDENTIALS)
                .with_header_field("Authorization")
                .with_detail("Bearer token is required."),
            E::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            E::InvalidPageSize => {
                ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("size")
            }
            E::CursorScopeMismatch => {
                ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("after")
            }
            E::TemporarilyUnavailable { .. } | E::Transaction(_) => {
                ApiError::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Managed Parties are temporarily unavailable.")
            }
            E::InvalidReadModel { .. } => ApiError::internal_server_error(PARTY_INTERNAL_ERROR)
                .with_detail("Managed Parties failed internally."),
        }
    }
}

impl From<party_service::use_cases::party_locations::PartyLocationError> for ApiError {
    fn from(error: party_service::use_cases::party_locations::PartyLocationError) -> Self {
        use party_service::use_cases::party_locations::PartyLocationError as E;
        match error {
            E::AuthenticationRequired => Self::unauthorized(INVALID_CREDENTIALS),
            E::Forbidden => Self::forbidden(FORBIDDEN),
            E::NotFound => Self::not_found(PARTY_NOT_FOUND),
            E::ConcurrencyConflict | E::RevisionExhausted | E::Domain(_) => {
                Self::conflict(CONFLICT)
            }
            E::InvalidInput => Self::bad_request(BAD_BODY_VALUE),
            E::TemporarilyUnavailable { .. } | E::Transaction(_) => {
                Self::service_unavailable(PARTY_TEMPORARILY_UNAVAILABLE)
            }
            E::InvalidPersistedState { .. } | E::Internal { .. } => {
                Self::internal_server_error(PARTY_INTERNAL_ERROR)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_preserve_account_failure_causes_without_changing_public_problems() {
        use application::{error::static_error, transaction::TransactionError};
        use geo_service::resolution::ResolutionError;
        use user_service::address_book::AddressBookError;

        let cause = || static_error("private account storage failure");
        let transaction = || TransactionError::CommitFailed(cause());
        for error in [
            GetOwnUserError::TemporarilyUnavailable { source: cause() },
            GetOwnUserError::BeginTransactionFailed(cause()),
            GetOwnUserError::CommitTransactionFailed(cause()),
        ] {
            assert_account_problem(
                error.into(),
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User details are temporarily unavailable."),
            );
        }
        for error in [
            GetOwnUserError::InvalidReadModel { source: cause() },
            GetOwnUserError::Internal { source: cause() },
        ] {
            assert_account_problem(
                error.into(),
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User details failed internally."),
            );
        }
        for error in [
            UpdateUserProfileError::TemporarilyUnavailable { source: cause() },
            UpdateUserProfileError::BeginTransactionFailed(cause()),
            UpdateUserProfileError::CommitTransactionFailed(cause()),
        ] {
            assert_account_problem(
                error.into(),
                ApiError::service_unavailable(USER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("User could not be updated right now."),
            );
        }
        for error in [
            UpdateUserProfileError::InvalidPersistedState { source: cause() },
            UpdateUserProfileError::Internal { source: cause() },
        ] {
            assert_account_problem(
                error.into(),
                ApiError::internal_server_error(USER_INTERNAL_ERROR)
                    .with_detail("User update failed internally."),
            );
        }
        assert_account_problem(
            UpdateUserProfileError::InvalidUserState { source: cause() }.into(),
            ApiError::bad_request(BAD_BODY_VALUE).with_detail("User update is invalid."),
        );
        for error in [
            AddressBookError::Storage(cause()),
            AddressBookError::Transaction(transaction()),
            AddressBookError::Resolution(ResolutionError::Storage(cause())),
            AddressBookError::Resolution(ResolutionError::Transaction(transaction())),
        ] {
            assert_account_problem(
                error.into(),
                ApiError::service_unavailable(ADDRESS_BOOK_TEMPORARILY_UNAVAILABLE),
            );
        }
        for error in [
            AddressBookError::InvalidState(cause()),
            AddressBookError::Resolution(ResolutionError::InvalidState(cause())),
        ] {
            assert_account_problem(
                error.into(),
                ApiError::internal_server_error(ADDRESS_BOOK_INTERNAL_ERROR),
            );
        }
    }

    #[test]
    fn should_map_preview_failures_to_search_filter_problems_with_their_causes() {
        use application::error::static_error;
        use classifier_model::ClassificationError;

        let cause = || static_error("private preview dependency failure");
        let root_cause = |error: &ApiError| {
            let mut cause: &dyn Error = error.source().expect("technical preview cause");
            while let Some(source) = cause.source() {
                cause = source;
            }
            cause.to_string()
        };
        for error in [
            PreviewSearchFilterMatchesError::ProductListingSearchFailed { source: cause() },
            PreviewSearchFilterMatchesError::Presentation(
                SearchProductListingsError::ContentAssessmentQueryFailed { source: cause() },
            ),
        ] {
            let actual = ApiError::from(error);
            assert_eq!(StatusCode::SERVICE_UNAVAILABLE, actual.status_code());
            assert_eq!(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE, actual.code());
            assert_eq!("private preview dependency failure", root_cause(&actual));
        }
        for error in [
            PreviewSearchFilterMatchesError::ProductListingSourceStateInvalid { source: cause() },
            PreviewSearchFilterMatchesError::Presentation(
                SearchProductListingsError::ListingSourceSummaryReadModelInvalid {
                    source: cause(),
                },
            ),
        ] {
            let actual = ApiError::from(error);
            assert_eq!(StatusCode::INTERNAL_SERVER_ERROR, actual.status_code());
            assert_eq!(SEARCH_FILTER_INTERNAL_ERROR, actual.code());
            assert_eq!("private preview dependency failure", root_cause(&actual));
        }
        let unavailable = ApiError::from(PreviewSearchFilterMatchesError::ClassifierUnavailable {
            source: ClassificationError::RateLimited { retry_after: None },
        });
        assert_eq!(StatusCode::SERVICE_UNAVAILABLE, unavailable.status_code());
        assert_eq!(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE, unavailable.code());
        let misconfigured =
            ApiError::from(PreviewSearchFilterMatchesError::ClassifierMisconfigured {
                source: ClassificationError::Authentication,
            });
        assert_eq!(
            StatusCode::INTERNAL_SERVER_ERROR,
            misconfigured.status_code()
        );
        assert_eq!(SEARCH_FILTER_INTERNAL_ERROR, misconfigured.code());
        let restricted = ApiError::from(
            PreviewSearchFilterMatchesError::SearchFilterFeatureRestricted {
                feature: "shipping",
            },
        );
        assert_eq!(StatusCode::UNPROCESSABLE_ENTITY, restricted.status_code());
        assert_eq!(SEARCH_FILTER_RESTRICTED_FEATURE, restricted.code());
    }

    fn assert_account_problem(actual: ApiError, expected: ApiError) {
        let mut cause = actual.source().expect("technical account cause");
        while let Some(source) = cause.source() {
            cause = source;
        }
        assert_eq!("private account storage failure", cause.to_string());
        assert_eq!(expected.status_code(), actual.status_code());
        assert_eq!(expected.to_string(), actual.to_string());
        assert_eq!(
            serde_json::to_value(expected).unwrap(),
            serde_json::to_value(actual).unwrap()
        );
    }

    #[test]
    fn should_preserve_notification_failure_causes_without_changing_public_problems() {
        use application::error::static_error;
        use notification_service::ports::{
            notification_deleter::NotificationDeleteError,
            notification_list_reader::NotificationListReadError,
            notification_seen_writer::NotificationSeenWriteError,
        };

        let seen = || NotificationSeenWriteError::UpdateFailed {
            source: static_error("private notification storage failure"),
        };
        let delete = || NotificationDeleteError::DeleteFailed {
            source: static_error("private notification storage failure"),
        };
        for error in [
            ApiError::from(ListNotificationsError::ReadFailed(
                NotificationListReadError::ReadFailed {
                    source: static_error("private notification storage failure"),
                },
            )),
            ApiError::from(ListNotificationsError::ReadFailed(
                NotificationListReadError::InvalidReadModel {
                    source: static_error("private notification storage failure"),
                },
            )),
            ApiError::from(UpdateNotificationSeenError::UpdateFailed(seen())),
            ApiError::from(UpdateNotificationsSeenError::UpdateFailed(seen())),
            ApiError::from(UpdateAllNotificationsSeenError::UpdateFailed(seen())),
            ApiError::from(DeleteNotificationError::DeleteFailed(delete())),
            ApiError::from(DeleteNotificationsError::DeleteFailed(delete())),
        ] {
            let mut cause = error.source().expect("technical notification cause");
            while let Some(source) = cause.source() {
                cause = source;
            }
            assert_eq!("private notification storage failure", cause.to_string());
            assert_eq!(StatusCode::SERVICE_UNAVAILABLE, error.status_code());
            assert_eq!(
                json!({
                    "status": 503,
                    "title": "Service Unavailable",
                    "error": NOTIFICATION_TEMPORARILY_UNAVAILABLE.to_string(),
                    "detail": "Notifications are temporarily unavailable."
                }),
                serde_json::to_value(error).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn should_map_woocommerce_forwarding_outcomes_to_bounded_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        for (error, status, code) in [
            (
                WoocommerceWebhookIntakeError::ForwardUnconfirmed,
                StatusCode::SERVICE_UNAVAILABLE,
                PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE,
            ),
            (
                WoocommerceWebhookIntakeError::ForwardNotAttempted { retryable: true },
                StatusCode::SERVICE_UNAVAILABLE,
                PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE,
            ),
            (
                WoocommerceWebhookIntakeError::ForwardTransportRejected { retryable: true },
                StatusCode::SERVICE_UNAVAILABLE,
                PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE,
            ),
            (
                WoocommerceWebhookIntakeError::ForwardTooLarge,
                StatusCode::PAYLOAD_TOO_LARGE,
                PRODUCT_LISTING_INGESTION_PAYLOAD_TOO_LARGE,
            ),
            (
                WoocommerceWebhookIntakeError::ForwardConfiguration,
                StatusCode::INTERNAL_SERVER_ERROR,
                PRODUCT_LISTING_INTERNAL_ERROR,
            ),
            (
                WoocommerceWebhookIntakeError::InvalidForwardReport,
                StatusCode::INTERNAL_SERVER_ERROR,
                PRODUCT_LISTING_INTERNAL_ERROR,
            ),
            (
                WoocommerceWebhookIntakeError::ForwardInputRejected,
                StatusCode::BAD_REQUEST,
                BAD_BODY_VALUE,
            ),
        ] {
            let response = ApiError::from(error).into_response();
            assert_eq!(status, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(code.to_string(), body["error"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_ignored_woocommerce_authorization_denial_to_forbidden()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::from(WoocommerceWebhookIntakeError::Authorize(
            AuthorizeProductListingRawCaptureError::Forbidden,
        ))
        .into_response();

        assert_eq!(StatusCode::FORBIDDEN, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(FORBIDDEN.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_delegated_credential_management_denials_to_forbidden()
    -> Result<(), Box<dyn std::error::Error>> {
        for (response, detail) in [
            (
                ApiError::from(CreateAccessTokenError::DelegatedIssuanceForbidden).into_response(),
                "Aura Historia access tokens cannot create access tokens; use a Cognito access JWT.",
            ),
            (
                ApiError::from(UpdateAccessTokenError::DelegatedAuthorityExpansionForbidden)
                    .into_response(),
                "Aura Historia access tokens cannot add scopes to an access token or extend or remove its expiry.",
            ),
            (
                ApiError::from(OAuthServiceError::DelegatedAuthorizationForbidden).into_response(),
                "Aura Historia access tokens cannot approve OAuth authorization requests; use a Cognito access JWT.",
            ),
            (
                ApiError::from(OAuthServiceError::DelegatedClientRegistrationForbidden)
                    .into_response(),
                "Aura Historia access tokens cannot register OAuth clients; use a Cognito access JWT.",
            ),
        ] {
            assert_eq!(StatusCode::FORBIDDEN, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(FORBIDDEN.to_string(), body["error"]);
            assert_eq!(detail, body["detail"]);
            assert!(body.get("source").is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_temporary_jwks_failure_to_service_unavailable()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::from(AuthError::TemporarilyUnavailable).into_response();

        assert_eq!(StatusCode::SERVICE_UNAVAILABLE, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(AUTH_TEMPORARILY_UNAVAILABLE.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_invalid_product_search_cursor_to_bad_query_parameter_value()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::from(SearchProductListingsError::InvalidCursor).into_response();

        assert_eq!(StatusCode::BAD_REQUEST, response.status());
        assert_eq!(
            "application/problem+json",
            response.headers()[header::CONTENT_TYPE]
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(
            json!({
                "status": 400,
                "title": "Bad Request",
                "error": BAD_QUERY_PARAMETER_VALUE.to_string(),
                "source": {"field": "searchAfter", "type": "QUERY"},
                "detail": "searchAfter contains invalid sort values or an incorrect number of sort values."
            }),
            body
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_map_cross_scope_admin_search_cursors_to_bad_search_after()
    -> Result<(), Box<dyn std::error::Error>> {
        for error in [
            ApiError::from(SearchPartiesError::CursorScopeMismatch),
            ApiError::from(SearchUsersError::CursorScopeMismatch),
            ApiError::from(SearchListingSourcesError::CursorScopeMismatch),
        ] {
            let response = error.into_response();
            assert_eq!(StatusCode::BAD_REQUEST, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(json!(BAD_QUERY_PARAMETER_VALUE.to_string()), body["error"]);
            assert_eq!(
                json!({"field": "searchAfter", "type": "QUERY"}),
                body["source"]
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_hybrid_continuation_embedding_failure_to_service_unavailable()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::from(SearchProductListingsError::QueryEmbeddingFailed {
            source: application::error::box_error(std::io::Error::other("provider unavailable")),
        })
        .into_response();

        assert_eq!(StatusCode::SERVICE_UNAVAILABLE, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(
            json!({
                "status": 503,
                "title": "Service Unavailable",
                "error": PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE.to_string(),
                "detail": "ProductListing search is temporarily unavailable."
            }),
            body
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_keep_product_search_failure_sources_out_of_public_problems()
    -> Result<(), Box<dyn std::error::Error>> {
        for (error, expected) in [
            (
                SearchProductListingsError::ProductListingSearchQueryFailed {
                    source: application::error::static_error("PRIVATE_OPENSEARCH_SENTINEL"),
                },
                json!({
                    "status": 503,
                    "title": "Service Unavailable",
                    "error": PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE.to_string(),
                    "detail": "ProductListing search is temporarily unavailable."
                }),
            ),
            (
                SearchProductListingsError::ProductListingSearchReadModelInvalid {
                    source: application::error::static_error("PRIVATE_OPENSEARCH_SENTINEL"),
                },
                json!({
                    "status": 500,
                    "title": "Internal Server Error",
                    "error": PRODUCT_LISTING_INTERNAL_ERROR.to_string(),
                    "detail": "ProductListing search failed internally."
                }),
            ),
        ] {
            let response = ApiError::from(error).into_response();

            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(expected, body);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_watch_product_listing_lifecycle_errors_to_public_problems()
    -> Result<(), Box<dyn std::error::Error>> {
        for (error, expected_status, expected_code) in [
            (
                WatchProductListingError::ProductListingNotFound,
                StatusCode::NOT_FOUND,
                PRODUCT_LISTING_NOT_FOUND,
            ),
            (
                WatchProductListingError::ProductListingUnavailable,
                StatusCode::CONFLICT,
                PRODUCT_LISTING_UNAVAILABLE,
            ),
        ] {
            let response = ApiError::from(error).into_response();

            assert_eq!(expected_status, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(expected_code.to_string(), body["error"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_update_watchlist_product_listing_lifecycle_errors_to_public_problems()
    -> Result<(), Box<dyn std::error::Error>> {
        for (error, expected_status, expected_code) in [
            (
                UpdateWatchlistProductListingError::ProductListingNotFound,
                StatusCode::NOT_FOUND,
                PRODUCT_LISTING_NOT_FOUND,
            ),
            (
                UpdateWatchlistProductListingError::ProductListingUnavailable,
                StatusCode::CONFLICT,
                PRODUCT_LISTING_UNAVAILABLE,
            ),
        ] {
            let response = ApiError::from(error).into_response();

            assert_eq!(expected_status, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(expected_code.to_string(), body["error"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_watchlist_product_presentation_errors_to_public_problems()
    -> Result<(), Box<dyn std::error::Error>> {
        for (error, expected_status, expected_code) in [
            (
                GetProductListingError::NotFound,
                StatusCode::NOT_FOUND,
                PRODUCT_LISTING_NOT_FOUND,
            ),
            (
                GetProductListingError::PricingFxSnapshotMissing,
                StatusCode::SERVICE_UNAVAILABLE,
                PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE,
            ),
            (
                GetProductListingError::ProductListingDetailsReadModelInvalid {
                    source: application::error::static_error("invalid test read model"),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                PRODUCT_LISTING_INTERNAL_ERROR,
            ),
        ] {
            let response = ApiError::from(UpdateWatchlistProductListingError::Presentation(error))
                .into_response();

            assert_eq!(expected_status, response.status());
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
            assert_eq!(expected_code.to_string(), body["error"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_map_update_watchlist_concurrency_conflict_to_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        let response =
            ApiError::from(UpdateWatchlistProductListingError::ConcurrencyConflict).into_response();

        assert_eq!(StatusCode::CONFLICT, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(CONFLICT.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_unwatch_product_concurrency_conflict_to_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        let response =
            ApiError::from(UnwatchProductListingError::ConcurrencyConflict).into_response();

        assert_eq!(StatusCode::CONFLICT, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(CONFLICT.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_update_party_concurrency_conflict_to_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::from(UpdatePartyError::ConcurrencyConflict).into_response();

        assert_eq!(StatusCode::CONFLICT, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(CONFLICT.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_update_listing_source_concurrency_conflict_to_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        let response =
            ApiError::from(UpdateListingSourceError::ConcurrencyConflict).into_response();

        assert_eq!(StatusCode::CONFLICT, response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(CONFLICT.to_string(), body["error"]);
        Ok(())
    }

    #[tokio::test]
    async fn should_render_invalid_object_id_problem_json_response()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = ApiError::bad_request(INVALID_OBJECT_ID)
            .with_path_field("listingSourceId")
            .with_detail("must be a valid ListingSource ID")
            .into_response();

        assert_eq!(StatusCode::BAD_REQUEST, response.status());
        assert_eq!(
            "application/problem+json",
            response.headers()[header::CONTENT_TYPE]
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body = serde_json::from_slice::<serde_json::Value>(&bytes)?;
        assert_eq!(
            json!({
                "status": 400,
                "title": "Bad Request",
                "error": INVALID_OBJECT_ID.to_string(),
                "source": {"field": "listingSourceId", "type": "PATH"},
                "detail": "must be a valid ListingSource ID"
            }),
            body
        );
        Ok(())
    }
}
