//! The console's route by which the author proposes to narrow an over-broad URL pattern from the
//! product-schema review it works: `POST /api/reviews/{id}/url-pattern-exclusion` opens a
//! URL-pattern review whose candidate is the live pattern with the exclusion added. The contract
//! is in `docs/crawler/extraction-and-review.md` (narrowing the URL pattern).

use super::{ReviewServer, parse_review_id_with_suffix, review_error};
use crate::review::http::{HttpResponse, ParsedRequest};
use crate::review::model::ReviewActor;
use crate::review::repository::UrlPatternExclusionProposal;
use serde_json::json;

const URL_PATTERN_EXCLUSION_SUFFIX: &str = "/url-pattern-exclusion";

impl ReviewServer {
    pub(super) async fn route_url_pattern_exclusion(
        &self,
        request: &ParsedRequest<'_>,
        actor: ReviewActor,
    ) -> Option<HttpResponse> {
        if request.method != "POST"
            || !request.path.starts_with("/api/reviews/")
            || !request.path.ends_with(URL_PATTERN_EXCLUSION_SUFFIX)
        {
            return None;
        }
        let Some(review_id) =
            parse_review_id_with_suffix(request.path, URL_PATTERN_EXCLUSION_SUFFIX)
        else {
            return Some(HttpResponse::json(
                400,
                &json!({ "error": "invalid review id" }),
            ));
        };
        let proposal: UrlPatternExclusionProposal = match serde_json::from_str(request.body) {
            Ok(proposal) => proposal,
            Err(error) => {
                return Some(HttpResponse::json(
                    400,
                    &json!({ "error": error.to_string() }),
                ));
            }
        };
        Some(
            match self
                .repository
                .propose_url_pattern_exclusion(review_id, actor, &proposal)
                .await
            {
                Ok(proposed) => HttpResponse::json(200, &proposed),
                Err(error) => review_error(error),
            },
        )
    }
}
