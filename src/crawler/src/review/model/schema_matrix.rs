use super::{
    CrawlerReviewPage, LinkIdentity, PageSignals, RemovedPageTemplateMatch,
    SchemaCandidateEvaluation,
};
use crate::review::captured_identity_sample::CapturedIdentitySample;
use crate::review::page_coverage::{PageCoverage, page_coverages};
use crate::review::row_identity_sweep::SharedRowIdentity;
use crate::scraper::plausibility::capturable_identity;
use crate::{CrawlerReviewId, CrawlerReviewPageId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use time::OffsetDateTime;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaMatrix {
    pub review_id: Option<CrawlerReviewId>,
    /// The name of the review's ListingSource, which the cross-page checks look for in titles;
    /// `None` for a matrix of the pages schema generation was given and one stored before the
    /// check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_source_name: Option<String>,
    pub candidates: Vec<SchemaCandidateEvaluation>,
    /// The review pages the candidate's removed-page templates match; empty without templates.
    #[serde(default)]
    pub removed_page_matches: Vec<RemovedPageTemplateMatch>,
    /// What each evaluated page shows that a schema should capture; empty for a matrix stored
    /// before the signals, which the approval guard treats as outdated.
    #[serde(default)]
    pub page_signals: Vec<PageSignals>,
    /// What the server evaluated when it evaluated this matrix on the review's live pages;
    /// `None` for a matrix of the pages schema generation was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_evaluation: Option<LiveMatrixEvaluation>,
}

impl SchemaMatrix {
    /// The schema matrix a review's validation summary stores, `None` when it stores none, or the
    /// decoding error of one that no longer decodes, such as a matrix stored before a later check.
    pub fn stored_in(
        validation_summary: &serde_json::Value,
    ) -> Option<Result<Self, serde_json::Error>> {
        let stored = validation_summary.get("schema_matrix")?;
        Some(serde_json::from_value(stored.clone()))
    }

    /// The review pages whose listing was captured under its URL hash, each with the one identity
    /// the schemas that apply to the page read from it ([`UrlHashReviewPage::read_identity`]).
    pub fn url_hash_review_page_reads(&self) -> Vec<(&UrlHashReviewPage, String)> {
        self.live_evaluation
            .iter()
            .flat_map(|evaluation| &evaluation.url_hash_review_pages)
            .filter_map(|page| Some((page, page.read_identity.clone()?)))
            .collect()
    }

    /// Records on each URL-hash review page of the live evaluation the one identity the schemas
    /// that apply to the page read from it, so the console and the agents' view name the same
    /// pages. A page they read no identity from is left without, as is one they read several
    /// from, which the identity agreement check reports.
    pub fn record_url_hash_reads(&mut self) {
        let Some(evaluation) = &mut self.live_evaluation else {
            return;
        };
        for page in &mut evaluation.url_hash_review_pages {
            let identities: BTreeSet<String> = self
                .candidates
                .iter()
                .flat_map(|candidate| &candidate.pages)
                .filter(|evaluation| evaluation.url == page.url && evaluation.apply_ok)
                .filter_map(|evaluation| evaluation.extracted.as_ref())
                .filter_map(|raw| capturable_identity(&raw.source_listing_id))
                .collect();
            let mut identities = identities.into_iter();
            page.read_identity = match (identities.next(), identities.next()) {
                (Some(identity), None) => Some(identity),
                _ => None,
            };
        }
    }
}

/// What a live schema matrix evaluated: the review's candidate at `candidate_version`, as the
/// product-schema configuration that approving it would have made live, on the review pages as
/// the shop served them from `fetched_at` on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveMatrixEvaluation {
    pub candidate_version: i64,
    /// SHA-256 of the schema list and removed-page templates the matrix evaluated, so an approval
    /// can tell whether it would make exactly those live.
    pub configuration_sha256: String,
    /// When the first review page was fetched.
    #[serde(with = "time::serde::rfc3339")]
    pub fetched_at: OffsetDateTime,
    /// What the schemas derive from a sample of the ListingSource's captured product URLs
    /// outside the review pages; `None` for a matrix stored before the sample, which the approval
    /// guard treats as outdated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_identity_sample: Option<CapturedIdentitySample>,
    /// The review pages whose listing was captured under the hash of its URL, because its page
    /// showed no identity then. The listing keeps that hash, so the identity a schema reads from
    /// the page now is no identity agreement finding; it is listed apart instead. Empty in a
    /// matrix stored before the list, whose findings still compare the hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_hash_review_pages: Vec<UrlHashReviewPage>,
    /// On a ListingSource whose items are listing rows, the identities the schemas derive from
    /// rows of the review pages' listing pages that show different items
    /// ([`row_identity_sweep`](crate::review::row_identity_sweep)); empty elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_row_identities: Vec<SharedRowIdentity>,
}

/// A review page whose listing was captured under the hash of its URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlHashReviewPage {
    /// The review page's URL, as the matrix's page evaluations name it.
    pub url: String,
    /// The URL hash the listing was captured under and keeps.
    pub captured_identity: String,
    /// The one identity the schemas that apply to the page read from it, recorded with the
    /// matrix ([`SchemaMatrix::record_url_hash_reads`]); `None` when they read none or several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_identity: Option<String>,
}

impl LiveMatrixEvaluation {
    /// Whether an identity that is a URL or path keeps the evaluated candidate out of an agent's
    /// approval: it does unless the captured-identity sample shows the ListingSource's listings
    /// captured under such identities, which the candidate keeps deriving. So a URL identity stays
    /// approvable where it is already the listings' identity, and no source starts using one.
    pub(crate) fn link_identity(&self) -> LinkIdentity {
        match &self.captured_identity_sample {
            Some(sample) if sample.keeps_captured_link_identities() => LinkIdentity::Captured,
            _ => LinkIdentity::Blocks,
        }
    }
}

/// A review's schema matrix as the review API answers it: the matrix, and the review pages it
/// did not evaluate, which count as not covered until the next evaluation.
#[derive(Debug, Clone, Serialize)]
pub struct ReviewSchemaMatrix {
    #[serde(flatten)]
    pub matrix: SchemaMatrix,
    pub not_evaluated_pages: Vec<CrawlerReviewPageId>,
}

impl ReviewSchemaMatrix {
    /// `matrix` with the review's current `pages` it did not evaluate.
    pub fn of(matrix: SchemaMatrix, pages: &[CrawlerReviewPage]) -> Self {
        let not_evaluated_pages = page_coverages(Some(&matrix), pages)
            .into_iter()
            .filter(|(_, coverage)| *coverage == PageCoverage::NotEvaluated)
            .map(|(page, _)| page.review_page_id)
            .collect();
        Self {
            matrix,
            not_evaluated_pages,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The console and the agents' view name the URL-hash review pages from what the matrix
    /// records, so a page whose schemas read one capturable identity carries it, and one they read
    /// none from carries none.
    #[test]
    fn should_record_the_one_identity_read_from_a_url_hash_review_page() {
        let page = |url: &str, identity: &str| {
            json!({
                "page_reference": { "kind": "persisted", "review_page_id": crate::CrawlerReviewPageId::new().to_string() },
                "url": url, "role": "PRIMARY", "apply_ok": true,
                "extracted": {
                    "source_listing_id": identity, "title": "Sessel", "description": [],
                    "price": null, "price_estimate_min": null, "price_estimate_max": null,
                    "state": null, "images": [], "raw_attributes": {},
                },
                "error": null, "plausibility_findings": [], "cross_page_findings": [],
                "identity_agreement_findings": [], "fields": [],
            })
        };
        let mut matrix: SchemaMatrix = serde_json::from_value(json!({
            "review_id": null,
            "candidates": [{ "schema_index": 0, "pages": [
                page("https://shop.example/sessel", "11067"),
                page("https://shop.example/lampe", "  "),
            ]}],
            "live_evaluation": {
                "candidate_version": 3, "configuration_sha256": "x",
                "fetched_at": "2026-12-03T12:00:00Z",
                "url_hash_review_pages": [
                    { "url": "https://shop.example/sessel", "captured_identity": "9f2c" },
                    { "url": "https://shop.example/lampe", "captured_identity": "4b1a" },
                ],
            },
        }))
        .unwrap();

        matrix.record_url_hash_reads();

        let reads: Vec<(&str, String)> = matrix
            .url_hash_review_page_reads()
            .into_iter()
            .map(|(page, identity)| (page.url.as_str(), identity))
            .collect();
        assert_eq!(reads, [("https://shop.example/sessel", "11067".to_owned())]);
    }
}
