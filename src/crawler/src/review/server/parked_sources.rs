//! The console's route for the ListingSources the review agents parked: the agents clear the park
//! labels that expired, so the next scope refresh crawls those shops again. The contract is in
//! `docs/crawler/operations.md` (review service).

use super::{ReviewServer, review_error};
use crate::review::http::{HttpResponse, ParsedRequest};
use crate::review::model::ReviewActor;
use serde_json::json;

/// Clears the agent park labels that expired.
pub(crate) const RETRY_PARKED: &str = "/api/parked-sources/retry";

impl ReviewServer {
    /// Answers `POST /api/parked-sources/retry`, or `None` for any other request.
    pub(super) async fn route_parked_sources(
        &self,
        request: &ParsedRequest<'_>,
        actor: ReviewActor,
    ) -> Option<HttpResponse> {
        if request.method != "POST" || request.path != RETRY_PARKED {
            return None;
        }
        Some(match self.repository.retry_parked_sources(actor).await {
            Ok(retried) => HttpResponse::json(200, &json!({ "retried": retried })),
            Err(error) => review_error(error),
        })
    }
}
