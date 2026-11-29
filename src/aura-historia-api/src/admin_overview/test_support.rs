//! Shared router, authenticator and stand-ins for the admin overview route tests.

use super::{
    get_admin_listing_source_overview, get_admin_overview, get_admin_product_listing_overview,
    get_admin_search_filter_overview, get_admin_user_overview, get_admin_watchlist_overview,
};
use crate::{
    auth::{AuthError, AuthMethod, RequestMetadata, TokenAuthenticator, TransportPrincipal},
    state::{AdminOverviewState, AdminOverviewUseCases},
};
use admin_overview_service::{
    AdminOverviewQueryError, GetAdminListingSourceOverviewUseCase, GetAdminOverviewUseCase,
    GetAdminProductListingOverviewUseCase, GetAdminSearchFilterOverviewUseCase,
    GetAdminUserOverviewUseCase, GetAdminWatchlistOverviewUseCase,
    use_cases::{
        get_admin_listing_source_overview::AdminListingSourceOverview,
        get_admin_overview::AdminOverview,
        get_admin_product_listing_overview::AdminProductListingOverview,
        get_admin_search_filter_overview::AdminSearchFilterOverview,
        get_admin_user_overview::AdminUserOverview,
        get_admin_watchlist_overview::AdminWatchlistOverview,
    },
};
use application::operation_context::OperationContext;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    routing::get as get_route,
};
use std::{collections::BTreeSet, sync::Arc};
use tower::ServiceExt;
use user_core::user_id::UserId;

#[derive(Clone, Copy)]
pub(super) struct FakeAuthenticator {
    pub(super) user_id: UserId,
    pub(super) reject: bool,
}

#[async_trait::async_trait]
impl TokenAuthenticator for FakeAuthenticator {
    async fn authenticate(
        &self,
        _bearer_token: &str,
        _metadata: &RequestMetadata,
    ) -> Result<TransportPrincipal, AuthError> {
        if self.reject {
            Err(AuthError::InvalidCredentials)
        } else {
            Ok(TransportPrincipal::User {
                user_id: self.user_id,
                auth_method: AuthMethod::CognitoJwt,
                capabilities: BTreeSet::new(),
            })
        }
    }
}

/// Shares the router with the overview under test and fails the test when reached.
pub(super) struct Unused;

#[async_trait::async_trait]
impl GetAdminOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the admin overview")
    }
}

#[async_trait::async_trait]
impl GetAdminListingSourceOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminListingSourceOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the listing source overview")
    }
}

#[async_trait::async_trait]
impl GetAdminProductListingOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminProductListingOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the product listing overview")
    }
}

#[async_trait::async_trait]
impl GetAdminUserOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminUserOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the user overview")
    }
}

#[async_trait::async_trait]
impl GetAdminSearchFilterOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminSearchFilterOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the saved-search overview")
    }
}

#[async_trait::async_trait]
impl GetAdminWatchlistOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
    ) -> Result<AdminWatchlistOverview, AdminOverviewQueryError> {
        unreachable!("this test does not read the watchlist overview")
    }
}

/// Use cases that fail the test when reached, for the routes a test does not exercise.
pub(super) fn unused_use_cases() -> AdminOverviewUseCases {
    AdminOverviewUseCases {
        get_overview: Arc::new(Unused),
        get_listing_source_overview: Arc::new(Unused),
        get_product_listing_overview: Arc::new(Unused),
        get_user_overview: Arc::new(Unused),
        get_search_filter_overview: Arc::new(Unused),
        get_watchlist_overview: Arc::new(Unused),
    }
}

/// The admin overview routes over the given use cases, for an authenticated user.
pub(super) fn test_router(use_cases: AdminOverviewUseCases) -> Router {
    router_with_authenticator(
        use_cases,
        FakeAuthenticator {
            user_id: UserId::new(),
            reject: false,
        },
    )
}

pub(super) fn router_with_authenticator(
    use_cases: AdminOverviewUseCases,
    authenticator: FakeAuthenticator,
) -> Router {
    Router::new()
        .route("/v1/admin/overview", get_route(get_admin_overview))
        .route(
            "/v1/admin/listing-sources/overview",
            get_route(get_admin_listing_source_overview),
        )
        .route(
            "/v1/admin/product-listings/overview",
            get_route(get_admin_product_listing_overview),
        )
        .route(
            "/v1/admin/users/overview",
            get_route(get_admin_user_overview),
        )
        .route(
            "/v1/admin/search-filters/overview",
            get_route(get_admin_search_filter_overview),
        )
        .route(
            "/v1/admin/watchlist/overview",
            get_route(get_admin_watchlist_overview),
        )
        .with_state(AdminOverviewState::new(use_cases, Arc::new(authenticator)))
}

/// Sends an authorized GET and returns its status and JSON body; every admin overview
/// response must forbid caching.
pub(super) async fn get(router: Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let response = router
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("authorization", "Bearer valid")
                .body(Body::empty())
                .unwrap_or_else(|error| panic!("failed to build request: {error}")),
        )
        .await
        .unwrap_or_else(|error| panic!("request failed: {error}"));
    assert_eq!(
        Some("no-store"),
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
    );
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap_or_else(|error| panic!("failed to read response: {error}"));
    let body = serde_json::from_slice(&body)
        .unwrap_or_else(|error| panic!("failed to decode response: {error}"));
    (status, body)
}
