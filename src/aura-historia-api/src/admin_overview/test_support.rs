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
    AdminHistory, AdminHistoryDay, AdminHistoryDays, AdminOverviewQueryError,
    GetAdminListingSourceOverviewUseCase, GetAdminOverviewUseCase,
    GetAdminProductListingOverviewUseCase, GetAdminSearchFilterOverviewUseCase,
    GetAdminUserOverviewUseCase, GetAdminWatchlistOverviewUseCase,
    use_cases::{
        get_admin_listing_source_overview::AdminListingSourceOverviewWithHistory,
        get_admin_overview::AdminOverviewWithTrends,
        get_admin_product_listing_overview::AdminProductListingOverviewWithHistory,
        get_admin_search_filter_overview::AdminSearchFilterOverviewWithHistory,
        get_admin_user_overview::AdminUserOverviewWithHistory,
        get_admin_watchlist_overview::AdminWatchlistOverviewWithHistory,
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
use time::macros::{date, datetime};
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
    ) -> Result<AdminOverviewWithTrends, AdminOverviewQueryError> {
        unreachable!("this test does not read the admin overview")
    }
}

#[async_trait::async_trait]
impl GetAdminListingSourceOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
        _: AdminHistoryDays,
    ) -> Result<AdminListingSourceOverviewWithHistory, AdminOverviewQueryError> {
        unreachable!("this test does not read the listing source overview")
    }
}

#[async_trait::async_trait]
impl GetAdminProductListingOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
        _: AdminHistoryDays,
    ) -> Result<AdminProductListingOverviewWithHistory, AdminOverviewQueryError> {
        unreachable!("this test does not read the product listing overview")
    }
}

#[async_trait::async_trait]
impl GetAdminUserOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
        _: AdminHistoryDays,
    ) -> Result<AdminUserOverviewWithHistory, AdminOverviewQueryError> {
        unreachable!("this test does not read the user overview")
    }
}

#[async_trait::async_trait]
impl GetAdminSearchFilterOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
        _: AdminHistoryDays,
    ) -> Result<AdminSearchFilterOverviewWithHistory, AdminOverviewQueryError> {
        unreachable!("this test does not read the saved-search overview")
    }
}

#[async_trait::async_trait]
impl GetAdminWatchlistOverviewUseCase for Unused {
    async fn execute(
        &self,
        _: &OperationContext,
        _: AdminHistoryDays,
    ) -> Result<AdminWatchlistOverviewWithHistory, AdminOverviewQueryError> {
        unreachable!("this test does not read the watchlist overview")
    }
}

/// A history of the 30 days up to 2026-12-03 with `statistics` recorded for its last day only.
pub(super) fn history<T>(statistics: T) -> AdminHistory<T> {
    AdminHistory {
        from: date!(2026 - 11 - 04),
        to: date!(2026 - 12 - 03),
        days: vec![AdminHistoryDay {
            day: date!(2026 - 12 - 03),
            as_of: datetime!(2026-12-04 00:00:02 UTC),
            statistics,
        }],
    }
}

/// The JSON of [`history`] whose day reports `statistics`.
pub(super) fn history_json(statistics: serde_json::Value) -> serde_json::Value {
    let mut day = serde_json::json!({ "day": "2026-12-03", "asOf": "2026-12-04T00:00:02Z" });
    if let (Some(day), Some(statistics)) = (day.as_object_mut(), statistics.as_object()) {
        day.extend(statistics.clone());
    }
    serde_json::json!({ "from": "2026-11-04", "to": "2026-12-03", "days": [day] })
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
