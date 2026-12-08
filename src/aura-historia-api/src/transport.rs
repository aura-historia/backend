use crate::auth::RequestMetadata;
use crate::error::{ApiError, BAD_BODY_VALUE, LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE};
use cache::no_store;
pub(crate) mod cache;
pub(crate) mod json_body;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use product_listing_ingestion_queue::with_publication_deadline;
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

pub(crate) const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");
pub(crate) const CORRELATION_ID_HEADER: HeaderName = HeaderName::from_static("x-correlation-id");

const WOOCOMMERCE_DELIVERY_ID_HEADER: HeaderName =
    HeaderName::from_static("x-wc-webhook-delivery-id");
const LOOPS_WEBHOOK_ID_HEADER: HeaderName = HeaderName::from_static("webhook-id");
const LOOPS_WEBHOOK_TIMESTAMP_HEADER: HeaderName = HeaderName::from_static("webhook-timestamp");
const LOOPS_WEBHOOK_SIGNATURE_HEADER: HeaderName = HeaderName::from_static("webhook-signature");
const IDEMPOTENCY_KEY_HEADER: HeaderName = HeaderName::from_static("idempotency-key");
const MAX_CORRELATION_ID_LENGTH: usize = 128;
const MAX_REQUEST_BODY_BYTES: usize = 1_048_576;
pub(crate) const MAX_LOOPS_WEBHOOK_BODY_BYTES: usize = 64 * 1024;
/// A Shopify `product_listing` delivery becomes one ingestion command, which the FIFO caps at
/// 1 MiB, so a larger body could never be admitted. The CloudFront WAF rejects declared bodies
/// above `MAX_REQUEST_BODY_BYTES` (`infra/test/api-web-acl.test.ts`), so this limit must not
/// exceed it.
pub(crate) const MAX_SHOPIFY_WEBHOOK_BODY_BYTES: usize = 1_048_576;
const _: () = assert!(MAX_SHOPIFY_WEBHOOK_BODY_BYTES <= MAX_REQUEST_BODY_BYTES);
pub(crate) const MAX_STRIPE_WEBHOOK_BODY_BYTES: usize = 256 * 1024;
/// Leave time to map and serialize a bounded publisher outcome before the HTTP timeout.
pub(crate) const PUBLICATION_REPORT_HEADROOM: Duration = Duration::from_millis(300);
/// Every request ends within this budget, before CloudFront's 30-second origin read timeout, so a
/// caller always receives the API's own answer, including a confirmed admission report.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
// An initial search page whose query embedding expires still runs its lexical search. Both
// provider deadlines together must leave at least half of the request budget for FX,
// enrichment and the response.
const _: () = assert!(
    (embedding::SEARCH_QUERY_EMBEDDING_DEADLINE.as_millis()
        + aura_historia_runtime::PRODUCT_LISTING_OPENSEARCH_TIMEOUT.as_millis())
        * 2
        <= REQUEST_TIMEOUT.as_millis()
);
// A search-filter preview waits for the query embedding and the intent preparation together,
// then for one search and the classifier in turn; together they must leave time for the
// PostgreSQL reads, presentation and response.
const SEARCH_FILTER_PREVIEW_HEADROOM: Duration = Duration::from_secs(2);
const fn longer(first: Duration, second: Duration) -> Duration {
    if first.as_millis() >= second.as_millis() {
        first
    } else {
        second
    }
}
const _: () = assert!(
    longer(
        embedding::SEARCH_QUERY_EMBEDDING_DEADLINE,
        search_filter_service::SEARCH_INTENT_TRANSLATION_DEADLINE
    )
    .as_millis()
        + aura_historia_runtime::PRODUCT_LISTING_OPENSEARCH_TIMEOUT.as_millis()
        + search_filter_service::use_cases::SEARCH_FILTER_MATCH_PREVIEW_CLASSIFICATION_DEADLINE
            .as_millis()
        + SEARCH_FILTER_PREVIEW_HEADROOM.as_millis()
        <= REQUEST_TIMEOUT.as_millis()
);

pub(crate) fn with_transport_middleware(router: Router, request_timeout: Duration) -> Router {
    router
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &Request<_>| {
                tracing::info_span!(
                    "http.request",
                    method = %request.method(),
                    path = %safe_request_path(request.uri().path()),
                    request_id = ?request.headers().get(&REQUEST_ID_HEADER),
                    correlation_id = ?request.headers().get(&CORRELATION_ID_HEADER),
                )
            }),
        )
        .layer(SetSensitiveRequestHeadersLayer::new([
            header::AUTHORIZATION,
            header::COOKIE,
            HeaderName::from_static("x-api-key"),
            HeaderName::from_static("x-wc-webhook-signature"),
            HeaderName::from_static("stripe-signature"),
            HeaderName::from_static("x-aura-signature"),
            crate::webhooks::post_shopify::HMAC_HEADER,
            LOOPS_WEBHOOK_ID_HEADER,
            LOOPS_WEBHOOK_TIMESTAMP_HEADER,
            LOOPS_WEBHOOK_SIGNATURE_HEADER,
            IDEMPOTENCY_KEY_HEADER,
        ]))
        .layer(TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            request_timeout,
        ))
        .layer(RequestBodyLimitLayer::new(MAX_REQUEST_BODY_BYTES))
        .layer(axum::middleware::from_fn(request_body_limit_error))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PATCH,
                    Method::PUT,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([
                    header::AUTHORIZATION,
                    header::CONTENT_TYPE,
                    HeaderName::from_static("x-wc-webhook-topic"),
                    HeaderName::from_static("x-wc-webhook-signature"),
                    LOOPS_WEBHOOK_ID_HEADER,
                    LOOPS_WEBHOOK_TIMESTAMP_HEADER,
                    LOOPS_WEBHOOK_SIGNATURE_HEADER,
                    WOOCOMMERCE_DELIVERY_ID_HEADER,
                    CORRELATION_ID_HEADER,
                    IDEMPOTENCY_KEY_HEADER,
                ])
                .expose_headers([
                    REQUEST_ID_HEADER,
                    CORRELATION_ID_HEADER,
                    IDEMPOTENCY_KEY_HEADER,
                    header::WWW_AUTHENTICATE,
                    header::RETRY_AFTER,
                ]),
        )
        .layer(axum::middleware::from_fn(request_metadata))
        .layer(axum::middleware::from_fn(
            move |request: Request, next: Next| async move {
                let deadline = tokio::time::Instant::now()
                    + request_timeout.saturating_sub(PUBLICATION_REPORT_HEADROOM);
                with_publication_deadline(deadline, next.run(request)).await
            },
        ))
        .layer(axum::middleware::from_fn(cache_policy))
}

async fn cache_policy(request: Request, next: Next) -> Response {
    let request_headers = request.headers().clone();
    let response = next.run(request).await;
    cache::apply_transport_policy(&request_headers, response)
}

async fn request_body_limit_error(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let async_ingestion = matches!(
        request.method(),
        &Method::POST | &Method::PATCH | &Method::PUT | &Method::DELETE
    ) && path.starts_with("/v1/listing-sources/")
        && path.ends_with("/product-listings/async");
    let woocommerce_webhook = request.method() == Method::POST
        && path
            .strip_prefix("/v1/webhooks/woocommerce/")
            .is_some_and(|source| !source.is_empty() && !source.contains('/'));
    let loops_webhook = request.method() == Method::POST && path == "/v1/webhooks/loops";
    let shopify_webhook = request.method() == Method::POST && path == "/v1/webhooks/shopify";
    let stripe_webhook = request.method() == Method::POST && path == "/v1/webhooks/stripe";
    // Public submission forms answer every oversized body like their own capped body.
    let public_submission = (request.method() == Method::PUT
        && path == "/v1/newsletter-subscriptions")
        || (request.method() == Method::POST && path == "/v1/newsletter-subscriptions/confirm")
        || (request.method() == Method::POST && path == "/v1/content-notices");
    let response = next.run(request).await;
    if (async_ingestion
        || woocommerce_webhook
        || shopify_webhook
        || loops_webhook
        || stripe_webhook
        || public_submission)
        && response.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "text/plain; charset=utf-8")
    {
        if public_submission {
            no_store(ApiError::bad_request(BAD_BODY_VALUE).into_response())
        } else if loops_webhook {
            ApiError::new(
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE,
            )
            .with_detail("The webhook body exceeds the supported limit.")
            .into_response()
        } else if stripe_webhook {
            crate::webhooks::post_stripe::payload_too_large().into_response()
        } else {
            ApiError::new(
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                BAD_BODY_VALUE,
            )
            .into_response()
        }
    } else {
        response
    }
}

fn safe_request_path(path: &str) -> &str {
    match path {
        path if path.starts_with("/v1/listing-sources/by-slug/") => {
            "/v1/listing-sources/by-slug/{listingSourceSlugId}"
        }
        // Rejected legacy requests still pass through tracing; this is not a route alias.
        path if path.starts_with("/api/v1/listing-sources/by-slug/") => {
            "/api/v1/listing-sources/by-slug/{listingSourceSlugId}"
        }
        _ => path,
    }
}

async fn request_metadata(mut request: Request, next: Next) -> Response {
    let request_id = uuid::Uuid::new_v4().to_string();
    let correlation_id = request
        .headers()
        .get(&CORRELATION_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| valid_correlation_id(value))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| request_id.clone());
    let metadata = RequestMetadata::new(request_id.clone(), correlation_id.clone());

    // Route extractors receive the same immutable metadata through the headers and extensions.
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        request.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    if let Ok(value) = HeaderValue::from_str(&correlation_id) {
        request.headers_mut().insert(CORRELATION_ID_HEADER, value);
    }
    request.extensions_mut().insert(metadata);

    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    if let Ok(value) = HeaderValue::from_str(&correlation_id) {
        response.headers_mut().insert(CORRELATION_ID_HEADER, value);
    }
    response
}

fn valid_correlation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CORRELATION_ID_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, Bytes, to_bytes};
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use tower::ServiceExt;

    fn app() -> Router {
        with_transport_middleware(
            Router::new().route("/", get(|| async { "ok" })),
            REQUEST_TIMEOUT,
        )
    }

    async fn approved_public_response(headers: axum::http::HeaderMap) -> Response {
        let mut response = StatusCode::OK.into_response();
        response.headers_mut().insert(
            header::VARY,
            HeaderValue::from_static("Accept-Encoding, authorization"),
        );
        cache::anonymous_shared_success(response, &headers, true, 300)
    }

    async fn approved_public_response_ignoring_request_headers(
        _headers: axum::http::HeaderMap,
    ) -> Response {
        cache::anonymous_shared_success(
            StatusCode::OK.into_response(),
            &axum::http::HeaderMap::new(),
            true,
            300,
        )
    }

    async fn approved_public_response_with_non_success_status() -> Response {
        let mut response = cache::anonymous_shared_success(
            StatusCode::OK.into_response(),
            &axum::http::HeaderMap::new(),
            true,
            300,
        );
        *response.status_mut() = StatusCode::ACCEPTED;
        response
    }

    #[tokio::test]
    async fn should_default_unmarked_responses_to_private_no_store() {
        let response = app()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(StatusCode::OK, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
        assert_eq!("Authorization, Origin", response.headers()[header::VARY]);
    }

    #[tokio::test]
    async fn should_default_unmarked_client_and_server_errors_to_private_no_store() {
        let app = with_transport_middleware(
            Router::new()
                .route("/400", get(|| async { StatusCode::BAD_REQUEST }))
                .route("/500", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
                .route("/503", get(|| async { StatusCode::SERVICE_UNAVAILABLE })),
            REQUEST_TIMEOUT,
        );

        for (path, expected_status) in [
            ("/400", StatusCode::BAD_REQUEST),
            ("/missing", StatusCode::NOT_FOUND),
            ("/500", StatusCode::INTERNAL_SERVER_ERROR),
            ("/503", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();

            assert_eq!(expected_status, response.status(), "{path}");
            assert_eq!(
                "private, no-store",
                response.headers()[header::CACHE_CONTROL],
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn should_preserve_approved_public_headers_and_merge_vary() {
        let app = with_transport_middleware(
            Router::new().route("/", get(approved_public_response)),
            REQUEST_TIMEOUT,
        );
        let response = app
            .oneshot(
                Request::get("/")
                    .header(header::ORIGIN, "https://example.test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            "public, max-age=0, s-maxage=300, stale-if-error=0",
            response.headers()[header::CACHE_CONTROL]
        );
        let vary = response.headers()[header::VARY].to_str().unwrap();
        let tokens = vary
            .split(',')
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        assert!(tokens.contains(&"accept-encoding".to_owned()));
        assert_eq!(
            1,
            tokens
                .iter()
                .filter(|token| *token == "authorization")
                .count()
        );
        assert_eq!(1, tokens.iter().filter(|token| *token == "origin").count());
    }

    #[tokio::test]
    async fn should_force_authorized_responses_private_even_if_public_was_approved() {
        let app = with_transport_middleware(
            Router::new().route("/", get(approved_public_response_ignoring_request_headers)),
            REQUEST_TIMEOUT,
        );
        let response = app
            .oneshot(
                Request::get("/")
                    .header(header::AUTHORIZATION, "malformed credentials")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
    }

    #[tokio::test]
    async fn should_force_non_200_responses_private_even_if_public_was_approved() {
        let app = with_transport_middleware(
            Router::new().route("/", get(approved_public_response_with_non_success_status)),
            REQUEST_TIMEOUT,
        );
        let response = app
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(StatusCode::ACCEPTED, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
    }

    #[tokio::test]
    async fn should_mark_timeout_responses_private_no_store() {
        let app = with_transport_middleware(
            Router::new().route(
                "/",
                get(|| async {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    "late"
                }),
            ),
            std::time::Duration::from_millis(50),
        );
        let response = app
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(StatusCode::REQUEST_TIMEOUT, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
    }

    #[rstest::rstest]
    #[case(
        Method::POST,
        "/v1/webhooks/woocommerce/ls_test",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::POST,
        "/v1/webhooks/shopify",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::POST,
        "/v1/webhooks/loops",
        StatusCode::PAYLOAD_TOO_LARGE,
        "LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE",
        "private, no-store"
    )]
    #[case(
        Method::POST,
        "/v1/webhooks/stripe",
        StatusCode::PAYLOAD_TOO_LARGE,
        "STRIPE_WEBHOOK_PAYLOAD_TOO_LARGE",
        "private, no-store"
    )]
    #[case(
        Method::POST,
        "/v1/listing-sources/ls_test/product-listings/async",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::PATCH,
        "/v1/listing-sources/ls_test/product-listings/async",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::PUT,
        "/v1/listing-sources/ls_test/product-listings/async",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::DELETE,
        "/v1/listing-sources/ls_test/product-listings/async",
        StatusCode::PAYLOAD_TOO_LARGE,
        "BAD_BODY_VALUE",
        "private, no-store"
    )]
    #[case(
        Method::PUT,
        "/v1/newsletter-subscriptions",
        StatusCode::BAD_REQUEST,
        "BAD_BODY_VALUE",
        "no-store"
    )]
    #[case(
        Method::POST,
        "/v1/newsletter-subscriptions/confirm",
        StatusCode::BAD_REQUEST,
        "BAD_BODY_VALUE",
        "no-store"
    )]
    #[case(
        Method::POST,
        "/v1/content-notices",
        StatusCode::BAD_REQUEST,
        "BAD_BODY_VALUE",
        "no-store"
    )]
    #[tokio::test]
    async fn should_preserve_path_specific_errors_for_oversized_canonical_requests(
        #[case] method: Method,
        #[case] path: &str,
        #[case] status: StatusCode,
        #[case] error: &str,
        #[case] cache_control: &str,
    ) {
        let app = with_transport_middleware(
            Router::new().route(
                path,
                axum::routing::on(
                    axum::routing::MethodFilter::try_from(method.clone()).unwrap(),
                    |_: Bytes| async { StatusCode::NO_CONTENT },
                ),
            ),
            REQUEST_TIMEOUT,
        );
        let response = app
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::from(vec![b'a'; MAX_REQUEST_BODY_BYTES + 1]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status, response.status());
        assert_eq!(cache_control, response.headers()[header::CACHE_CONTROL]);
        assert_eq!(
            "application/problem+json",
            response.headers()[header::CONTENT_TYPE]
        );
        assert!(!response.headers().contains_key(header::LOCATION));
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(error, body["error"]);
    }

    #[test]
    fn should_redact_public_listing_source_slug_from_request_trace_path() {
        assert_eq!(
            "/v1/listing-sources/by-slug/{listingSourceSlugId}",
            safe_request_path("/v1/listing-sources/by-slug/private-source-slug"),
        );
        assert_eq!("/v1/health", safe_request_path("/v1/health"));
        assert_eq!(
            "/v1/listing-sources/by-slugged/private-source-slug",
            safe_request_path("/v1/listing-sources/by-slugged/private-source-slug"),
        );
    }

    #[test]
    fn should_redact_public_listing_source_slug_when_legacy_request_is_rejected() {
        assert_eq!(
            "/api/v1/listing-sources/by-slug/{listingSourceSlugId}",
            safe_request_path("/api/v1/listing-sources/by-slug/private-source-slug"),
        );
        assert_eq!("/api/v1/health", safe_request_path("/api/v1/health"));
    }

    #[tokio::test]
    async fn should_generate_and_propagate_bounded_request_metadata() {
        let response = app()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(StatusCode::OK, response.status());
        let request_id = response.headers()[&REQUEST_ID_HEADER].to_str().unwrap();
        assert!(uuid::Uuid::parse_str(request_id).is_ok());
        assert_eq!(request_id, response.headers()[&CORRELATION_ID_HEADER]);
    }

    #[tokio::test]
    async fn should_preserve_only_valid_bounded_correlation_ids() {
        let response = app()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(CORRELATION_ID_HEADER, "trace_123-abc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!("trace_123-abc", response.headers()[&CORRELATION_ID_HEADER]);
    }

    #[tokio::test]
    async fn should_replace_invalid_correlation_ids() {
        let response = app()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(CORRELATION_ID_HEADER, "contains space")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.headers()[&REQUEST_ID_HEADER],
            response.headers()[&CORRELATION_ID_HEADER]
        );
    }

    #[tokio::test]
    async fn should_expose_correlation_and_retry_after_headers_for_cors_requests() {
        let response = app()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ORIGIN, "https://example.test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!("*", response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN]);
        assert!(
            response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS]
                .to_str()
                .unwrap()
                .contains(REQUEST_ID_HEADER.as_str())
        );
        assert!(
            response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS]
                .to_str()
                .unwrap()
                .contains(header::RETRY_AFTER.as_str())
        );
    }

    #[tokio::test]
    async fn should_allow_woocommerce_delivery_id_for_cors_preflight() {
        let response = app()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/")
                    .header(header::ORIGIN, "https://example.test")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, Method::POST.as_str())
                    .header(
                        header::ACCESS_CONTROL_REQUEST_HEADERS,
                        WOOCOMMERCE_DELIVERY_ID_HEADER.as_str(),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(StatusCode::OK, response.status());
        let allowed_headers = response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(allowed_headers.split(',').any(|value| {
            value
                .trim()
                .eq_ignore_ascii_case(WOOCOMMERCE_DELIVERY_ID_HEADER.as_str())
        }));
    }

    #[tokio::test]
    async fn should_allow_and_expose_idempotency_key_for_cors_requests() {
        let response = app()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/")
                    .header(header::ORIGIN, "https://example.test")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, Method::POST.as_str())
                    .header(
                        header::ACCESS_CONTROL_REQUEST_HEADERS,
                        IDEMPOTENCY_KEY_HEADER.as_str(),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(StatusCode::OK, response.status());
        assert!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS]
                .to_str()
                .unwrap()
                .split(',')
                .any(|value| value
                    .trim()
                    .eq_ignore_ascii_case(IDEMPOTENCY_KEY_HEADER.as_str()))
        );

        let response = app()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ORIGIN, "https://example.test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS]
                .to_str()
                .unwrap()
                .split(',')
                .any(|value| value
                    .trim()
                    .eq_ignore_ascii_case(IDEMPOTENCY_KEY_HEADER.as_str()))
        );
    }

    #[tokio::test]
    async fn should_reject_requests_above_the_body_limit() {
        let response = app()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/")
                    .header(header::CONTENT_LENGTH, MAX_REQUEST_BODY_BYTES + 1)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(axum::http::StatusCode::PAYLOAD_TOO_LARGE, response.status());
        assert_eq!(
            "private, no-store",
            response.headers()[header::CACHE_CONTROL]
        );
    }
}
