use crate::{
    auth::protected_context,
    error::{ApiError, BAD_QUERY_PARAMETER_VALUE},
    state::PartyLocationsState,
};
use aura_historia_contracts::party_locations::managed_parties::{
    ManagedPartiesPageData, ManagedPartiesQuery,
};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};

/// `GET /v1/me/parties`: Parties whose locations the caller may manage, and why.
pub async fn list(
    State(state): State<PartyLocationsState>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    let (context, _) = match protected_context(state.authenticator.as_ref(), &headers).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let request =
        crate::wire::from_query_str::<ManagedPartiesQuery>(raw.as_deref().unwrap_or_default())
            .map_err(|_| ApiError::bad_request(BAD_QUERY_PARAMETER_VALUE).with_query_field("query"))
            .and_then(|query| query.into_request().map_err(ApiError::from));
    let request = match request {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    match state.list_managed.execute(&context, request).await {
        Ok(result) => Json(ManagedPartiesPageData::from(result)).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
