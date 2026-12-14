mod listing_sources;
mod product_listings;
mod search_filters;
#[cfg(test)]
mod test_support;
mod users;
mod watchlist;

use crate::{
    auth::protected_context,
    error::{ApiError, BAD_QUERY_PARAMETER_VALUE},
    state::AdminOverviewState,
};
use admin_overview_service::{
    AdminCountDistribution, AdminDailyTrends, AdminHistory, AdminHistoryDays,
    AdminOverviewQueryError, AdminOverviewWithHistory, AdminWindowCounts, ByListingSourceType,
    InvalidAdminHistoryDays,
    use_cases::get_admin_overview::{
        AdminOverview, AdminOverviewActiveListingAvailabilityCounts,
        AdminOverviewContentNoticeStateCounts, AdminOverviewContentNotices,
        AdminOverviewListingSourceMethodAssignmentCounts, AdminOverviewListingSources,
        AdminOverviewPartnershipApplicationStateCounts, AdminOverviewPartnershipApplications,
        AdminOverviewProductListingLifecycleCounts, AdminOverviewProductListings,
        AdminOverviewUserRoleCounts, AdminOverviewUserTierCounts, AdminOverviewUsers,
        AdminOverviewWithTrends,
    },
    use_cases::get_admin_product_listing_overview::AdminProductListingMeasurement,
};
use application::operation_context::OperationContext;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize, Serializer};
use time::{Date, OffsetDateTime};

pub(crate) use listing_sources::get_admin_listing_source_overview;
pub(crate) use product_listings::get_admin_product_listing_overview;
pub(crate) use search_filters::get_admin_search_filter_overview;
pub(crate) use users::get_admin_user_overview;
pub(crate) use watchlist::get_admin_watchlist_overview;

const ADMIN_OVERVIEW_SCHEMA_VERSION: u8 = 1;

/// One value per ListingSource type, as every admin overview breaks values down.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListingSourceTypeData<T> {
    dealer: T,
    auction_house: T,
    marketplace: T,
    auction_platform: T,
}

impl<T, U: Into<T>> From<ByListingSourceType<U>> for ListingSourceTypeData<T> {
    fn from(value: ByListingSourceType<U>) -> Self {
        Self {
            dealer: value.dealer.into(),
            auction_house: value.auction_house.into(),
            marketplace: value.marketplace.into(),
            auction_platform: value.auction_platform.into(),
        }
    }
}

/// Counts per window before the read or a stored calculation, as the admin overviews report them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowCountsData {
    last_24_hours: u64,
    last_7_days: u64,
    last_30_days: u64,
}

impl From<AdminWindowCounts> for WindowCountsData {
    fn from(value: AdminWindowCounts) -> Self {
        Self {
            last_24_hours: value.last_24_hours,
            last_7_days: value.last_7_days,
            last_30_days: value.last_30_days,
        }
    }
}

/// Distribution of a count over the members of a group, as the admin overviews report them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CountDistributionData {
    mean: f64,
    median: f64,
    p90: f64,
    max: u64,
}

impl From<AdminCountDistribution> for CountDistributionData {
    fn from(value: AdminCountDistribution) -> Self {
        Self {
            mean: value.mean,
            median: value.median,
            p90: value.p90,
            max: value.max,
        }
    }
}

/// Whether ProductListing figures counted every listing or a sample, as the admin overviews
/// report it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum AdminProductListingMeasurementData {
    Exact,
    Sample,
}

impl From<AdminProductListingMeasurement> for AdminProductListingMeasurementData {
    fn from(value: AdminProductListingMeasurement) -> Self {
        match value {
            AdminProductListingMeasurement::Exact => Self::Exact,
            AdminProductListingMeasurement::Sample => Self::Sample,
        }
    }
}

/// The `historyDays` query parameter of a drill-down overview.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryQuery {
    #[serde(default)]
    history_days: Option<String>,
}

/// The closed days a drill-down's history covers, [`AdminHistoryDays::DEFAULT`] unless the
/// query asks otherwise.
fn history_days(raw_query: Option<&str>) -> Result<AdminHistoryDays, ApiError> {
    let query: HistoryQuery = crate::wire::from_query_str(raw_query.unwrap_or_default())
        .map_err(|error| bad_query("query", error))?;
    let Some(days) = query.history_days else {
        return Ok(AdminHistoryDays::DEFAULT);
    };
    days.parse::<u16>()
        .ok()
        .and_then(|days| AdminHistoryDays::try_from(days).ok())
        .ok_or_else(|| bad_query("historyDays", InvalidAdminHistoryDays))
}

fn bad_query(field: &'static str, detail: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE)
        .with_query_field(field)
        .with_detail(detail.to_string())
}

/// A drill-down overview's live figures with the `history` of its daily figures.
#[derive(Debug, Serialize)]
struct WithHistoryData<O, H> {
    #[serde(flatten)]
    overview: O,
    history: HistoryData<H>,
}

impl<O, H, OV, HV> From<AdminOverviewWithHistory<OV, HV>> for WithHistoryData<O, H>
where
    O: From<OV>,
    H: From<HV>,
{
    fn from(value: AdminOverviewWithHistory<OV, HV>) -> Self {
        Self {
            overview: value.overview.into(),
            history: value.history.into(),
        }
    }
}

/// The recorded days among the closed UTC days `from` to `to`, oldest first; a day without a
/// record is missing, not zero.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryData<T> {
    #[serde(serialize_with = "calendar_date")]
    from: Date,
    #[serde(serialize_with = "calendar_date")]
    to: Date,
    days: Vec<HistoryDayData<T>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryDayData<T> {
    #[serde(serialize_with = "calendar_date")]
    day: Date,
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    #[serde(flatten)]
    statistics: T,
}

impl<T, U: Into<T>> From<AdminHistory<U>> for HistoryData<T> {
    fn from(value: AdminHistory<U>) -> Self {
        Self {
            from: value.from,
            to: value.to,
            days: value
                .days
                .into_iter()
                .map(|day| HistoryDayData {
                    day: day.day,
                    as_of: day.as_of,
                    statistics: day.statistics.into(),
                })
                .collect(),
        }
    }
}

/// A UTC calendar day as `YYYY-MM-DD`.
fn calendar_date<S: Serializer>(date: &Date, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(date)
}

/// The landing overview with the `trends` of its headline figures.
#[derive(Debug, Serialize)]
struct AdminOverviewWithTrendsData {
    #[serde(flatten)]
    overview: AdminOverviewData,
    trends: HistoryData<AdminDailyTrendsData>,
}

impl From<AdminOverviewWithTrends> for AdminOverviewWithTrendsData {
    fn from(value: AdminOverviewWithTrends) -> Self {
        Self {
            overview: value.overview.into(),
            trends: value.history.into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyTrendsData {
    users: u64,
    signups: u64,
    active_users: u64,
    active_search_filters: u64,
    active_watchlist_entries: u64,
    active_product_listings: u64,
    product_listings_created: u64,
}

impl From<AdminDailyTrends> for AdminDailyTrendsData {
    fn from(value: AdminDailyTrends) -> Self {
        Self {
            users: value.users,
            signups: value.signups,
            active_users: value.active_users,
            active_search_filters: value.active_search_filters,
            active_watchlist_entries: value.active_watchlist_entries,
            active_product_listings: value.active_product_listings,
            product_listings_created: value.product_listings_created,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewData {
    schema_version: u8,
    users: AdminOverviewUsersData,
    search_filters: AdminOverviewSearchFiltersData,
    watchlist: AdminOverviewWatchlistData,
    partnership_applications: AdminOverviewPartnershipApplicationsData,
    content_notices: AdminOverviewContentNoticesData,
    parties: AdminOverviewCountData,
    listing_sources: AdminOverviewListingSourcesData,
    partnerships: AdminOverviewCountData,
    product_listings: AdminOverviewProductListingsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewCountData {
    total: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewUsersData {
    total: u64,
    by_tier: AdminOverviewUserTierCountsData,
    by_role: AdminOverviewUserRoleCountsData,
    with_marketing_consent: u64,
    signups_last_7_days: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewSearchFiltersData {
    active: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewWatchlistData {
    active_entries: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewUserTierCountsData {
    free: u64,
    pro: u64,
    ultimate: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewUserRoleCountsData {
    user: u64,
    admin: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewPartnershipApplicationsData {
    total: u64,
    by_state: AdminOverviewPartnershipApplicationStateCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewPartnershipApplicationStateCountsData {
    submitted: u64,
    in_review: u64,
    approved: u64,
    rejected: u64,
    withdrawn: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewContentNoticesData {
    total: u64,
    by_state: AdminOverviewContentNoticeStateCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewContentNoticeStateCountsData {
    submitted: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewListingSourcesData {
    total: u64,
    without_ingestion_method: u64,
    method_assignments: AdminOverviewListingSourceMethodAssignmentCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewListingSourceMethodAssignmentCountsData {
    web_crawl: u64,
    shopify: u64,
    woocommerce: u64,
    partner_api: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewProductListingsData {
    total: u64,
    by_lifecycle: AdminOverviewProductListingLifecycleCountsData,
    active_availability: AdminOverviewActiveListingAvailabilityCountsData,
    active_without_availability: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewProductListingLifecycleCountsData {
    active: u64,
    withdrawn: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminOverviewActiveListingAvailabilityCountsData {
    available: u64,
    in_stock: u64,
    limited_availability: u64,
    back_order: u64,
    made_to_order: u64,
    pre_order: u64,
    pre_sale: u64,
    unavailable: u64,
    reserved: u64,
    out_of_stock: u64,
    sold_out: u64,
}

impl From<AdminOverview> for AdminOverviewData {
    fn from(value: AdminOverview) -> Self {
        Self {
            schema_version: ADMIN_OVERVIEW_SCHEMA_VERSION,
            users: value.users.into(),
            search_filters: AdminOverviewSearchFiltersData {
                active: value.search_filters.active,
            },
            watchlist: AdminOverviewWatchlistData {
                active_entries: value.watchlist.active_entries,
            },
            partnership_applications: value.partnership_applications.into(),
            content_notices: value.content_notices.into(),
            parties: AdminOverviewCountData {
                total: value.parties_total,
            },
            listing_sources: value.listing_sources.into(),
            partnerships: AdminOverviewCountData {
                total: value.partnerships_total,
            },
            product_listings: value.product_listings.into(),
        }
    }
}

impl From<AdminOverviewUsers> for AdminOverviewUsersData {
    fn from(value: AdminOverviewUsers) -> Self {
        Self {
            total: value.total,
            by_tier: value.by_tier.into(),
            by_role: value.by_role.into(),
            with_marketing_consent: value.with_marketing_consent,
            signups_last_7_days: value.signups_last_7_days,
        }
    }
}

impl From<AdminOverviewUserTierCounts> for AdminOverviewUserTierCountsData {
    fn from(value: AdminOverviewUserTierCounts) -> Self {
        Self {
            free: value.free,
            pro: value.pro,
            ultimate: value.ultimate,
        }
    }
}

impl From<AdminOverviewUserRoleCounts> for AdminOverviewUserRoleCountsData {
    fn from(value: AdminOverviewUserRoleCounts) -> Self {
        Self {
            user: value.user,
            admin: value.admin,
        }
    }
}

impl From<AdminOverviewPartnershipApplications> for AdminOverviewPartnershipApplicationsData {
    fn from(value: AdminOverviewPartnershipApplications) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
        }
    }
}

impl From<AdminOverviewPartnershipApplicationStateCounts>
    for AdminOverviewPartnershipApplicationStateCountsData
{
    fn from(value: AdminOverviewPartnershipApplicationStateCounts) -> Self {
        Self {
            submitted: value.submitted,
            in_review: value.in_review,
            approved: value.approved,
            rejected: value.rejected,
            withdrawn: value.withdrawn,
        }
    }
}

impl From<AdminOverviewContentNotices> for AdminOverviewContentNoticesData {
    fn from(value: AdminOverviewContentNotices) -> Self {
        Self {
            total: value.total,
            by_state: value.by_state.into(),
        }
    }
}

impl From<AdminOverviewContentNoticeStateCounts> for AdminOverviewContentNoticeStateCountsData {
    fn from(value: AdminOverviewContentNoticeStateCounts) -> Self {
        Self {
            submitted: value.submitted,
        }
    }
}

impl From<AdminOverviewListingSources> for AdminOverviewListingSourcesData {
    fn from(value: AdminOverviewListingSources) -> Self {
        Self {
            total: value.total,
            without_ingestion_method: value.without_ingestion_method,
            method_assignments: value.method_assignments.into(),
        }
    }
}

impl From<AdminOverviewListingSourceMethodAssignmentCounts>
    for AdminOverviewListingSourceMethodAssignmentCountsData
{
    fn from(value: AdminOverviewListingSourceMethodAssignmentCounts) -> Self {
        Self {
            web_crawl: value.web_crawl,
            shopify: value.shopify,
            woocommerce: value.woocommerce,
            partner_api: value.partner_api,
        }
    }
}

impl From<AdminOverviewProductListings> for AdminOverviewProductListingsData {
    fn from(value: AdminOverviewProductListings) -> Self {
        Self {
            total: value.total,
            by_lifecycle: value.by_lifecycle.into(),
            active_availability: value.active_availability.into(),
            active_without_availability: value.active_without_availability,
        }
    }
}

impl From<AdminOverviewProductListingLifecycleCounts>
    for AdminOverviewProductListingLifecycleCountsData
{
    fn from(value: AdminOverviewProductListingLifecycleCounts) -> Self {
        Self {
            active: value.active,
            withdrawn: value.withdrawn,
        }
    }
}

impl From<AdminOverviewActiveListingAvailabilityCounts>
    for AdminOverviewActiveListingAvailabilityCountsData
{
    fn from(value: AdminOverviewActiveListingAvailabilityCounts) -> Self {
        Self {
            available: value.available,
            in_stock: value.in_stock,
            limited_availability: value.limited_availability,
            back_order: value.back_order,
            made_to_order: value.made_to_order,
            pre_order: value.pre_order,
            pre_sale: value.pre_sale,
            unavailable: value.unavailable,
            reserved: value.reserved,
            out_of_stock: value.out_of_stock,
            sold_out: value.sold_out,
        }
    }
}

pub(crate) async fn get_admin_overview(
    State(state): State<AdminOverviewState>,
    headers: HeaderMap,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return *response,
    };
    respond::<AdminOverviewWithTrendsData, _>(state.use_cases.get_overview.execute(&context).await)
}

/// The history days a drill-down request asks for, or the no-store response that rejects them.
fn requested_history_days(raw_query: Option<&str>) -> Result<AdminHistoryDays, Box<Response>> {
    history_days(raw_query).map_err(|error| Box::new(no_store(error.into_response())))
}

/// The caller's operation context, or the no-store response that rejects its credentials.
async fn authenticate(
    state: &AdminOverviewState,
    headers: &HeaderMap,
) -> Result<OperationContext, Box<Response>> {
    protected_context(state.authenticator.as_ref(), headers)
        .await
        .map(|(context, _)| context)
        .map_err(|response| Box::new(no_store(*response)))
}

/// Every admin overview is private, uncached administrator data.
fn respond<D: Serialize + From<T>, T>(result: Result<T, AdminOverviewQueryError>) -> Response {
    match result {
        Ok(overview) => no_store(Json(D::from(overview)).into_response()),
        Err(error) => no_store(ApiError::from(error).into_response()),
    }
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_overview::test_support::{
        FakeAuthenticator, history, history_json, router_with_authenticator, unused_use_cases,
    };
    use crate::state::AdminOverviewUseCases;
    use application::{
        error::static_error,
        operation_context::{OperationContext, Principal},
    };
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use std::sync::{Arc, Mutex, MutexGuard};
    use tower::ServiceExt;
    use user_core::user_id::UserId;

    type Requests = Arc<Mutex<Vec<OperationContext>>>;
    type Outcome = Arc<Mutex<Option<Result<AdminOverviewWithTrends, AdminOverviewQueryError>>>>;

    #[derive(Clone)]
    struct FakeGetAdminOverviewUseCase {
        requests: Requests,
        outcome: Outcome,
    }

    #[async_trait::async_trait]
    impl admin_overview_service::GetAdminOverviewUseCase for FakeGetAdminOverviewUseCase {
        async fn execute(
            &self,
            context: &OperationContext,
        ) -> Result<AdminOverviewWithTrends, AdminOverviewQueryError> {
            lock(&self.requests).push(context.clone());
            lock(&self.outcome).take().unwrap_or_else(|| {
                Err(AdminOverviewQueryError::ReaderInternal {
                    source: static_error("test outcome was not configured"),
                })
            })
        }
    }

    fn test_router(
        outcome: Result<AdminOverviewWithTrends, AdminOverviewQueryError>,
        requests: Requests,
        reject_auth: bool,
    ) -> Router {
        router_with_authenticator(
            AdminOverviewUseCases {
                get_overview: Arc::new(FakeGetAdminOverviewUseCase {
                    requests,
                    outcome: Arc::new(Mutex::new(Some(outcome))),
                }),
                ..unused_use_cases()
            },
            FakeAuthenticator {
                user_id: UserId::new(),
                reject: reject_auth,
            },
        )
    }

    fn trends() -> AdminDailyTrends {
        AdminDailyTrends {
            users: 3,
            signups: 1,
            active_users: 2,
            active_search_filters: 4,
            active_watchlist_entries: 5,
            active_product_listings: 6,
            product_listings_created: 7,
        }
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        match value.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    async fn json(response: Response) -> serde_json::Value {
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_else(|error| panic!("failed to read response: {error}"));
        serde_json::from_slice(&body)
            .unwrap_or_else(|error| panic!("failed to decode response: {error}"))
    }

    #[tokio::test]
    async fn should_return_versioned_admin_overview_without_store() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let overview = AdminOverview {
            users: AdminOverviewUsers {
                total: 3,
                by_tier: AdminOverviewUserTierCounts {
                    free: 1,
                    pro: 1,
                    ultimate: 1,
                },
                by_role: AdminOverviewUserRoleCounts { user: 2, admin: 1 },
                with_marketing_consent: 2,
                signups_last_7_days: 1,
            },
            watchlist:
                admin_overview_service::use_cases::get_admin_overview::AdminOverviewWatchlist {
                    active_entries: 5,
                },
            content_notices: AdminOverviewContentNotices {
                total: 4,
                by_state: AdminOverviewContentNoticeStateCounts { submitted: 4 },
            },
            parties_total: 2,
            ..Default::default()
        };
        let response = test_router(
            Ok(AdminOverviewWithHistory {
                overview,
                history: history(trends()),
            }),
            Arc::clone(&requests),
            false,
        )
        .oneshot(
            Request::builder()
                .uri("/v1/admin/overview")
                .header("authorization", "Bearer valid")
                .body(Body::empty())
                .unwrap_or_else(|error| panic!("failed to build request: {error}")),
        )
        .await
        .unwrap_or_else(|error| panic!("request failed: {error}"));

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            Some("no-store"),
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok())
        );
        assert_eq!(
            serde_json::json!({
                "schemaVersion": 1,
                "users": {
                    "total": 3,
                    "byTier": { "free": 1, "pro": 1, "ultimate": 1 },
                    "byRole": { "user": 2, "admin": 1 },
                    "withMarketingConsent": 2,
                    "signupsLast7Days": 1
                },
                "searchFilters": { "active": 0 },
                "watchlist": { "activeEntries": 5 },
                "partnershipApplications": {
                    "total": 0,
                    "byState": {
                        "submitted": 0, "inReview": 0, "approved": 0, "rejected": 0,
                        "withdrawn": 0
                    }
                },
                "contentNotices": {
                    "total": 4,
                    "byState": { "submitted": 4 }
                },
                "parties": { "total": 2 },
                "listingSources": {
                    "total": 0,
                    "withoutIngestionMethod": 0,
                    "methodAssignments": {
                        "webCrawl": 0, "shopify": 0, "woocommerce": 0, "partnerApi": 0
                    }
                },
                "partnerships": { "total": 0 },
                "productListings": {
                    "total": 0,
                    "byLifecycle": { "active": 0, "withdrawn": 0 },
                    "activeAvailability": {
                        "available": 0, "inStock": 0, "limitedAvailability": 0,
                        "backOrder": 0, "madeToOrder": 0, "preOrder": 0, "preSale": 0,
                        "unavailable": 0, "reserved": 0, "outOfStock": 0, "soldOut": 0
                    },
                    "activeWithoutAvailability": 0
                },
                "trends": history_json(serde_json::json!({
                    "users": 3,
                    "signups": 1,
                    "activeUsers": 2,
                    "activeSearchFilters": 4,
                    "activeWatchlistEntries": 5,
                    "activeProductListings": 6,
                    "productListingsCreated": 7
                }))
            }),
            json(response).await
        );
        let requests = lock(&requests);
        assert_eq!(1, requests.len());
        assert!(matches!(requests[0].principal, Principal::User(_)));
    }

    #[tokio::test]
    async fn should_map_forbidden_overview_read_without_store() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let response = test_router(Err(AdminOverviewQueryError::Forbidden), requests, false)
            .oneshot(
                Request::builder()
                    .uri("/v1/admin/overview")
                    .header("authorization", "Bearer valid")
                    .body(Body::empty())
                    .unwrap_or_else(|error| panic!("failed to build request: {error}")),
            )
            .await
            .unwrap_or_else(|error| panic!("request failed: {error}"));

        assert_eq!(StatusCode::FORBIDDEN, response.status());
        assert_eq!(
            Some("no-store"),
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok())
        );
        assert_eq!(
            serde_json::json!({
                "status": 403,
                "title": "Forbidden",
                "error": "FORBIDDEN",
                "detail": "Operation is not permitted."
            }),
            json(response).await
        );
    }

    #[tokio::test]
    async fn should_reject_invalid_credentials_without_calling_overview() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let overview = AdminOverviewWithHistory {
            overview: AdminOverview::default(),
            history: history(trends()),
        };
        let response = test_router(Ok(overview), Arc::clone(&requests), true)
            .oneshot(
                Request::builder()
                    .uri("/v1/admin/overview")
                    .header("authorization", "Bearer invalid")
                    .body(Body::empty())
                    .unwrap_or_else(|error| panic!("failed to build request: {error}")),
            )
            .await
            .unwrap_or_else(|error| panic!("request failed: {error}"));

        assert_eq!(StatusCode::UNAUTHORIZED, response.status());
        assert_eq!(0, lock(&requests).len());
    }
}
