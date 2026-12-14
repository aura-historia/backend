//! The approval guard's dry run of a URL pattern an agent or a human only proposes for a URL-pattern
//! review, without staging it (`POST /api/reviews/{id}/url-pattern-check`): which checks an agent
//! approval of it would fail on the review's stored sample, and which sample URLs it decides
//! otherwise than the review's candidate, so the reviewer agent can test a repair before it asks
//! for one. The contract is in `docs/crawler/extraction-and-review.md` (approval guard).

use crate::network::policy::url_on_crawl_host;
use crate::review::approval_guard::FailedApprovalCheck;
use crate::review::model::UrlPatternDecision;
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::utils::url::CrawledUrl;
use serde::{Deserialize, Serialize};
use url::Url;

/// A `PATTERN` decision proposed for a URL-pattern review, as the request names it, with the
/// pattern it compiles to: a decision without a pattern, or one that does not compile, is no
/// proposal.
#[derive(Debug, Clone)]
pub struct UrlPatternProposal {
    decision: UrlPatternDecision,
    pattern: ProductUrlPattern,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlPatternProposalPayload {
    decision: UrlPatternDecision,
}

impl UrlPatternProposal {
    pub fn new(decision: UrlPatternDecision) -> Result<Self, String> {
        match decision.candidate_pattern() {
            Ok(Some(pattern)) => Ok(Self { decision, pattern }),
            Ok(None) => Err("only a PATTERN decision can be checked".to_owned()),
            Err(error) => Err(format!("the pattern does not compile: {error}")),
        }
    }

    pub fn decision(&self) -> &UrlPatternDecision {
        &self.decision
    }

    pub fn pattern(&self) -> &ProductUrlPattern {
        &self.pattern
    }
}

impl<'de> Deserialize<'de> for UrlPatternProposal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let payload = UrlPatternProposalPayload::deserialize(deserializer)?;
        Self::new(payload.decision).map_err(serde::de::Error::custom)
    }
}

/// The most sample URLs a proposal check names that the proposal decides otherwise than the
/// candidate, so the answer stays inside an agent's tool answer.
pub const MAX_CHANGED_SAMPLE_URLS: usize = 50;

/// What a proposed pattern would do, as the console answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UrlPatternProposalChecks {
    /// The checks an agent approval of the proposal would fail, the fetch-free ones: the
    /// proposal is not staged, so no sample URL it takes was fetched for it, and where its URLs
    /// redirect counts only once the author stages it and `check_approval` reads it.
    pub failed_checks: Vec<FailedApprovalCheck>,
    /// The sample URLs on the crawl host of the review's ListingSource, the ones the guard counts.
    pub sample_total: usize,
    /// Of them, those the proposal takes.
    pub taken_total: usize,
    /// Of them, those the proposal decides otherwise than the review's candidate.
    pub changed_total: usize,
    /// The first [`MAX_CHANGED_SAMPLE_URLS`] of those, in sample order.
    pub changed: Vec<ChangedSampleUrl>,
}

/// A sample URL the proposal decides otherwise than the candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedSampleUrl {
    pub url: String,
    /// Whether the proposal takes it; the candidate does the opposite.
    pub taken: bool,
}

/// The dry run of `proposal` on the review's `sample` of crawled URLs on the crawl host `domain`,
/// against the review's `candidate` pattern (`None` for a candidate without one, which takes no
/// URL), with the guard's `failed_checks` of the proposal. A check that needs a fetch the proposal
/// never had is no evidence and left out.
pub fn proposal_checks(
    proposal: &ProductUrlPattern,
    candidate: Option<&ProductUrlPattern>,
    domain: &str,
    sample: &[String],
    failed_checks: Vec<FailedApprovalCheck>,
) -> UrlPatternProposalChecks {
    let mut sample_total = 0;
    let mut taken_total = 0;
    let mut changed: Vec<ChangedSampleUrl> = Vec::new();
    let mut changed_total = 0;
    for (raw, url) in sample
        .iter()
        .filter_map(|raw| Url::parse(raw).ok().map(|url| (raw, url)))
        .filter(|(_, url)| url_on_crawl_host(url, domain))
    {
        sample_total += 1;
        let crawled = CrawledUrl::new(url);
        let taken = crawled.matches_pattern(proposal);
        taken_total += usize::from(taken);
        let taken_now = candidate.is_some_and(|pattern| crawled.matches_pattern(pattern));
        if taken != taken_now {
            changed_total += 1;
            if changed.len() < MAX_CHANGED_SAMPLE_URLS {
                changed.push(ChangedSampleUrl {
                    url: raw.clone(),
                    taken,
                });
            }
        }
    }
    UrlPatternProposalChecks {
        failed_checks: failed_checks
            .into_iter()
            // The dry run fetches nothing: only a staged candidate's pages are fetched, read for
            // its markup, surveyed under its listing-row rule and read under its product page
            // selector, so what a fetch has not yet read, or what a failed fetch kept it from
            // reading, says nothing of the proposal.
            .filter(|check| {
                !matches!(
                    check,
                    FailedApprovalCheck::SampleRedirectsNotFetched { .. }
                        | FailedApprovalCheck::ProductMarkupNotShown { .. }
                        | FailedApprovalCheck::ListingRowsNotSurveyed { .. }
                        | FailedApprovalCheck::ProductPageSelectorNotRead { .. }
                        | FailedApprovalCheck::ProductPageSelectorHomepageNotFetched { .. }
                        | FailedApprovalCheck::ProductPageSelectorProbesNotFetched { .. }
                )
            })
            .collect(),
        sample_total,
        taken_total,
        changed_total,
        changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::classification::product_url_pattern::UrlPatternMatching;

    fn pattern(value: &str) -> ProductUrlPattern {
        ProductUrlPattern::parse_matching(value, UrlPatternMatching::PathAndQueryFullMatch)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    fn sample() -> Vec<String> {
        [
            "https://shop.example/dining-chairs/eames-chair",
            "https://www.shop.example/glassware/glas-tray",
            "https://shop.example/about-us",
            "https://other.example/dining-chairs/eames-chair",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    #[test]
    fn should_take_only_a_pattern_that_compiles_as_a_proposal() {
        let proposal = |decision: serde_json::Value| {
            serde_json::from_value::<UrlPatternProposal>(
                serde_json::json!({ "decision": decision }),
            )
        };

        assert!(
            proposal(serde_json::json!({ "type": "PATTERN", "value": "^/item/[^/?#]+$", "matching": "PATH_AND_QUERY_FULL_MATCH" }))
                .is_ok()
        );
        for decision in [
            serde_json::json!({ "type": "NO_PATTERN" }),
            serde_json::json!({ "type": "UNDECIDED" }),
            serde_json::json!({ "type": "PATTERN", "value": "^/item/(" }),
        ] {
            assert!(proposal(decision.clone()).is_err(), "{decision}");
        }
    }

    #[test]
    fn should_count_the_crawl_host_s_sample_and_name_what_the_proposal_decides_otherwise() {
        let checks = proposal_checks(
            &pattern("^/(?:dining-chairs|glassware)/[^/?#]+$"),
            Some(&pattern("^/dining-chairs/[^/?#]+$")),
            "shop.example",
            &sample(),
            Vec::new(),
        );

        assert_eq!(checks.sample_total, 3);
        assert_eq!(checks.taken_total, 2);
        assert_eq!(checks.changed_total, 1);
        assert_eq!(
            checks.changed,
            vec![ChangedSampleUrl {
                url: "https://www.shop.example/glassware/glas-tray".to_owned(),
                taken: true,
            }]
        );
    }

    #[test]
    fn should_leave_out_the_fetch_checks_a_proposal_had_no_fetch_for_when_it_checks_a_proposal() {
        let checks = proposal_checks(
            &pattern("^/[^/?#]+/[^/?#]+$"),
            None,
            "shop.example",
            &sample(),
            vec![
                FailedApprovalCheck::PatternTakesProbePaths {
                    paths: vec!["/aurahistoriaprobe/aurahistoriaprobe"],
                },
                FailedApprovalCheck::SampleRedirectsNotFetched { probe_urls: 2 },
                FailedApprovalCheck::ListingRowsNotSurveyed { probe_urls: 2 },
                FailedApprovalCheck::ProductPageSelectorNotRead { probe_urls: 2 },
                FailedApprovalCheck::ProductPageSelectorHomepageNotFetched {
                    homepage: "https://shop.example/".to_owned(),
                },
                FailedApprovalCheck::ProductPageSelectorProbesNotFetched {
                    shown: 0,
                    failed: 2,
                    probe_urls: 2,
                },
            ],
        );

        assert_eq!(
            checks.failed_checks,
            vec![FailedApprovalCheck::PatternTakesProbePaths {
                paths: vec!["/aurahistoriaprobe/aurahistoriaprobe"],
            }]
        );
        assert_eq!(
            checks.changed_total, 2,
            "the candidate without a pattern takes none"
        );
    }
}
