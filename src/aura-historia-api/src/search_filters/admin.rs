//! Read-only administrative routes over every user's search filters.
use super::util::{no_store, parse_search_filter_id, search_filter_response};
use crate::auth::protected_context;
use crate::error::{
    ApiError, BAD_QUERY_PARAMETER_VALUE, FORBIDDEN, INVALID_CREDENTIALS,
    SEARCH_FILTER_INTERNAL_ERROR, SEARCH_FILTER_NOT_FOUND, SEARCH_FILTER_TEMPORARILY_UNAVAILABLE,
};
use crate::state::AdminSearchFiltersState;
use aura_historia_contracts::saved_searches::{AdminSearchFilterPageData, AdminSearchFiltersQuery};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use search_filter_service::use_cases::AdminSearchFilterError;

pub fn router(state: AdminSearchFiltersState) -> Router {
    Router::new()
        .route("/v1/admin/search-filters", get(search_admin_search_filters))
        .route(
            "/v1/admin/search-filters/{user_search_filter_id}",
            get(get_admin_search_filter),
        )
        .layer(axum::middleware::map_response(
            |response: Response| async move { no_store(response) },
        ))
        .with_state(state)
}

async fn search_admin_search_filters(
    State(state): State<AdminSearchFiltersState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    let (context, _) = match protected_context(state.authenticator.as_ref(), &headers).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let request =
        crate::wire::from_query_str::<AdminSearchFiltersQuery>(raw.as_deref().unwrap_or_default())
            .map_err(|_| {
                ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE)
                    .with_query_field("query")
                    .with_detail("Invalid search filter directory query.")
            })
            .and_then(|query| query.into_request().map_err(ApiError::from));
    let request = match request {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    match state.search.execute(&context, request).await {
        Ok(page) => Json(AdminSearchFilterPageData::from(page)).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

async fn get_admin_search_filter(
    State(state): State<AdminSearchFiltersState>,
    headers: HeaderMap,
    Path(raw_search_filter_id): Path<String>,
) -> Response {
    let (context, _) = match protected_context(state.authenticator.as_ref(), &headers).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let search_filter_id = match parse_search_filter_id(&raw_search_filter_id) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match state.get.execute(&context, search_filter_id).await {
        Ok(details) => search_filter_response(StatusCode::OK, details),
        Err(error) => ApiError::from(error).into_response(),
    }
}

impl From<AdminSearchFilterError> for ApiError {
    fn from(error: AdminSearchFilterError) -> Self {
        match error {
            AdminSearchFilterError::AuthenticatedActorRequired => {
                Self::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            AdminSearchFilterError::Forbidden => {
                Self::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            AdminSearchFilterError::NotFound => {
                Self::not_found(SEARCH_FILTER_NOT_FOUND).with_detail("Search filter was not found.")
            }
            AdminSearchFilterError::InvalidPageSize => {
                Self::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("size")
            }
            AdminSearchFilterError::CursorScopeMismatch => {
                Self::bad_request(BAD_QUERY_PARAMETER_VALUE)
                    .with_query_field("searchAfter")
                    .with_detail("Cursor belongs to other filters or sort.")
            }
            error @ AdminSearchFilterError::TemporarilyUnavailable { .. } => {
                Self::service_unavailable(SEARCH_FILTER_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Search filter is temporarily unavailable.")
                    .with_cause(Box::new(error))
            }
            error @ (AdminSearchFilterError::InvalidPersistedState { .. }
            | AdminSearchFilterError::Internal { .. }) => {
                Self::internal_server_error(SEARCH_FILTER_INTERNAL_ERROR)
                    .with_detail("Search filter failed internally.")
                    .with_cause(Box::new(error))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use application::error::static_error;

    #[test]
    fn should_map_typed_failures_without_exposing_technical_details() {
        for (error, expected) in [
            (
                AdminSearchFilterError::AuthenticatedActorRequired,
                StatusCode::UNAUTHORIZED,
            ),
            (AdminSearchFilterError::Forbidden, StatusCode::FORBIDDEN),
            (AdminSearchFilterError::NotFound, StatusCode::NOT_FOUND),
            (
                AdminSearchFilterError::InvalidPageSize,
                StatusCode::BAD_REQUEST,
            ),
            (
                AdminSearchFilterError::CursorScopeMismatch,
                StatusCode::BAD_REQUEST,
            ),
            (
                AdminSearchFilterError::TemporarilyUnavailable {
                    source: static_error("private technical cause"),
                },
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                AdminSearchFilterError::InvalidPersistedState {
                    source: static_error("private technical cause"),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                AdminSearchFilterError::Internal {
                    source: static_error("private technical cause"),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let error = ApiError::from(error);
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("private technical cause")
            );
            assert_eq!(expected, error.into_response().status());
        }
    }
}
