//! Admin withdrawal and reinstatement of a ListingSource (`docs/listing-sources.md`).

use crate::{
    auth::protected_context,
    error::{
        ApiError, BAD_BODY_VALUE, FORBIDDEN, INVALID_CREDENTIALS,
        LISTING_SOURCE_CONCURRENCY_CONFLICT, LISTING_SOURCE_INTERNAL_ERROR,
        LISTING_SOURCE_NOT_FOUND, LISTING_SOURCE_TEMPORARILY_UNAVAILABLE,
    },
    state::ListingSourcesState,
    wire::parse_path_object_id,
};
use application::operation_context::OperationContext;
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use listing_source_core::ListingSourceId;
use listing_source_service::{
    listing_source_lifecycle::ListingSourceLifecycleChangeResult,
    ports::ListingSourceStorageVersion,
    use_cases::commands::listing_source_lifecycle::{
        ListingSourceLifecycleCommand, ListingSourceLifecycleError,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LifecycleCommandData {
    expected_version: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LifecycleChangeData {
    listing_source_id: ListingSourceId,
    lifecycle: &'static str,
    /// The version the next lifecycle command expects.
    expected_version: u64,
    outcome: &'static str,
}

impl From<ListingSourceLifecycleChangeResult> for LifecycleChangeData {
    fn from(value: ListingSourceLifecycleChangeResult) -> Self {
        Self {
            listing_source_id: value.listing_source_id,
            lifecycle: value.lifecycle.as_str(),
            expected_version: value.version.into_inner(),
            outcome: if value.outcome.changed() {
                "CHANGED"
            } else {
                "UNCHANGED"
            },
        }
    }
}

pub async fn withdraw_listing_source(
    State(state): State<ListingSourcesState>,
    headers: HeaderMap,
    Path(raw_listing_source_id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Some(lifecycle) = state.lifecycle.as_ref() else {
        return no_store(not_configured());
    };
    let (context, command) =
        match parse_request(&state, &headers, &raw_listing_source_id, body).await {
            Ok(request) => request,
            Err(response) => return no_store(response),
        };
    respond(lifecycle.withdraw.execute(&context, command).await)
}

pub async fn reinstate_listing_source(
    State(state): State<ListingSourcesState>,
    headers: HeaderMap,
    Path(raw_listing_source_id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Some(lifecycle) = state.lifecycle.as_ref() else {
        return no_store(not_configured());
    };
    let (context, command) =
        match parse_request(&state, &headers, &raw_listing_source_id, body).await {
            Ok(request) => request,
            Err(response) => return no_store(response),
        };
    respond(lifecycle.reinstate.execute(&context, command).await)
}

async fn parse_request(
    state: &ListingSourcesState,
    headers: &HeaderMap,
    raw_listing_source_id: &str,
    body: Result<Bytes, BytesRejection>,
) -> Result<(OperationContext, ListingSourceLifecycleCommand), Response> {
    let listing_source_id: ListingSourceId =
        parse_path_object_id(raw_listing_source_id, "listingSourceId", "ListingSource")
            .map_err(IntoResponse::into_response)?;
    let (context, _) = protected_context(state.authenticator.as_ref(), headers)
        .await
        .map_err(|response| *response)?;
    let expected_version = parse_expected_version(body).map_err(IntoResponse::into_response)?;
    Ok((
        context,
        ListingSourceLifecycleCommand {
            listing_source_id,
            expected_version,
        },
    ))
}

fn respond(
    result: Result<ListingSourceLifecycleChangeResult, ListingSourceLifecycleError>,
) -> Response {
    no_store(match result {
        Ok(result) => Json(LifecycleChangeData::from(result)).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    })
}

fn parse_expected_version(
    body: Result<Bytes, BytesRejection>,
) -> Result<ListingSourceStorageVersion, ApiError> {
    let invalid = || ApiError::bad_request(BAD_BODY_VALUE).with_body_field("expectedVersion");
    let body = body.map_err(|_| ApiError::bad_request(BAD_BODY_VALUE))?;
    let mut deserializer = serde_json::Deserializer::from_slice(&body);
    let data = LifecycleCommandData::deserialize(&mut deserializer)
        .map_err(|error| invalid().with_detail(error.to_string()))?;
    deserializer
        .end()
        .map_err(|error| ApiError::bad_request(BAD_BODY_VALUE).with_detail(error.to_string()))?;
    i64::try_from(data.expected_version)
        .ok()
        .and_then(|value| ListingSourceStorageVersion::try_from(value).ok())
        .ok_or_else(|| invalid().with_detail("expectedVersion must be a positive version."))
}

fn not_configured() -> Response {
    ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
        .with_detail("Listing source lifecycle changes are not configured.")
        .into_response()
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl From<ListingSourceLifecycleError> for ApiError {
    fn from(error: ListingSourceLifecycleError) -> Self {
        match error {
            ListingSourceLifecycleError::AuthenticatedActorRequired => {
                ApiError::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            ListingSourceLifecycleError::Forbidden => {
                ApiError::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            ListingSourceLifecycleError::NotFound => ApiError::not_found(LISTING_SOURCE_NOT_FOUND)
                .with_detail("Listing source was not found."),
            ListingSourceLifecycleError::ConcurrencyConflict => {
                ApiError::conflict(LISTING_SOURCE_CONCURRENCY_CONFLICT)
                    .with_body_field("expectedVersion")
                    .with_detail("Listing source changed since expectedVersion was read.")
            }
            ListingSourceLifecycleError::TemporarilyUnavailable { .. }
            | ListingSourceLifecycleError::BeginTransactionFailed(_)
            | ListingSourceLifecycleError::CommitTransactionFailed(_) => {
                ApiError::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Listing source could not be changed right now.")
            }
            ListingSourceLifecycleError::InvalidPersistedState { .. }
            | ListingSourceLifecycleError::Internal { .. } => {
                ApiError::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Listing source lifecycle change failed internally.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::error::static_error;
    use axum::http::StatusCode;

    #[test]
    fn should_accept_only_one_positive_expected_version() {
        assert!(
            parse_expected_version(Ok(Bytes::from_static(br#"{"expectedVersion":3}"#))).is_ok()
        );
        for body in [
            &br#"{"expectedVersion":0}"#[..],
            br#"{"expectedVersion":9223372036854775808}"#,
            br#"{}"#,
            br#"{"expectedVersion":1,"reason":"ADMIN"}"#,
            br#"{"expectedVersion":1} {}"#,
            b"",
        ] {
            assert_eq!(
                StatusCode::BAD_REQUEST,
                parse_expected_version(Ok(Bytes::from_static(body)))
                    .map(|_| ())
                    .map_err(|error| error.into_response().status())
                    .err()
                    .unwrap_or(StatusCode::OK),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn should_map_lifecycle_failures_without_technical_details() {
        for (error, status) in [
            (
                ListingSourceLifecycleError::AuthenticatedActorRequired,
                StatusCode::UNAUTHORIZED,
            ),
            (
                ListingSourceLifecycleError::Forbidden,
                StatusCode::FORBIDDEN,
            ),
            (ListingSourceLifecycleError::NotFound, StatusCode::NOT_FOUND),
            (
                ListingSourceLifecycleError::ConcurrencyConflict,
                StatusCode::CONFLICT,
            ),
            (
                ListingSourceLifecycleError::TemporarilyUnavailable {
                    source: static_error("database down"),
                },
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                ListingSourceLifecycleError::InvalidPersistedState {
                    source: static_error("bad row"),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            assert_eq!(status, ApiError::from(error).into_response().status());
        }
    }

    #[test]
    fn should_send_no_store_on_every_response() {
        for response in [
            respond(Err(ListingSourceLifecycleError::NotFound)),
            no_store(not_configured()),
        ] {
            assert_eq!(
                Some("no-store"),
                response
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok())
            );
        }
    }
}
