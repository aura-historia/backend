use crate::auth::{TransportPrincipal, request_metadata};
use crate::error::{
    ApiError, BAD_QUERY_PARAMETER_VALUE, LISTING_SOURCE_INTERNAL_ERROR,
    LISTING_SOURCE_TEMPORARILY_UNAVAILABLE,
};
use crate::state::ListingSourcesState;
use crate::transport::cache;
use aura_historia_contracts::listing_sources::coverage::PublicListingSourceCoverageData;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};

/// As long as the public search pages that the coverage must agree with.
const PUBLIC_COVERAGE_SHARED_TTL_SECONDS: u32 = 300;

/// Counts every monitored source on each request, so it takes no inputs that could vary the
/// representation: a query string is rejected, and credentials are never evaluated. A request
/// carrying `Authorization` is still answered privately.
pub async fn get_public_listing_source_coverage(
    State(state): State<ListingSourcesState>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    if raw_query.is_some_and(|query| !query.is_empty()) {
        return no_store(
            ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE)
                .with_detail("This endpoint does not accept query parameters.")
                .into_response(),
        );
    }
    let (Some(get_coverage), Some(budget)) = (
        state.get_public_coverage.as_ref(),
        state.public_read_budget.as_ref(),
    ) else {
        return no_store(
            ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                .with_detail("Public listing source coverage is not configured.")
                .into_response(),
        );
    };
    let Some(_permit) = budget.try_acquire() else {
        return overloaded_response();
    };
    let started = std::time::Instant::now();
    let context = TransportPrincipal::Anonymous.operation_context(request_metadata(&headers));

    match tokio::time::timeout(budget.request_timeout(), get_coverage.execute(&context)).await {
        Err(_) => no_store(
            ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                .with_detail("Public listing source coverage timed out.")
                .into_response(),
        ),
        Ok(Err(error)) => no_store(ApiError::from(error).into_response()),
        Ok(Ok(coverage)) => {
            tracing::info!(
                endpoint = "public_listing_source_coverage",
                countries = coverage.by_country().len(),
                elapsed_ms = started.elapsed().as_millis(),
                outcome = "success",
                "completed bounded public ListingSource read"
            );
            cache::anonymous_shared_success(
                Json(PublicListingSourceCoverageData::from(&coverage)).into_response(),
                &headers,
                true,
                PUBLIC_COVERAGE_SHARED_TTL_SECONDS,
            )
        }
    }
}

fn overloaded_response() -> Response {
    let mut response = ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
        .with_detail("Public listing source reads are at capacity.")
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    no_store(response)
}

fn no_store(response: Response) -> Response {
    tracing::info!(
        endpoint = "public_listing_source_coverage",
        status = response.status().as_u16(),
        "completed public ListingSource coverage response"
    );
    cache::private_no_store(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthError, RequestMetadata, TokenAuthenticator};
    use crate::state::PublicListingSourceReadBudget;
    use application::{
        error::static_error,
        operation_context::{OperationContext, Principal},
    };
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
        routing::get,
    };
    use geo::{CountryCode, SubdivisionCode};
    use listing_source_core::ListingSourceType;
    use listing_source_service::use_cases::commands::{
        create_listing_source::{
            CreateListingSourceCommand, CreateListingSourceError, CreateListingSourceResult,
            CreateListingSourceUseCase,
        },
        update_listing_source::{
            UpdateListingSourceCommand, UpdateListingSourceError, UpdateListingSourceResult,
            UpdateListingSourceUseCase,
        },
    };
    use listing_source_service::use_cases::queries::{
        get_listing_source::{
            GetListingSourceError, GetListingSourceRequest, GetListingSourceResult,
            GetListingSourceUseCase,
        },
        get_public_listing_source_by_slug::{
            GetPublicListingSourceBySlugError, GetPublicListingSourceBySlugRequest,
            GetPublicListingSourceBySlugResult, GetPublicListingSourceBySlugUseCase,
        },
        get_public_listing_source_coverage::{
            GetPublicListingSourceCoverageError, GetPublicListingSourceCoverageUseCase,
            PublicListingSourceCoverage, PublicListingSourceCoverageEstimate,
            PublicListingSourceCoverageGroup, PublicListingSourceCoverageLocation,
        },
        search_listing_sources::{
            SearchListingSourcesError, SearchListingSourcesRequest, SearchListingSourcesResult,
            SearchListingSourcesUseCase,
        },
        search_public_listing_sources::{
            SearchPublicListingSourcesError, SearchPublicListingSourcesRequest,
            SearchPublicListingSourcesResult, SearchPublicListingSourcesUseCase,
        },
    };
    use partnership_service::use_cases::queries::list_administered_listing_sources::{
        ListAdministeredListingSourcesError, ListAdministeredListingSourcesRequest,
        ListAdministeredListingSourcesResult, ListAdministeredListingSourcesUseCase,
    };
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::Duration;
    use time::macros::datetime;
    use tower::ServiceExt;

    const PUBLIC_CACHE_CONTROL: &str = "public, max-age=0, s-maxage=300, stale-if-error=0";

    struct Unused;

    #[async_trait::async_trait]
    impl CreateListingSourceUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: CreateListingSourceCommand,
        ) -> Result<CreateListingSourceResult, CreateListingSourceError> {
            Err(CreateListingSourceError::Forbidden)
        }
    }

    #[async_trait::async_trait]
    impl GetListingSourceUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: GetListingSourceRequest,
        ) -> Result<GetListingSourceResult, GetListingSourceError> {
            Err(GetListingSourceError::Forbidden)
        }
    }

    #[async_trait::async_trait]
    impl UpdateListingSourceUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: UpdateListingSourceCommand,
        ) -> Result<UpdateListingSourceResult, UpdateListingSourceError> {
            Err(UpdateListingSourceError::Forbidden)
        }
    }

    #[async_trait::async_trait]
    impl ListAdministeredListingSourcesUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: ListAdministeredListingSourcesRequest,
        ) -> Result<ListAdministeredListingSourcesResult, ListAdministeredListingSourcesError>
        {
            Err(ListAdministeredListingSourcesError::Forbidden)
        }
    }

    #[async_trait::async_trait]
    impl SearchListingSourcesUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: SearchListingSourcesRequest,
        ) -> Result<SearchListingSourcesResult, SearchListingSourcesError> {
            Err(SearchListingSourcesError::Forbidden)
        }
    }

    #[async_trait::async_trait]
    impl SearchPublicListingSourcesUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: SearchPublicListingSourcesRequest,
        ) -> Result<SearchPublicListingSourcesResult, SearchPublicListingSourcesError> {
            Err(SearchPublicListingSourcesError::Internal {
                source: static_error("unused"),
            })
        }
    }

    #[async_trait::async_trait]
    impl GetPublicListingSourceBySlugUseCase for Unused {
        async fn execute(
            &self,
            _: &OperationContext,
            _: GetPublicListingSourceBySlugRequest,
        ) -> Result<GetPublicListingSourceBySlugResult, GetPublicListingSourceBySlugError> {
            Err(GetPublicListingSourceBySlugError::NotFound)
        }
    }

    /// Fails every authentication, so a test notices if credentials were ever evaluated.
    #[async_trait::async_trait]
    impl TokenAuthenticator for Unused {
        async fn authenticate(
            &self,
            _: &str,
            _: &RequestMetadata,
        ) -> Result<TransportPrincipal, AuthError> {
            Err(AuthError::InvalidCredentials)
        }
    }

    type Requests = Arc<Mutex<Vec<OperationContext>>>;

    #[derive(Clone, Copy)]
    enum Outcome {
        Coverage,
        Unavailable,
        InvalidReadModel,
        Slow,
    }

    struct FakeCoverage {
        requests: Requests,
        outcome: Outcome,
    }

    #[async_trait::async_trait]
    impl GetPublicListingSourceCoverageUseCase for FakeCoverage {
        async fn execute(
            &self,
            context: &OperationContext,
        ) -> Result<PublicListingSourceCoverage, GetPublicListingSourceCoverageError> {
            lock(&self.requests).push(context.clone());
            match self.outcome {
                Outcome::Coverage => Ok(coverage()),
                Outcome::Unavailable => Err(
                    GetPublicListingSourceCoverageError::TemporarilyUnavailable {
                        source: static_error("reader unavailable"),
                    },
                ),
                Outcome::InvalidReadModel => {
                    Err(GetPublicListingSourceCoverageError::InvalidReadModel {
                        source: static_error("invalid read model"),
                    })
                }
                Outcome::Slow => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(coverage())
                }
            }
        }
    }

    fn coverage() -> PublicListingSourceCoverage {
        let bavaria = SubdivisionCode::new("DE-BY")
            .unwrap_or_else(|error| panic!("valid test subdivision: {error}"));
        PublicListingSourceCoverage::tally(
            datetime!(2026-12-08 12:34:56.789 UTC),
            [
                PublicListingSourceCoverageGroup {
                    listing_source_type: ListingSourceType::Dealer,
                    location: PublicListingSourceCoverageLocation::Subdivision(bavaria),
                    sources: 3,
                },
                PublicListingSourceCoverageGroup {
                    listing_source_type: ListingSourceType::AuctionHouse,
                    location: PublicListingSourceCoverageLocation::Country(CountryCode::DEU),
                    sources: 1,
                },
                PublicListingSourceCoverageGroup {
                    listing_source_type: ListingSourceType::Marketplace,
                    location: PublicListingSourceCoverageLocation::Unlocated,
                    sources: 2,
                },
            ],
            [
                estimate(CountryCode::DEU, ListingSourceType::Dealer, 2_000),
                estimate(CountryCode::CHE, ListingSourceType::AuctionHouse, 0),
            ],
        )
    }

    fn estimate(
        country: CountryCode,
        listing_source_type: ListingSourceType,
        value: u64,
    ) -> PublicListingSourceCoverageEstimate {
        PublicListingSourceCoverageEstimate {
            country,
            estimated_eligible: listing_source_core::EstimatedEligibleByType::default().with(
                listing_source_type,
                Some(
                    listing_source_core::EstimatedEligible::new(value)
                        .unwrap_or_else(|error| panic!("valid test estimate: {error}")),
                ),
            ),
            estimated_at: datetime!(2026-12-01 09:00 UTC),
        }
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        match value.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn app(outcome: Outcome, requests: Requests, budget: PublicListingSourceReadBudget) -> Router {
        let state = ListingSourcesState::new(
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Unused),
        )
        .with_public_reads(
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(FakeCoverage { requests, outcome }),
            budget,
        );
        crate::transport::with_transport_middleware(
            Router::new()
                .route(
                    "/v1/listing-sources/coverage",
                    get(get_public_listing_source_coverage),
                )
                .with_state(state),
            crate::transport::REQUEST_TIMEOUT,
        )
    }

    fn budget() -> PublicListingSourceReadBudget {
        PublicListingSourceReadBudget::new(2, Duration::from_millis(500))
    }

    async fn get_coverage(app: Router, uri: &str, authorization: Option<&str>) -> Response {
        let mut request = Request::get(uri);
        if let Some(authorization) = authorization {
            request = request.header(header::AUTHORIZATION, authorization);
        }
        app.oneshot(
            request
                .body(Body::empty())
                .unwrap_or_else(|error| panic!("failed to build request: {error}")),
        )
        .await
        .unwrap_or_else(|error| panic!("request failed: {error}"))
    }

    fn cache_control(response: &Response) -> Option<&str> {
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
    }

    async fn body(response: Response) -> serde_json::Value {
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_else(|error| panic!("failed to read response: {error}"));
        serde_json::from_slice(&body)
            .unwrap_or_else(|error| panic!("failed to decode response: {error}"))
    }

    #[tokio::test]
    async fn should_share_anonymous_coverage_with_every_type_at_every_level() {
        let requests = Requests::default();

        let response = get_coverage(
            app(Outcome::Coverage, Arc::clone(&requests), budget()),
            "/v1/listing-sources/coverage",
            None,
        )
        .await;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(Some(PUBLIC_CACHE_CONTROL), cache_control(&response));
        assert_eq!(
            serde_json::json!({
                "asOf": "2026-12-08T12:34:56.789Z",
                "total": {"dealers": 3, "auctionHouses": 1, "marketplaces": 2, "auctionPlatforms": 0},
                "withoutCountry": {"dealers": 0, "auctionHouses": 0, "marketplaces": 2, "auctionPlatforms": 0},
                "byCountry": [{
                    "country": "CH",
                    "sources": {"dealers": 0, "auctionHouses": 0, "marketplaces": 0, "auctionPlatforms": 0},
                    "withoutSubdivision": {"dealers": 0, "auctionHouses": 0, "marketplaces": 0, "auctionPlatforms": 0},
                    "bySubdivision": [],
                    "estimatedEligible": {"auctionHouses": 0},
                    "estimatedAt": "2026-12-01T09:00:00Z"
                }, {
                    "country": "DE",
                    "sources": {"dealers": 3, "auctionHouses": 1, "marketplaces": 0, "auctionPlatforms": 0},
                    "withoutSubdivision": {"dealers": 0, "auctionHouses": 1, "marketplaces": 0, "auctionPlatforms": 0},
                    "bySubdivision": [{
                        "subdivision": "DE-BY",
                        "sources": {"dealers": 3, "auctionHouses": 0, "marketplaces": 0, "auctionPlatforms": 0}
                    }],
                    "estimatedEligible": {"dealers": 2000},
                    "estimatedAt": "2026-12-01T09:00:00Z"
                }]
            }),
            body(response).await
        );
        let requests = lock(&requests);
        assert_eq!(1, requests.len());
        assert_eq!(Principal::Anonymous, requests[0].principal);
    }

    #[tokio::test]
    async fn should_answer_authorization_bearing_requests_privately_without_evaluating_credentials()
    {
        for authorization in ["Bearer valid-looking-token", "malformed credentials"] {
            let requests = Requests::default();

            let response = get_coverage(
                app(Outcome::Coverage, Arc::clone(&requests), budget()),
                "/v1/listing-sources/coverage",
                Some(authorization),
            )
            .await;

            assert_eq!(StatusCode::OK, response.status());
            assert_eq!(Some("private, no-store"), cache_control(&response));
            assert_eq!(Principal::Anonymous, lock(&requests)[0].principal);
        }
    }

    #[tokio::test]
    async fn should_reject_query_strings_without_counting() {
        for uri in [
            "/v1/listing-sources/coverage?country=DE",
            "/v1/listing-sources/coverage?utm_source=landing",
        ] {
            let requests = Requests::default();

            let response = get_coverage(
                app(Outcome::Coverage, Arc::clone(&requests), budget()),
                uri,
                None,
            )
            .await;

            assert_eq!(StatusCode::BAD_REQUEST, response.status(), "{uri}");
            assert_eq!(Some("private, no-store"), cache_control(&response), "{uri}");
            assert_eq!("BAD_QUERY_PARAMETER_VALUE", body(response).await["error"]);
            assert!(lock(&requests).is_empty(), "{uri}");
        }
    }

    #[tokio::test]
    async fn should_not_cache_coverage_errors() {
        for (outcome, status, error) in [
            (
                Outcome::Unavailable,
                StatusCode::SERVICE_UNAVAILABLE,
                "LISTING_SOURCE_TEMPORARILY_UNAVAILABLE",
            ),
            (
                Outcome::InvalidReadModel,
                StatusCode::INTERNAL_SERVER_ERROR,
                "LISTING_SOURCE_INTERNAL_ERROR",
            ),
            (
                Outcome::Slow,
                StatusCode::SERVICE_UNAVAILABLE,
                "LISTING_SOURCE_TEMPORARILY_UNAVAILABLE",
            ),
        ] {
            let response = get_coverage(
                app(
                    outcome,
                    Requests::default(),
                    PublicListingSourceReadBudget::new(1, Duration::from_millis(50)),
                ),
                "/v1/listing-sources/coverage",
                None,
            )
            .await;

            assert_eq!(status, response.status());
            assert_eq!(Some("private, no-store"), cache_control(&response));
            assert_eq!(error, body(response).await["error"]);
        }
    }

    #[tokio::test]
    async fn should_refuse_coverage_while_public_reads_are_at_capacity() {
        let budget = budget();
        let _held = [budget.try_acquire(), budget.try_acquire()];
        let requests = Requests::default();

        let response = get_coverage(
            app(Outcome::Coverage, Arc::clone(&requests), budget),
            "/v1/listing-sources/coverage",
            None,
        )
        .await;

        assert_eq!(StatusCode::SERVICE_UNAVAILABLE, response.status());
        assert_eq!(
            Some("1"),
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
        );
        assert_eq!(Some("private, no-store"), cache_control(&response));
        assert!(lock(&requests).is_empty());
    }
}
