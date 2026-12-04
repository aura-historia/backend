//! The console's dry run of a URL pattern proposed for a pending URL-pattern review (`POST
//! /api/reviews/{id}/url-pattern-check`): the approval guard's checks and the sample URLs it
//! decides otherwise than the candidate, without staging it. It changes and fetches nothing, so
//! every reader of the console, both agents included, may call it. The contract is in
//! `docs/crawler/extraction-and-review.md` (approval guard).

use super::{ReviewServer, parse_review_id_with_suffix, review_error};
use crate::review::http::{HttpResponse, ParsedRequest};
use crate::review::url_pattern_proposal::UrlPatternProposal;
use serde_json::json;

const URL_PATTERN_CHECK_SUFFIX: &str = "/url-pattern-check";

impl ReviewServer {
    pub(super) async fn route_url_pattern_check(
        &self,
        request: &ParsedRequest<'_>,
    ) -> Option<HttpResponse> {
        if request.method != "POST"
            || !request.path.starts_with("/api/reviews/")
            || !request.path.ends_with(URL_PATTERN_CHECK_SUFFIX)
        {
            return None;
        }
        let Some(review_id) = parse_review_id_with_suffix(request.path, URL_PATTERN_CHECK_SUFFIX)
        else {
            return Some(HttpResponse::json(
                400,
                &json!({ "error": "invalid review id" }),
            ));
        };
        let proposal: UrlPatternProposal = match serde_json::from_str(request.body) {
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
                .url_pattern_proposal_checks(review_id, &proposal)
                .await
            {
                Ok(checks) => HttpResponse::json(200, &checks),
                Err(error) => review_error(error),
            },
        )
    }
}
