use crate::auth::{OptionalAuthExtractor, request_metadata};
use crate::error::{ApiError, BAD_QUERY_PARAMETER_VALUE};
use crate::product_listings::response::product_response;
use crate::state::ProductListingsState;
use crate::wire::parse_path_object_id;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_service::use_cases::{GetProductListingRequest, ProductListingLookup};

use aura_historia_contracts::product_listings::presentation::ProductListingPresentationData as ProductListingDetailsQuery;

pub async fn get_product_by_id(
    State(state): State<ProductListingsState>,
    headers: HeaderMap,
    Path(raw_product_listing_id): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let query: ProductListingDetailsQuery =
        match crate::wire::from_query_str(raw_query.as_deref().unwrap_or_default()) {
            Ok(query) => query,
            Err(error) => {
                return ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE)
                    .with_detail(error.to_string())
                    .into_response();
            }
        };
    let metadata = request_metadata(&headers);
    let principal = match OptionalAuthExtractor::new(state.authenticator.as_ref())
        .extract(&headers, &metadata)
        .await
    {
        Ok(principal) => principal,
        Err(error) => return ApiError::from(error).into_response(),
    };
    let product_listing_id = match parse_path_object_id::<ProductListingId>(
        &raw_product_listing_id,
        "productListingId",
        "ProductListing",
    ) {
        Ok(product_listing_id) => product_listing_id,
        Err(error) => return error.into_response(),
    };

    let context = principal.operation_context(metadata);
    match state
        .get_product
        .execute(
            &context,
            GetProductListingRequest {
                lookup: ProductListingLookup::ById(product_listing_id),
                language: query.language,
                currency: query.currency,
            },
        )
        .await
    {
        Ok(view) => product_response(view, &context.principal, &headers),
        Err(error) => ApiError::from(error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        AuthError, AuthMethod, RequestMetadata, TokenAuthenticator, TransportPrincipal,
    };
    use application::operation_context::OperationContext;
    use application::personalized::Personalized;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use domain_primitives::event_id::EventId;
    use fxrate_core::FxRateId;
    use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
    use localization::{Language, Localized};
    use money::Currency;
    use money::{MonetaryAmount, Price};
    use notification_core::notification_id::NotificationId;
    use product_listing_core::listing_availability::ListingAvailability;
    use product_listing_core::listing_lifecycle::ListingLifecycle;
    use product_listing_core::product_listing::ProductListingPricing;
    use product_listing_core::product_listing_slug_id::ProductListingSlugId;
    use product_listing_core::source_listing_id::SourceListingId;
    use product_listing_core::title::Title;
    use product_listing_service::listing_text::ListingText;
    use product_listing_service::ports::ListingSourceSummary;
    use product_listing_service::use_cases::{
        DisplayProductListingPricing, GetProductListingError, GetProductListingHistoryError,
        GetProductListingHistoryRequest, GetProductListingHistoryUseCase, GetProductListingUseCase,
        GetSimilarProductListingsError, GetSimilarProductListingsRequest,
        GetSimilarProductListingsResult, GetSimilarProductListingsUseCase,
        PersonalizedProductListingDetailsView, ProductListingDetailsView,
        ProductListingPricingPresentation, ProductListingPricingValuation,
        SearchProductListingsError, SearchProductListingsRequest, SearchProductListingsResult,
        SearchProductListingsUseCase,
    };
    use product_listing_service::user_state::{
        ContentVisibilityUserState, NotificationUserState, ProductListingUserStateView,
        SearchFilterUserState, WatchlistUserState,
    };
    use search_filter_core::user_search_filter_id::UserSearchFilterId;
    use search_filter_core::user_search_filter_name::UserSearchFilterName;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::OffsetDateTime;
    use tower::ServiceExt;
    use url::Url;
    use user_core::user_id::UserId;

    type GetProductListingCalls = Arc<Mutex<Vec<(OperationContext, GetProductListingRequest)>>>;

    #[derive(Clone)]
    struct FakeGetProductListingUseCase {
        result: PersonalizedProductListingDetailsView,
        calls: GetProductListingCalls,
    }

    #[async_trait::async_trait]
    impl GetProductListingUseCase for FakeGetProductListingUseCase {
        async fn execute(
            &self,
            context: &OperationContext,
            request: GetProductListingRequest,
        ) -> Result<PersonalizedProductListingDetailsView, GetProductListingError> {
            lock(&self.calls).push((context.clone(), request));
            Ok(self.result.clone())
        }
    }

    struct UnusedSimilarProductListingsUseCase;

    #[async_trait::async_trait]
    impl GetSimilarProductListingsUseCase for UnusedSimilarProductListingsUseCase {
        async fn execute(
            &self,
            _context: &OperationContext,
            _request: GetSimilarProductListingsRequest,
        ) -> Result<GetSimilarProductListingsResult, GetSimilarProductListingsError> {
            Err(
                GetSimilarProductListingsError::SimilaritySearchUnavailable {
                    source: application::error::static_error(
                        "similarity search fixture unavailable",
                    ),
                },
            )
        }
    }

    struct UnusedSearchProductListingsUseCase;

    #[async_trait::async_trait]
    impl SearchProductListingsUseCase for UnusedSearchProductListingsUseCase {
        async fn execute(
            &self,
            _context: &OperationContext,
            _request: SearchProductListingsRequest,
        ) -> Result<SearchProductListingsResult, SearchProductListingsError> {
            Ok(SearchProductListingsResult::default())
        }
    }

    struct EmptyProductListingHistory;

    #[async_trait::async_trait]
    impl GetProductListingHistoryUseCase for EmptyProductListingHistory {
        async fn execute(
            &self,
            _context: &OperationContext,
            _request: GetProductListingHistoryRequest,
        ) -> Result<
            Vec<product_listing_service::use_cases::ProductListingHistoryEntry>,
            GetProductListingHistoryError,
        > {
            Ok(Vec::new())
        }
    }

    #[derive(Default)]
    struct RecordingHistory(Mutex<Vec<GetProductListingHistoryRequest>>);

    #[async_trait::async_trait]
    impl GetProductListingHistoryUseCase for RecordingHistory {
        async fn execute(
            &self,
            _context: &OperationContext,
            request: GetProductListingHistoryRequest,
        ) -> Result<
            Vec<product_listing_service::use_cases::ProductListingHistoryEntry>,
            GetProductListingHistoryError,
        > {
            lock(&self.0).push(request);
            Ok(Vec::new())
        }
    }

    struct CompleteHistory(Vec<product_listing_service::use_cases::ProductListingHistoryEntry>);

    #[async_trait::async_trait]
    impl GetProductListingHistoryUseCase for CompleteHistory {
        async fn execute(
            &self,
            context: &OperationContext,
            _request: GetProductListingHistoryRequest,
        ) -> Result<
            Vec<product_listing_service::use_cases::ProductListingHistoryEntry>,
            GetProductListingHistoryError,
        > {
            assert!(matches!(
                context.principal,
                application::operation_context::Principal::Anonymous
            ));
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn should_preserve_the_complete_unpaginated_rest_history_array()
    -> Result<(), Box<dyn std::error::Error>> {
        use aura_historia_contracts::product_listings::history::ProductListingHistoryEntryData;
        use product_listing_service::use_cases::{
            ProductListingHistoryChange, ProductListingHistoryEntry, ProductListingHistoryEntryKind,
        };

        let product_listing_id = ProductListingId::new();
        for count in [0, 24, 125] {
            let entries = (0..count)
                .map(|_| ProductListingHistoryEntry {
                    product_listing_id,
                    event_id: EventId::new(),
                    occurred_at: OffsetDateTime::UNIX_EPOCH,
                    kind: ProductListingHistoryEntryKind::Changed(
                        vec![ProductListingHistoryChange::Restored]
                            .try_into()
                            .unwrap(),
                    ),
                })
                .collect::<Vec<_>>();
            let expected = serde_json::to_value(
                entries
                    .clone()
                    .into_iter()
                    .map(ProductListingHistoryEntryData::from)
                    .collect::<Vec<_>>(),
            )?;
            let (app, _) = app_with_history(
                product_details_view()?,
                false,
                None,
                Arc::new(CompleteHistory(entries)),
            );
            let response = app
                .oneshot(
                    Request::get(format!("/v1/product-listings/{product_listing_id}/history"))
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(StatusCode::OK, response.status());
            let value = body_json(response).await?;
            assert!(value.is_array());
            assert_eq!(count, value.as_array().unwrap().len());
            assert_eq!(expected, value);
        }
        Ok(())
    }

    struct FakeAuthenticator {
        reject: bool,
        user_id: Option<UserId>,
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
                Ok(match self.user_id {
                    Some(user_id) => TransportPrincipal::User {
                        user_id,
                        auth_method: AuthMethod::CognitoJwt,
                        capabilities: Default::default(),
                    },
                    None => TransportPrincipal::Anonymous,
                })
            }
        }
    }

    #[tokio::test]
    async fn should_return_product_details_headers_and_omit_audit_actors()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut view = product_details_view()?;
        view.item.availability = None;
        let product_listing_id = view.item.product_listing_id;
        let product_listing_title_slug_id = view.item.product_listing_title_slug_id.clone();
        let (app, calls) = app(view, false, None);

        let response = app
            .oneshot(
                Request::get(format!("/v1/product-listings/{product_listing_id}"))
                    .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "public, max-age=0, s-maxage=120, stale-if-error=0",
            response.headers()[header::CACHE_CONTROL]
        );
        assert_eq!("en", response.headers()[header::CONTENT_LANGUAGE]);
        assert!(response.headers().get(header::ETAG).is_none());
        assert!(response.headers().get(header::LAST_MODIFIED).is_none());
        let body = body_json(response).await?;
        assert_eq!(
            json!(product_listing_id.to_string()),
            body["item"]["productListingId"]
        );
        assert_eq!(
            json!(product_listing_title_slug_id.map(|slug| slug.to_string())),
            body["item"]["productListingTitleSlugId"]
        );
        assert!(body["item"].get("sourceListingSlugId").is_none());
        assert!(body["item"].get("createdBy").is_none());
        assert!(body["item"].get("updatedBy").is_none());
        assert_eq!(
            "EUR",
            body["item"]["pricing"]["source"]["price"]["currency"]
        );
        assert_eq!(
            "EUR",
            body["item"]["pricing"]["display"]["price"]["currency"]
        );
        assert_eq!("CURRENT", body["item"]["pricing"]["valuation"]["type"]);
        assert!(body["item"].get("price").is_none());
        assert!(body["item"].get("priceEstimateMin").is_none());
        assert!(body["item"].get("priceEstimateMax").is_none());
        assert!(body["item"].get("currency").is_none());
        assert!(body["item"].get("availability").is_none());
        assert!(body["item"].get("geography").is_none());
        assert!(body.get("userState").is_none());
        assert!(matches!(
            lock(&calls)[0].1,
            GetProductListingRequest {
                lookup: ProductListingLookup::ById(actual),
                language: Language::En,
                currency: Currency::Eur,
            } if actual == product_listing_id
        ));
        Ok(())
    }

    #[tokio::test]
    async fn should_return_the_listing_region_without_coordinates_on_the_cached_detail()
    -> Result<(), Box<dyn std::error::Error>> {
        let location_id = party_core::party_location_id::PartyLocationId::new();
        let release = geo::reference::ReferenceRelease::CURRENT;
        let mut view = product_details_view()?;
        view.item.geography = Some(product_listing_service::geography::GeographicDimension {
            location_id,
            reference_release: release,
            country: Some(geo::CountryCode::DEU),
            subdivision: Some(geo::SubdivisionCode::from_code("DE-BY", release)?),
            position: Some(geo::SpatialPosition::new(
                geo::GeoPoint::new(48.137, 11.575)?,
                geo::SpatialPrecision::Premises,
                None,
            )?),
        });
        let (app, _) = app(view, false, None);

        let response = app
            .oneshot(
                Request::get("/v1/product-listings/by-slug/cabinet-abcdef").body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "public, max-age=0, s-maxage=120, stale-if-error=0",
            response.headers()[header::CACHE_CONTROL]
        );
        assert_eq!(
            json!({
                "locationId": location_id.to_string(),
                "basis": "SOURCE_DEFAULT_DERIVED",
                "referenceRelease": release.as_str(),
                "country": "DE",
                "subdivision": "DE-BY",
            }),
            body_json(response).await?["item"]["geography"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_cache_anonymous_product_listing_history_for_three_hundred_seconds()
    -> Result<(), Box<dyn std::error::Error>> {
        let product_listing_id = ProductListingId::new();
        let (app, _) = app(product_details_view()?, false, None);

        let response = app
            .oneshot(
                Request::get(format!("/v1/product-listings/{product_listing_id}/history"))
                    .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "public, max-age=0, s-maxage=300, stale-if-error=0",
            response.headers()[header::CACHE_CONTROL]
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_return_private_no_store_for_product_listing_history_with_authorization()
    -> Result<(), Box<dyn std::error::Error>> {
        let product_listing_id = ProductListingId::new();
        let (app, _) = app(product_details_view()?, false, Some(UserId::new()));

        let response = app
            .oneshot(
                Request::get(format!("/v1/product-listings/{product_listing_id}/history"))
                    .header(header::AUTHORIZATION, "Bearer valid")
                    .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_pass_optional_history_currency_and_preserve_cache_policy()
    -> Result<(), Box<dyn std::error::Error>> {
        for (query, currency) in [
            ("", None),
            ("?currency=RON", Some(Currency::Ron)),
            ("?currency=JPY", Some(Currency::Jpy)),
            ("?currency=KRW", Some(Currency::Krw)),
        ] {
            for authenticated in [false, true] {
                let history = Arc::new(RecordingHistory::default());
                let product_listing_id = ProductListingId::new();
                let (app, _) = app_with_history(
                    product_details_view()?,
                    false,
                    authenticated.then(UserId::new),
                    history.clone(),
                );
                let mut request = Request::get(format!(
                    "/v1/product-listings/{product_listing_id}/history{query}"
                ));
                if authenticated {
                    request = request.header(header::AUTHORIZATION, "Bearer valid");
                }
                let response = app.oneshot(request.body(Body::empty())?).await?;
                assert_eq!(StatusCode::OK, response.status());
                assert_eq!(
                    if authenticated {
                        "private, no-store"
                    } else {
                        "public, max-age=0, s-maxage=300, stale-if-error=0"
                    },
                    response.headers()[header::CACHE_CONTROL]
                );
                assert_eq!(
                    vec![GetProductListingHistoryRequest {
                        lookup:
                            product_listing_service::use_cases::ProductListingHistoryLookup::ById(
                                product_listing_id
                            ),
                        currency
                    }],
                    *lock(&history.0)
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_invalid_history_currency_without_calling_use_case()
    -> Result<(), Box<dyn std::error::Error>> {
        let history = Arc::new(RecordingHistory::default());
        let (app, _) = app_with_history(product_details_view()?, false, None, history.clone());
        let response = app
            .oneshot(
                Request::get(format!(
                    "/v1/product-listings/{}/history?currency=XXX",
                    ProductListingId::new()
                ))
                .body(Body::empty())?,
            )
            .await?;
        assert_eq!(StatusCode::BAD_REQUEST, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
        assert_eq!(
            "BAD_QUERY_PARAMETER_VALUE",
            body_json(response).await?["error"]
        );
        assert!(lock(&history.0).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn should_pass_requested_language_to_use_case() -> Result<(), Box<dyn std::error::Error>>
    {
        let view = product_details_view()?;
        let product_listing_id = view.item.product_listing_id;
        let (app, calls) = app(view, false, None);

        let response = app
            .oneshot(
                Request::get(format!(
                    "/v1/product-listings/{product_listing_id}?language=de&currency=USD"
                ))
                .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert!(matches!(
            lock(&calls)[0].1,
            GetProductListingRequest {
                lookup: ProductListingLookup::ById(actual),
                language: Language::De,
                currency: Currency::Usd,
            } if actual == product_listing_id
        ));
        Ok(())
    }

    #[tokio::test]
    async fn should_map_title_slug_path_to_title_slug_lookup()
    -> Result<(), Box<dyn std::error::Error>> {
        let view = product_details_view()?;
        let product_listing_title_slug_id = ProductListingSlugId::raw("cabinet-a1b2c3")
            .unwrap_or_else(|error| panic!("valid product listing title slug: {error}"));
        let (app, calls) = app(view, false, None);

        let response = app
        .oneshot(
            Request::get(format!(
                "/v1/product-listings/by-slug/{product_listing_title_slug_id}?language=de&currency=USD"
            ))
            .body(Body::empty())?,
        )
        .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert!(matches!(
            &lock(&calls)[0].1,
            GetProductListingRequest {
                lookup: ProductListingLookup::ByTitleSlug(actual),
                language: Language::De,
                currency: Currency::Usd,
            } if actual == &product_listing_title_slug_id
        ));
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_invalid_language_before_calling_use_case()
    -> Result<(), Box<dyn std::error::Error>> {
        let product_listing_id = ProductListingId::new();
        let (app, calls) = app(product_details_view()?, false, None);

        let response = app
            .oneshot(
                Request::get(format!(
                    "/v1/product-listings/{product_listing_id}?language=invalid"
                ))
                .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::BAD_REQUEST, response.status());
        assert_eq!(
            "BAD_QUERY_PARAMETER_VALUE",
            body_json(response).await?["error"]
        );
        assert!(lock(&calls).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_invalid_product_listing_id_before_calling_use_case()
    -> Result<(), Box<dyn std::error::Error>> {
        let (app, calls) = app(product_details_view()?, false, None);

        let response = app
            .oneshot(Request::get("/v1/product-listings/not-a-uuid").body(Body::empty())?)
            .await?;

        assert_eq!(StatusCode::BAD_REQUEST, response.status());
        assert!(lock(&calls).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn should_serialize_user_state_and_disable_cache_for_authenticated_user()
    -> Result<(), Box<dyn std::error::Error>> {
        let user_id = UserId::new();
        let notification_id = NotificationId::new();
        let search_filter_id = UserSearchFilterId::new();
        let mut view = product_details_view()?;
        let product_listing_id = view.item.product_listing_id;
        view.user_state = Some(ProductListingUserStateView {
            shipping: None,
            watchlist: Some(WatchlistUserState {
                watching: true,
                notifications: false,
            }),
            content_visibility: Some(ContentVisibilityUserState {
                show_unassessed_or_sensitive_content: false,
            }),
            notification: Some(NotificationUserState {
                unseen_notification_ids: vec![notification_id],
            }),
            search_filter: Some(SearchFilterUserState {
                matched: true,
                user_search_filter_id: Some(search_filter_id),
                user_search_filter_name: Some(UserSearchFilterName::from("Vintage furniture")),
                match_feedback: Some(false),
                shipping_match_valuation: None,
            }),
        });
        let (app, calls) = app(view, false, Some(user_id));

        let response = app
            .oneshot(
                Request::get(format!("/v1/product-listings/{product_listing_id}"))
                    .header(header::AUTHORIZATION, "Bearer valid")
                    .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
        let body = body_json(response).await?;
        assert_eq!(true, body["userState"]["watchlist"]["watching"]);
        assert_eq!(false, body["userState"]["watchlist"]["notifications"]);
        assert_eq!(
            false,
            body["userState"]["contentVisibility"]["showUnassessedOrSensitiveContent"]
        );
        assert_eq!(
            json!([notification_id.to_string()]),
            body["userState"]["notification"]["unseenNotificationIds"]
        );
        assert_eq!(true, body["userState"]["searchFilter"]["matched"]);
        assert_eq!(
            json!(search_filter_id.to_string()),
            body["userState"]["searchFilter"]["userSearchFilterId"]
        );
        assert_eq!(
            "Vintage furniture",
            body["userState"]["searchFilter"]["userSearchFilterName"]
        );
        assert_eq!(false, body["userState"]["searchFilter"]["matchFeedback"]);
        assert!(matches!(
            lock(&calls)[0].0.principal,
            application::operation_context::Principal::User(actual) if actual == user_id
        ));
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_invalid_optional_token_before_calling_use_case()
    -> Result<(), Box<dyn std::error::Error>> {
        let view = product_details_view()?;
        let product_listing_id = view.item.product_listing_id;
        let (app, calls) = app(view, true, None);

        let response = app
            .oneshot(
                Request::get(format!("/v1/product-listings/{product_listing_id}"))
                    .header(header::AUTHORIZATION, "Bearer invalid")
                    .body(Body::empty())?,
            )
            .await?;

        assert_eq!(StatusCode::UNAUTHORIZED, response.status());
        assert!(lock(&calls).is_empty());
        Ok(())
    }

    fn app(
        view: PersonalizedProductListingDetailsView,
        reject_token: bool,
        user_id: Option<UserId>,
    ) -> (Router, GetProductListingCalls) {
        app_with_history(
            view,
            reject_token,
            user_id,
            Arc::new(EmptyProductListingHistory),
        )
    }

    fn app_with_history(
        view: PersonalizedProductListingDetailsView,
        reject_token: bool,
        user_id: Option<UserId>,
        history: Arc<dyn GetProductListingHistoryUseCase>,
    ) -> (Router, GetProductListingCalls) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let state = ProductListingsState::new(
            Arc::new(FakeGetProductListingUseCase {
                result: view,
                calls: Arc::clone(&calls),
            }),
            Arc::new(UnusedSimilarProductListingsUseCase),
            Arc::new(UnusedSearchProductListingsUseCase),
            Arc::new(FakeAuthenticator {
                reject: reject_token,
                user_id,
            }),
        )
        .with_product_listing_history(history);
        (
        Router::new()
            .route(
                "/v1/product-listings/{product_listing_id}",
                axum::routing::get(get_product_by_id),
            )
            .route(
                "/v1/product-listings/by-slug/{product_listing_title_slug_id}",
                axum::routing::get(
                    crate::product_listings::get_product_by_title_slug::get_product_by_title_slug,
                ),
            )
            .route(
                "/v1/product-listings/{product_listing_id}/history",
                axum::routing::get(
                    crate::product_listings::get_product_listing_history::get_product_listing_history_by_id,
                ),
            )
            .with_state(state),
        calls,
    )
    }

    async fn body_json(response: Response) -> Result<Value, Box<dyn std::error::Error>> {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn product_details_view() -> Result<PersonalizedProductListingDetailsView, url::ParseError> {
        Ok(Personalized {
            item: ProductListingDetailsView {
                shipping: None,
                product_listing_id: ProductListingId::new(),
                product_listing_title_slug_id: Some(
                    ProductListingSlugId::raw("cabinet-abcdef").unwrap_or_else(|error| {
                        panic!("valid product listing title slug: {error}")
                    }),
                ),
                event_id: EventId::new(),
                source: ListingSourceSummary {
                    listing_source_id: ListingSourceId::new(),
                    name: ListingSourceName::try_from("Source").unwrap_or_else(|error| {
                        panic!("invalid test listing source name: {error}")
                    }),
                    slug_id: ListingSourceSlugId::raw("source")
                        .unwrap_or_else(|error| panic!("valid test listing source slug: {error}")),
                    operator: product_listing_service::ports::ListingSourceOperatorSummary {
                        name: party_core::party_name::PartyName::try_from("Operator")
                            .unwrap_or_else(|error| panic!("valid test operator name: {error}")),
                        partner: false,
                    },
                },
                source_listing_id: SourceListingId::try_from("source-listing-id")
                    .unwrap_or_else(|error| panic!("valid source listing ID: {error}")),
                title: Some(ListingText::localized(Localized {
                    localization: Language::En,
                    payload: Title::from("Cabinet"),
                })),
                pricing: ProductListingPricingPresentation {
                    source: ProductListingPricing {
                        price: Some(
                            Price::new(MonetaryAmount::from(100_u64), Currency::Eur).into(),
                        ),
                        ..Default::default()
                    },
                    display: DisplayProductListingPricing {
                        price: Some(
                            Price::new(MonetaryAmount::from(100_u64), Currency::Eur).into(),
                        ),
                        price_estimate_min: None,
                        price_estimate_max: None,
                    },
                    valuation: ProductListingPricingValuation::Current {
                        fx_rate_id: FxRateId::new(),
                        captured_at: OffsetDateTime::UNIX_EPOCH,
                    },
                },
                availability: Some(ListingAvailability::Available),
                lifecycle: ListingLifecycle::Active,
                url: Url::parse("https://source.example/product-listings/1")?,
                view_link: listing_source_core::ViewLink::non_affiliate(Url::parse(
                    "https://aura.example/product-listings/cabinet-abcdef",
                )?),
                images: Default::default(),
                content_policy: None,
                auction: None,
                lot: None,
                geography: None,
                created: OffsetDateTime::UNIX_EPOCH,
                updated: OffsetDateTime::UNIX_EPOCH,
            },
            user_state: None,
        })
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        match mutex.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}
