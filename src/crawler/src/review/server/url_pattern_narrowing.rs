//! The console's routes by which the author narrows an over-broad URL pattern from the
//! product-schema review it works, or says why none fits: `POST
//! /api/reviews/{id}/url-pattern-exclusion` opens a URL-pattern review whose candidate is the live
//! pattern with the exclusion added, and `POST /api/reviews/{id}/no-url-pattern-exclusion`
//! records, on a review held for the non-product page loop, why no exclusion separates its pages
//! from the shop's products. The contract is in `docs/crawler/extraction-and-review.md`
//! (narrowing the URL pattern, non-product page loop).

use super::{ReviewServer, parse_review_id_with_suffix, review_error};
use crate::review::http::{HttpResponse, ParsedRequest};
use crate::review::model::ReviewActor;
use crate::review::repository::UrlPatternExclusionProposal;
use serde::Deserialize;
use serde_json::json;

const URL_PATTERN_EXCLUSION_SUFFIX: &str = "/url-pattern-exclusion";
const NO_URL_PATTERN_EXCLUSION_SUFFIX: &str = "/no-url-pattern-exclusion";

/// `POST /api/reviews/{id}/no-url-pattern-exclusion`: why no exclusion fits.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoUrlPatternExclusion {
    notes: String,
}

impl ReviewServer {
    pub(super) async fn route_no_url_pattern_exclusion(
        &self,
        request: &ParsedRequest<'_>,
        actor: ReviewActor,
    ) -> Option<HttpResponse> {
        if request.method != "POST"
            || !request.path.starts_with("/api/reviews/")
            || !request.path.ends_with(NO_URL_PATTERN_EXCLUSION_SUFFIX)
        {
            return None;
        }
        let Some(review_id) =
            parse_review_id_with_suffix(request.path, NO_URL_PATTERN_EXCLUSION_SUFFIX)
        else {
            return Some(HttpResponse::json(
                400,
                &json!({ "error": "invalid review id" }),
            ));
        };
        let record: NoUrlPatternExclusion = match serde_json::from_str(request.body) {
            Ok(record) => record,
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
                .record_no_url_pattern_exclusion(review_id, actor, &record.notes)
                .await
            {
                Ok(()) => HttpResponse::json(200, &json!({ "ok": true })),
                Err(error) => review_error(error),
            },
        )
    }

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
