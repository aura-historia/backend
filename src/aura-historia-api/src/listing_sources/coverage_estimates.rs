//! Admin routes for the estimated number of eligible providers per country and type.
use crate::{
    auth::protected_context,
    error::{
        ApiError, BAD_BODY_VALUE, BAD_PATH_PARAMETER_VALUE, FORBIDDEN, INVALID_CREDENTIALS,
        LISTING_SOURCE_COVERAGE_ESTIMATE_NOT_FOUND, LISTING_SOURCE_INTERNAL_ERROR,
        LISTING_SOURCE_TEMPORARILY_UNAVAILABLE,
    },
    state::CoverageEstimatesState,
};
use application::operation_context::OperationContext;
use aura_historia_contracts::listing_sources::coverage_estimates::{
    CoverageEstimateInputError, ListingSourceCoverageEstimateCollectionData,
    ListingSourceCoverageEstimateData, PutListingSourceCoverageEstimateData, parse_country,
    parse_listing_source_type,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use listing_source_service::use_cases::coverage_estimates::{
    CoverageEstimateError, CoverageEstimateRemoval,
};

impl From<CoverageEstimateError> for ApiError {
    fn from(error: CoverageEstimateError) -> Self {
        match error {
            CoverageEstimateError::AuthenticationRequired => {
                Self::unauthorized(INVALID_CREDENTIALS)
                    .with_header_field("Authorization")
                    .with_detail("Bearer token is required.")
            }
            CoverageEstimateError::Forbidden => {
                Self::forbidden(FORBIDDEN).with_detail("Operation is not permitted.")
            }
            CoverageEstimateError::NotFound => {
                Self::not_found(LISTING_SOURCE_COVERAGE_ESTIMATE_NOT_FOUND)
                    .with_detail("No coverage estimate exists for this country and type.")
            }
            CoverageEstimateError::TemporarilyUnavailable { .. }
            | CoverageEstimateError::Transaction(_) => {
                Self::service_unavailable(LISTING_SOURCE_TEMPORARILY_UNAVAILABLE)
                    .with_detail("Coverage estimates are temporarily unavailable.")
            }
            CoverageEstimateError::InvalidPersistedState { .. }
            | CoverageEstimateError::Internal { .. } => {
                Self::internal_server_error(LISTING_SOURCE_INTERNAL_ERROR)
                    .with_detail("Coverage estimates failed internally.")
            }
        }
    }
}

fn input_error(error: &CoverageEstimateInputError) -> ApiError {
    let api_error = match error {
        CoverageEstimateInputError::Country(_) => {
            ApiError::bad_request(BAD_PATH_PARAMETER_VALUE).with_path_field("country")
        }
        CoverageEstimateInputError::ListingSourceType(_) => {
            ApiError::bad_request(BAD_PATH_PARAMETER_VALUE).with_path_field("listingSourceType")
        }
        CoverageEstimateInputError::Estimate(_)
        | CoverageEstimateInputError::Empty(_)
        | CoverageEstimateInputError::Note(_) => ApiError::bad_request(BAD_BODY_VALUE),
    };
    api_error.with_detail(error.to_string())
}

async fn authenticate(
    state: &CoverageEstimatesState,
    headers: &HeaderMap,
) -> Result<OperationContext, Response> {
    protected_context(state.authenticator.as_ref(), headers)
        .await
        .map(|(context, _)| context)
        .map_err(|response| *response)
}

pub async fn list(State(state): State<CoverageEstimatesState>, headers: HeaderMap) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    match state.list.execute(&context).await {
        Ok(estimates) => {
            Json(ListingSourceCoverageEstimateCollectionData::from(estimates)).into_response()
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}

pub async fn replace(
    State(state): State<CoverageEstimatesState>,
    Path(raw_country): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let country = match parse_country(&raw_country) {
        Ok(country) => country,
        Err(error) => return input_error(&error).into_response(),
    };
    let Ok(data) = serde_json::from_str::<PutListingSourceCoverageEstimateData>(&body) else {
        return ApiError::bad_request(BAD_BODY_VALUE)
            .with_detail("Invalid coverage estimate input.")
            .into_response();
    };
    let command = match data.into_command(country) {
        Ok(command) => command,
        Err(error) => return input_error(&error).into_response(),
    };
    match state.replace.execute(&context, command).await {
        Ok(details) => Json(ListingSourceCoverageEstimateData::from(details)).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

pub async fn remove_country(
    State(state): State<CoverageEstimatesState>,
    Path(raw_country): Path<String>,
    headers: HeaderMap,
) -> Response {
    let removal = parse_country(&raw_country).map(CoverageEstimateRemoval::Country);
    remove(state, headers, removal).await
}

pub async fn remove_type(
    State(state): State<CoverageEstimatesState>,
    Path((raw_country, raw_type)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let removal = parse_country(&raw_country).and_then(|country| {
        parse_listing_source_type(&raw_type)
            .map(|listing_source_type| CoverageEstimateRemoval::Type(country, listing_source_type))
    });
    remove(state, headers, removal).await
}

async fn remove(
    state: CoverageEstimatesState,
    headers: HeaderMap,
    removal: Result<CoverageEstimateRemoval, CoverageEstimateInputError>,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let removal = match removal {
        Ok(removal) => removal,
        Err(error) => return input_error(&error).into_response(),
    };
    match state.remove.execute(&context, removal).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
