use crate::review::agent_decisions::{AgentDecisionPolicy, AgentRounds};
use crate::review::approval_guard::FailedApprovalCheck;
use crate::review::model::*;
use crate::review::page_coverage::ReviewPageCoverage;
use crate::scraper::css_selector::product_schema::{
    ListingSourceProductSchema, ProductCssSelectorSchema,
};
use crate::scraper::css_selector::product_schema_repository::{
    ListingSourceProductSchemaRepository, ListingSourceProductSchemaRepositoryImpl,
};
use crate::scraper::css_selector::removed_page_schema_repository::{
    RemovedPageSchemaRepository, RemovedPageSchemaRepositoryImpl,
};
use crate::scraper::css_selector::rule::ExtractionRule;
use crate::scraper::scraper_service::extraction::manual_schema_review::MANUAL_SCHEMA_REASON;
use crate::scraper::scraper_service::pipeline::scrape_product::{
    Redirect, is_redirect_to_non_product_page,
};
use crate::spider::classification::listing_rows::listing_rows_from_persisted;
use crate::spider::classification::product_url_pattern::{
    ProductUrlPattern, ProductUrlPatternError, UrlPatternMatching,
};
use crate::spider::classification::url_classifier::UrlClassifier;
use crate::{CrawlerReviewId, CrawlerReviewPageId, CrawlerReviewUrlId};
use listing_source_core::ListingSourceId;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::time::Duration;
use time::OffsetDateTime;
use tracing::debug;
use url::Url;

mod classifier_rejection;
mod crawl_resumption;
mod final_round;
mod human_edit;
mod inspected_pages;
mod live_matrix;
mod mass_removal_confirmation;
mod no_sold_page;
mod non_product_loop;
mod not_product_pages;
mod pending_reviews;
mod rearm;
mod rejected_pages;
mod repair_rounds;
mod restore;
mod review_cap;
mod review_events;
mod review_log;
mod review_source;
mod reviewer_page_url;
mod revocation;
mod sample_labels;
mod sample_redirects;
pub use sample_redirects::{RedirectProbes, SampleFetch};
mod schema_audit;
mod schema_payload;
mod sitemap_sections;
mod source_label;
mod source_park;
mod source_terms;
mod url_pattern_narrowing;
mod url_pattern_proposal;
mod url_pattern_sample;
mod verdicts;

pub use classifier_rejection::ClassifierRejectionRefusal;
pub(crate) use classifier_rejection::{classifiable_review, classifier_rejection_event};
pub use crawl_resumption::CrawlResumption;
pub use human_edit::{HUMAN_EDIT_PAGES, HUMAN_EDIT_REASON};
pub(crate) use human_edit::{held_for_human_edit, human_edit_hold_event};
pub use live_matrix::{CandidateProposal, EvaluatedSchemaMatrix};
pub use mass_removal_confirmation::MassRemovalConfirmation;
pub(crate) use non_product_loop::{held_for_non_product_loop, non_product_loop_hold_event};
pub use pending_reviews::PendingReviewQuery;
pub(crate) use rejected_pages::RejectedPages;
pub use review_source::MAX_EVALUATED_URLS;
pub use sample_labels::{MAX_SAMPLE_LABEL_REASON_CHARS, MAX_SAMPLE_LABELS};
pub use schema_audit::{
    InvalidSchemaAuditRequestNote, SchemaAuditOpening, SchemaAuditRequestNote, SchemaAuditReview,
    SchemaAuditSource,
};
pub(crate) use schema_audit::{audit_findings_of, audit_request_note_of};
pub use schema_payload::ProductSchemaCandidateFailure;
pub use source_park::MAX_PARK_RETRIES_PER_CALL;
pub(crate) use source_terms::{TERMS_RETRY_DUE, agent_final_round_due};
pub use url_pattern_narrowing::{
    MAX_EXCLUSION_CHARS, ProposedUrlPatternNarrowing, URL_PATTERN_NARROWING_REASON,
    UrlPatternExclusionProposal,
};
pub use verdicts::Approval;

use non_product_loop::NonProductLoop;
use review_cap::{ReviewCapPark, park_at_review_cap};
use review_events::{
    ReviewMutation, commit_with_event, fetch_review_events, fetch_review_events_since,
};
use review_log::{ReviewLogEntry, log_committed_review, log_committed_source};

use crate::review::source_url::is_review_source_url;
use no_sold_page::{MAX_CHECKED_URLS, MAX_NO_SOLD_PAGE_NOTE_CHARS, MIN_CHECKED_URLS};
use not_product_pages::MAX_NOT_PRODUCT_REASON_CHARS;
use repair_rounds::refuse_agent_while_human_required;
pub(crate) use repair_rounds::{
    after_last_human_event, agent_repair_rounds, agent_round_binds, agent_rounds_of_review,
    final_round_of_review, final_round_started_at, handed_review_to_human, review_waits_for_human,
};
use reviewer_page_url::{ReviewPageIdentity, reviewer_page_url, without_credentials};
use schema_payload::{
    ProductSchemaCandidateEdit, ProductSchemaReviewCandidate, holds_live_schemas,
    update_schema_field_payload, validate_product_schemas,
};
use url_pattern_sample::{
    CandidateClassification, candidate_product_count, pattern_takes, reclassify_sample,
    refresh_sample,
};

#[derive(Debug, thiserror::Error)]
pub enum ReviewRepositoryError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Pattern(#[from] ProductUrlPatternError),
    /// Collapsing stored URLs onto their current spelling failed.
    #[error(transparent)]
    StoredUrls(
        #[from] crate::spider::classification::url_metadata_repository::UrlMetadataRepositoryError,
    ),
    #[error("review not found: {0}")]
    NotFound(CrawlerReviewId),
    #[error("ListingSource not found: {0}")]
    ListingSourceNotFound(ListingSourceId),
    /// A schema audit was requested for a ListingSource the audit cannot take, as the text says.
    #[error("ListingSource {0} cannot be audited: {1}")]
    SchemaAuditNotPossible(ListingSourceId, &'static str),
    #[error("only a human opens a review to edit a ListingSource's live configuration")]
    HumanEditNeedsHuman,
    /// A human asked to edit live configuration the ListingSource cannot have reviewed, as the
    /// text says.
    #[error("ListingSource {0} has nothing to edit there: {1}")]
    HumanEditNotPossible(ListingSourceId, &'static str),
    #[error("review {0} is not pending review")]
    NotPending(CrawlerReviewId),
    #[error(
        "review {0} is not pending review; the review agents change only pending reviews and leave decided ones to a human"
    )]
    AgentMayChangeOnlyPendingReviews(CrawlerReviewId),
    #[error(
        "the reviewer agent changes no candidate: candidate and schema-field edits, removed-page declarations, sample labels and review pages are the author agent's or a human's"
    )]
    ReviewerMayNotChangeCandidates,
    #[error(
        "the author agent neither approves nor rejects; the reviewer agent or a human decides what it staged"
    )]
    AuthorMayNotDecide,
    #[error("a needs-repair verdict needs a note saying what to repair")]
    MissingRepairNote,
    #[error(
        "a hand-over to a human needs a note saying why the agent cannot take the review further"
    )]
    MissingHandoverNote,
    #[error("only a review agent hands a review to a human; a human changes or judges it instead")]
    OnlyAgentsHandOver,
    #[error(
        "the reviewer agent hands no review to a human; it gives a verdict, and the review agent runner hands a review over with the author agent's token"
    )]
    ReviewerMayNotHandOver,
    #[error(
        "only the author agent starts the agents' final round; a human changes or judges the review instead"
    )]
    FinalRoundNeedsAuthorAgent,
    #[error(
        "review {0} gets no final round now: it does not wait for a human, or its final round already ran within the round window"
    )]
    FinalRoundNotDue(CrawlerReviewId),
    #[error(
        "review {0}'s candidate changes or drops its ListingSource's live listing-row rule, which only a human may, so no agent labels the source on it"
    )]
    ListingRowChangeNeedsHuman(CrawlerReviewId),
    #[error(
        "an agent labels AGENTS_UNRESOLVED only in the agents' final round, which review {0} has not started"
    )]
    FinalRoundOnlyLabel(CrawlerReviewId),
    #[error(
        "a review agent labels a ListingSource only with a note naming the evidence: what it read and why the crawler should not crawl the shop"
    )]
    AgentSourceLabelNeedsNote,
    #[error(
        "the label {label} names another approach than the {artifact_type} review it is set on: label a URL-pattern review URL_PATTERN_APPROACH_NOT_APPLICABLE and a product-schema review PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE"
    )]
    SourceLabelDoesNotFitReview {
        label: &'static str,
        artifact_type: String,
    },
    #[error(transparent)]
    InvalidSourceLabel(#[from] crate::review::model::SourceLabelError),
    #[error("a human labelled ListingSource {0}; only a human replaces it")]
    HumanLabelStands(ListingSourceId),
    #[error(
        "ListingSource {0} is labelled TERMS_DISALLOWED by its terms decision; only a human replaces it"
    )]
    TermsLabelStands(ListingSourceId),
    #[error(
        "ListingSource {0} has a terms decision the agents do not decide again yet; only a human decides it again or clears it"
    )]
    TermsAlreadyDecided(ListingSourceId),
    #[error(
        "ListingSource {0} is not admitted to crawling by the scope, or has no crawl root, so there are no terms to decide"
    )]
    SourceNotInCrawlScope(ListingSourceId),
    #[error(
        "a review agent does not label TERMS_DISALLOWED on a review: only the terms check sets it, with the clause it read"
    )]
    TermsCheckOnlyLabel,
    #[error("only a human records the verdict {0}")]
    TermsVerdictHumanOnly(&'static str),
    #[error(
        "a record that no sold or unavailable page was found names between {MIN_CHECKED_URLS} and {MAX_CHECKED_URLS} distinct pages of the ListingSource that were checked"
    )]
    NoSoldPageUrlCount,
    #[error(
        "a review agent's record that no sold or unavailable page was found names only pages it inspected for this review since a human last acted on it, and no agent inspected {}; open each with inspect_page first, or leave it out",
        .0.join(", ")
    )]
    NoSoldPageUrlsNotInspected(Vec<String>),
    #[error(
        "a record that no sold or unavailable page was found needs notes of at most {MAX_NO_SOLD_PAGE_NOTE_CHARS} characters saying how the pages were searched"
    )]
    InvalidNoSoldPageNote,
    #[error(
        "a withdrawal of a record that no sold or unavailable page was found needs notes of 1 to {MAX_NO_SOLD_PAGE_NOTE_CHARS} characters saying why the record no longer holds"
    )]
    InvalidNoSoldPageWithdrawalNote,
    #[error(
        "review {0} holds no standing record that no sold or unavailable page was found: none was recorded since a human last acted on it, or it was withdrawn"
    )]
    NoSoldPageRecordToWithdraw(CrawlerReviewId),
    #[error(
        "the reviewer agent already asked for a repair of candidate version {1} of review {0}, and nothing changed since: it gives one verdict per candidate, so the author's next change opens the review to a verdict again"
    )]
    ReviewerAlreadyJudged(CrawlerReviewId, i64),
    #[error("review {0} has unsupported artifact type {1}")]
    UnsupportedArtifact(CrawlerReviewId, String),
    #[error("invalid schema field `{0}`")]
    InvalidSchemaField(String),
    #[error(
        "raw attribute key `{0}` is not in the raw attribute registry; an edit may add only registered keys"
    )]
    UnregisteredRawAttributeKey(String),
    #[error("invalid URL-pattern review candidate")]
    InvalidUrlPatternCandidate,
    #[error("invalid URL-pattern exclusion: {0}")]
    InvalidUrlPatternExclusion(String),
    #[error("ListingSource {0} has no MATCHED URL pattern, so there is no pattern to narrow")]
    NoLiveUrlPattern(ListingSourceId),
    #[error(
        "URL-pattern review {0} of the ListingSource is pending and decides its pattern; work that review instead of proposing an exclusion"
    )]
    UrlPatternReviewPending(CrawlerReviewId),
    #[error(
        "the exclusion takes no page of the review that the live pattern takes; write it for the URL shape of the review's non-product pages"
    )]
    ExclusionTakesNoReviewPage,
    #[error(
        "the exclusion takes review pages not marked as no product page: {}; mark each with mark_page_not_product when it is no product, or narrow the exclusion",
        .0.join(", ")
    )]
    ExclusionTakesUnmarkedPages(Vec<String>),
    #[error("the exclusion would drop products: {0}")]
    ExclusionDropsCapturedProducts(crate::review::approval_guard::FailedApprovalCheck),
    #[error(
        "the ListingSource of URL-pattern review {0} has no crawl root, so no URL of it can be labelled or checked; reject the review"
    )]
    UrlPatternReviewSourceNotCrawled(CrawlerReviewId),
    #[error("a URL-pattern review holds at most {MAX_SAMPLE_LABELS} sample labels")]
    TooManySampleLabels,
    #[error(
        "URL `{0}` is neither a URL of the review's sample nor an http(s) URL on the default port, without credentials, on the crawl host of the review's ListingSource, the one its decision applies to"
    )]
    SampleLabelUrlNotAllowed(String),
    #[error(
        "the label of `{0}` needs a reason of at most {MAX_SAMPLE_LABEL_REASON_CHARS} characters saying why the URL is or is not a product page"
    )]
    InvalidSampleLabelReason(String),
    #[error("URL `{0}` is labelled more than once")]
    DuplicateSampleLabel(String),
    #[error(
        "a candidate edit keeps the sample labels; change them with POST /api/reviews/{{id}}/sample-labels"
    )]
    SampleLabelsChangedThroughCandidate,
    /// The schemas a new review is created from fail validation.
    #[error("invalid ProductSchema review candidate")]
    InvalidProductSchemaCandidate,
    /// A review's candidate, as an edit or approval reads it, fails validation; the failure names
    /// what to repair.
    #[error("invalid ProductSchema review candidate: {0}")]
    RefusedProductSchemaCandidate(#[from] ProductSchemaCandidateFailure),
    #[error("invalid removed-page template {index}: {reason}")]
    InvalidRemovedPageTemplate { index: usize, reason: String },
    #[error(
        "approved review {0} cannot change removed-page templates; edit or retire them on a pending review"
    )]
    ApprovedRemovedPageTemplatesChanged(CrawlerReviewId),
    #[error(
        "the review's candidate changed, or a page the schema matrix evaluated was removed, while the matrix was evaluated; evaluate it again"
    )]
    CandidateChangedDuringEvaluation { candidate_version: i64 },
    #[error(
        "review {review_id} changed since candidate version {expected} and is at candidate version {current}; reload it and base the edit or approval on its current candidate"
    )]
    StaleCandidateVersion {
        review_id: CrawlerReviewId,
        expected: i64,
        current: i64,
    },
    #[error(
        "approved review {0} no longer holds the live product schemas; edit the review whose candidate is live"
    )]
    StaleApprovedReview(CrawlerReviewId),
    #[error(
        "ListingSource {0} has no live product schemas; its pages need a product schema, not a removed-page template"
    )]
    NoLiveProductSchemas(ListingSourceId),
    #[error(
        "URL `{0}` is not an http(s) URL on the default port, without credentials, on the crawl host of the review's ListingSource"
    )]
    ReviewPageUrlNotAllowed(String),
    #[error("URL `{0}` is already a page of this review")]
    DuplicateReviewPage(String),
    #[error(
        "URL `{url}` is already review page {review_page_id} of this review, marked as no product page: clear the mark of that page instead of adding it again"
    )]
    DuplicateMarkedReviewPage {
        url: String,
        review_page_id: CrawlerReviewPageId,
    },
    #[error(
        "a candidate evaluation fetches at most {MAX_EVALUATED_URLS} URLs next to the review's pages"
    )]
    TooManyEvaluatedUrls,
    #[error(
        "review {0} already has the maximum of {MAX_REVIEWER_ADDED_PAGES} reviewer-added pages"
    )]
    ReviewPageLimitReached(CrawlerReviewId),
    #[error("URL redirected to `{0}`, which is not a product page")]
    RedirectedToNonProductPage(String),
    #[error(
        "the reason a review page is no product page needs 1 to {MAX_NOT_PRODUCT_REASON_CHARS} characters saying what the page shows"
    )]
    InvalidNotProductReason,
    #[error("review page {0} is not marked as no product page")]
    ReviewPageNotMarkedNotProduct(CrawlerReviewPageId),
    #[error("review page not found: {0}")]
    ReviewPageNotFound(CrawlerReviewPageId),
    #[error("review page {0} is a seed or triggering page of the review and cannot be removed")]
    NotReviewerAddedPage(CrawlerReviewPageId),
    #[error(
        "review {review_id} has incomplete coverage ({coverage}); approving it needs an acknowledgement of that coverage"
    )]
    IncompleteCoverage {
        review_id: CrawlerReviewId,
        coverage: ReviewPageCoverage,
    },
    #[error(
        "review {review_id} has incomplete coverage ({coverage}), not the acknowledged coverage ({acknowledged}); reload the review and confirm its current coverage"
    )]
    StaleCoverageAcknowledgement {
        review_id: CrawlerReviewId,
        coverage: ReviewPageCoverage,
        acknowledged: ReviewPageCoverage,
    },
    #[error(
        "a review agent cannot acknowledge incomplete coverage; only a human approves a candidate that does not cover every review page"
    )]
    AgentCoverageAcknowledgement,
    #[error("an agent rejection needs notes saying why the candidate is rejected")]
    MissingRejectionNote,
    #[error("only the reviewer agent rejects on the page classifier's verdicts (classification)")]
    ClassificationNeedsReviewerAgent,
    #[error(
        "the rejection of review {review_id} on the page classifier's verdicts is refused: {refusal}"
    )]
    ClassifierRejectionRefused {
        review_id: CrawlerReviewId,
        refusal: ClassifierRejectionRefusal,
    },
    #[error(
        "the review agents made their {limit} approvals, rejections and final rounds of the last hour; retry in {} seconds",
        retry_after.as_secs()
    )]
    AgentDecisionLimitReached { limit: u32, retry_after: Duration },
    #[error(
        "the review agent's approval of review {review_id} fails the approval guard: {}",
        failed_checks.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    )]
    AgentApprovalRefused {
        review_id: CrawlerReviewId,
        failed_checks: Vec<FailedApprovalCheck>,
    },
    #[error("review {0}: {msg}", msg = crate::review::approval_guard::NON_PRODUCT_LOOP_UNRESOLVED)]
    NonProductLoopUnresolved(CrawlerReviewId),
    #[error(
        "review {0} is not held for the non-product page loop; record no URL-pattern exclusion on it"
    )]
    NotHeldForNonProductLoop(CrawlerReviewId),
    #[error(
        "review {review_id} waits for a human: {}; leave it until a human changes or judges it",
        human_required_cause(*agent_rounds, *handed_to_human, *max_repair_rounds)
    )]
    HumanRequired {
        review_id: CrawlerReviewId,
        agent_rounds: u32,
        /// Whether a review agent or the crawler's non-product page loop guard handed the review to
        /// a human, which it waits for whatever its rounds.
        handed_to_human: bool,
        max_repair_rounds: u32,
    },
    #[error("only a human restores what an approval replaced")]
    RestoreNeedsHuman,
    #[error("review {0} has no approval to restore")]
    NoApprovalToRestore(CrawlerReviewId),
    #[error(
        "the approval of review {review_id} predates restorable approvals: its event does not keep the configuration it made live"
    )]
    ApprovalNotRestorable {
        review_id: CrawlerReviewId,
        #[source]
        source: serde_json::Error,
    },
    #[error("the approval of review {0} was already restored")]
    ApprovalAlreadyRestored(CrawlerReviewId),
    #[error("only a human revokes a rejection")]
    RevocationNeedsHuman,
    #[error(
        "review {0} has no rejection to revoke: only rejecting a manual_schema_required product-schema review classifies pages as non-product pages"
    )]
    NoRejectionToRevoke(CrawlerReviewId),
    #[error("the rejection of review {0} was already revoked")]
    RejectionAlreadyRevoked(CrawlerReviewId),
    #[error(
        "the live configuration changed since review {0} was approved; a restore would overwrite that newer change"
    )]
    LiveConfigurationChangedSinceApproval(CrawlerReviewId),
    #[error("the schema matrix evaluation stopped before it finished")]
    MatrixEvaluationStopped {
        #[source]
        source: tokio::task::JoinError,
    },
}

/// Why a review waits for a human, as [`ReviewRepositoryError::HumanRequired`] says it: an agent's
/// hand-over, or the agents' needs-repair verdicts that reached the cap.
fn human_required_cause(
    agent_rounds: u32,
    handed_to_human: bool,
    max_repair_rounds: u32,
) -> String {
    if handed_to_human {
        "a review agent or the crawler handed it to a human since a human last changed or judged it, or a human opened it to edit the live configuration"
            .to_owned()
    } else {
        format!(
            "the review agents gave it {agent_rounds} needs-repair verdicts since a human last changed or judged it, and CRAWLER_REVIEW_AGENT_MAX_REPAIR_ROUNDS is {max_repair_rounds}"
        )
    }
}

/// Upper bound on the pages a reviewer adds to one review. A live schema-matrix refresh refetches
/// every page, seed pages included, one by one from the same throttled shop within the review
/// API's 30-second request deadline, so reviewer pages may only add a few fetches.
pub const MAX_REVIEWER_ADDED_PAGES: usize = 4;

/// Upper bound on the pages that wait on one pending review. They show the reviewer the template
/// variants that need the schema, but every matrix refresh refetches them too; further failing
/// pages still wait on the review without being attached.
pub const MAX_WAITING_PAGES: usize = 6;

#[derive(Clone)]
pub struct CrawlerReviewRepository {
    pool: PgPool,
    /// The review agents' decision policy of the start, which every copy of the repository the
    /// crawler wires shares: whether a review waits for a human and the limits of the agents'
    /// decisions. Without review agents unless [`Self::with_agent_decisions`] sets it.
    agent_decisions: AgentDecisionPolicy,
    /// How a URL-pattern review's sample and, once a decision goes live, the source's stored URLs
    /// are classified: as the spider classifies them in the configured authoring mode.
    url_classifier: UrlClassifier,
}

/// How a schema review insert placed its pages: in a review it opened, or in the ListingSource's
/// pending product-schema review that already existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewPlacement {
    Opened(CrawlerReviewId),
    Joined(CrawlerReviewId),
}

impl ReviewPlacement {
    pub const fn review_id(self) -> CrawlerReviewId {
        match self {
            Self::Opened(review_id) | Self::Joined(review_id) => review_id,
        }
    }
}

pub struct SchemaReviewWithStatusInput<'a> {
    pub listing_source_id: &'a ListingSourceId,
    pub reason: &'a str,
    pub schemas: &'a [ProductCssSelectorSchema],
    pub pages: Vec<SchemaReviewPageInput>,
    pub validation_summary: serde_json::Value,
    pub status: &'a str,
    pub notes: Option<&'a str>,
}

impl CrawlerReviewRepository {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            agent_decisions: AgentDecisionPolicy::default(),
            url_classifier: UrlClassifier::default(),
        }
    }

    /// This repository classifying URLs with `url_classifier`, the spider's of the authoring mode.
    pub fn with_url_classifier(self, url_classifier: UrlClassifier) -> Self {
        Self {
            url_classifier,
            ..self
        }
    }

    /// This repository under the review agents' decision policy `agent_decisions`. The
    /// composition root sets it once, before it hands copies to the console, the scraper's review
    /// gate and the spider.
    pub fn with_agent_decisions(self, agent_decisions: AgentDecisionPolicy) -> Self {
        Self {
            agent_decisions,
            ..self
        }
    }

    /// This repository persisting through `pool`, with the same decision policy and URL
    /// classifier: the review console's copy on its own pool.
    pub fn with_pool(self, pool: PgPool) -> Self {
        Self { pool, ..self }
    }

    /// The review agents' decision policy this repository applies.
    pub fn agent_decisions(&self) -> AgentDecisionPolicy {
        self.agent_decisions
    }

    /// The pool this repository persists through, from which the console builds its
    /// [readers](crate::review::readers), so they read the same database.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn has_pending_review(
        &self,
        listing_source_id: &ListingSourceId,
        artifact_type: &str,
    ) -> Result<bool, sqlx::Error> {
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM crawler_reviews
                WHERE listing_source_id = $1 AND artifact_type = $2 AND status = 'PENDING_REVIEW'
            )",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(artifact_type)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    pub async fn latest_pending_review_id(
        &self,
        listing_source_id: &ListingSourceId,
        artifact_type: &str,
    ) -> Result<Option<CrawlerReviewId>, sqlx::Error> {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT review_id FROM crawler_reviews \
             WHERE listing_source_id = $1 AND artifact_type = $2 AND status = 'PENDING_REVIEW' \
             ORDER BY created DESC LIMIT 1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(artifact_type)
        .fetch_optional(&self.pool)
        .await?
        .map(crawler_review_id_from_uuid)
        .transpose()
    }

    /// Whether an operator rejected a product schema review opened for `reason` over the page of
    /// the crawler URL `url`, and no human revoked that rejection. The review page may spell the
    /// page differently, as the console's [`ReviewPageIdentity`] treats as one page: with or
    /// without its trailing slash, on `http` or `https`, with or without `www.`. The spider moves
    /// a URL stored without the slash to the slashed spelling it fetches, and a shop may move
    /// between the other spellings, while the review page keeps the spelling it was recorded under
    /// (`docs/crawler/networking.md#stored-urls`).
    pub async fn has_rejected_schema_review_for_page(
        &self,
        listing_source_id: &ListingSourceId,
        reason: &str,
        url: &str,
    ) -> Result<bool, sqlx::Error> {
        Ok(
            RejectedPages::load_for_reason(&self.pool, listing_source_id, reason, None)
                .await?
                .covers(url),
        )
    }

    pub async fn has_pending_url_pattern_review(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM crawler_reviews \
             WHERE listing_source_id = $1 \
               AND artifact_type = 'URL_PATTERN' AND status = 'PENDING_REVIEW')",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_one(&self.pool)
        .await
    }

    /// Whether the ListingSource's live URL-pattern decision, which the caller read as
    /// `NO_PATTERN`, comes from an agent approval older than the agents' `NO_PATTERN` age: its
    /// latest URL-pattern approval or restore is an `AGENT_REVIEWER` approval made more than
    /// [`AgentDecisionPolicy::no_pattern_max_age_days`] ago. A human's decision, and every
    /// decision outside `agent` mode, never expires.
    pub async fn agent_no_pattern_expired(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<bool, sqlx::Error> {
        let Some(max_age_days) = self.agent_decisions.no_pattern_max_age_days() else {
            return Ok(false);
        };
        sqlx::query_scalar::<_, bool>(
            "SELECT COALESCE(( \
                 SELECT e.actor = $2 AND e.action = $3 \
                        AND e.created < NOW() - make_interval(days => $5::int) \
                 FROM crawler_review_events e \
                 JOIN crawler_reviews r ON r.review_id = e.review_id \
                 WHERE r.listing_source_id = $1 AND r.artifact_type = 'URL_PATTERN' \
                   AND e.action IN ($3, $4) \
                 ORDER BY e.created DESC LIMIT 1 \
             ), FALSE)",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(ReviewActor::AgentReviewer.as_str())
        .bind(ReviewEventAction::Approved.as_str())
        .bind(ReviewEventAction::Restored.as_str())
        .bind(max_age_days)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn latest_pending_url_pattern_review_id(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Option<CrawlerReviewId>, sqlx::Error> {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT review_id FROM crawler_reviews \
             WHERE listing_source_id = $1 \
               AND artifact_type = 'URL_PATTERN' AND status = 'PENDING_REVIEW' \
             ORDER BY created DESC LIMIT 1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&self.pool)
        .await?
        .map(crawler_review_id_from_uuid)
        .transpose()
    }

    /// A page of the review agents' queue, the pending reviews of crawl-enabled ListingSources,
    /// oldest first, with the totals of the whole queue; see [`PendingReviewQuery`].
    pub async fn list_pending_reviews(
        &self,
        query: PendingReviewQuery,
    ) -> Result<PendingReviewPage, ReviewRepositoryError> {
        pending_reviews::fetch_pending_review_page(&self.pool, &self.agent_decisions, query).await
    }

    /// The events of all reviews created at or after `since`, in `direction` of their time, at most
    /// `limit`, and whether events beyond the limit, later ones when oldest first, were left out.
    pub async fn list_review_events_since(
        &self,
        since: OffsetDateTime,
        limit: usize,
        direction: SortDirection,
    ) -> Result<(Vec<ReviewEventSummary>, bool), sqlx::Error> {
        fetch_review_events_since(&self.pool, since, limit, direction).await
    }

    /// Adds the URLs the crawl stored since the review opened to the sample of the pending
    /// URL-pattern review `review_id`, at most once a minute; see [`refresh_sample`]. Any other
    /// review is left as it is.
    pub async fn refresh_url_pattern_sample(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<(), sqlx::Error> {
        refresh_sample(&self.pool, review_id, self.url_classifier).await
    }

    pub async fn get_review(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<ReviewDetail, ReviewRepositoryError> {
        let row = sqlx::query(
            "SELECT r.review_id, r.listing_source_id, s.listing_source_name,
                    COALESCE(s.crawl_enabled, FALSE) AS listing_source_crawl_enabled,
                    s.crawl_host AS listing_source_crawl_host, r.artifact_type, r.status, r.reason,
                    r.candidate_payload, r.candidate_version, r.validation_summary, r.reviewer_notes,
                    r.repair_requested, r.repair_note, r.created, r.updated, r.reviewed
             FROM crawler_reviews r
             LEFT JOIN listing_sources s ON s.listing_source_id = r.listing_source_id
             WHERE r.review_id = $1",
        )
            .bind(review_id.as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .ok_or(ReviewRepositoryError::NotFound(review_id))?;

        let agent_rounds =
            agent_repair_rounds(&self.pool, &self.agent_decisions, &[review_id]).await?;
        let review = row_to_review(row, &agent_rounds, &self.agent_decisions)?;
        let candidate_is_live = self.approved_candidate_is_live(&review).await?;
        let candidate_error = changeable_candidate_error(&review, candidate_is_live);
        let pages = self.get_review_pages(review_id).await?;
        let urls = self.get_review_urls(review_id).await?;
        let events = fetch_review_events(&self.pool, review_id).await?;
        Ok(ReviewDetail {
            review,
            candidate_is_live,
            candidate_error,
            pages,
            urls,
            events,
        })
    }

    /// The review's current candidate version, the one a verdict or an edit is based on.
    pub async fn candidate_version(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<i64, ReviewRepositoryError> {
        sqlx::query_scalar("SELECT candidate_version FROM crawler_reviews WHERE review_id = $1")
            .bind(review_id.as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .ok_or(ReviewRepositoryError::NotFound(review_id))
    }

    /// Whether `review` is an approved product-schema review whose candidate is the ListingSource's
    /// live schema list, the one approved review an edit is accepted on.
    async fn approved_candidate_is_live(
        &self,
        review: &CrawlerReview,
    ) -> Result<bool, ReviewRepositoryError> {
        if review.status != STATUS_APPROVED || review.artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Ok(false);
        }
        let live = ListingSourceProductSchemaRepositoryImpl::new(&self.pool)
            .find_product_schema(&review.listing_source_id)
            .await?;
        Ok(holds_live_schemas(
            &review.candidate_payload,
            live.as_ref().map(|live| live.product_schemas.as_slice()),
        ))
    }

    pub async fn get_review_pages(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<Vec<CrawlerReviewPage>, sqlx::Error> {
        fetch_review_pages(&self.pool, review_id).await
    }

    async fn get_review_urls(
        &self,
        review_id: CrawlerReviewId,
    ) -> Result<Vec<CrawlerReviewUrl>, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT review_url_id, review_id, url, previous_class, current_pattern_match,
                    candidate_pattern_match, candidate_class
             FROM crawler_review_urls
             WHERE review_id = $1
             ORDER BY created, review_url_id",
        )
        .bind(review_id.as_uuid())
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(row_to_review_url).collect()
    }

    pub async fn get_review_page(
        &self,
        review_page_id: CrawlerReviewPageId,
    ) -> Result<Option<CrawlerReviewPage>, sqlx::Error> {
        sqlx::query(
            "SELECT review_page_id, review_id, url, role, html_hash, fetched, not_product_reason
             FROM crawler_review_pages
             WHERE review_page_id = $1",
        )
        .bind(review_page_id.as_uuid())
        .fetch_optional(&self.pool)
        .await?
        .map(row_to_page)
        .transpose()
    }

    pub async fn create_url_pattern_review(
        &self,
        listing_source_id: &ListingSourceId,
        reason: &str,
        decision: UrlPatternDecision,
        urls: &[String],
        current_pattern: Option<&ProductUrlPattern>,
    ) -> Result<CrawlerReviewId, ReviewRepositoryError> {
        let candidate_pattern = decision
            .candidate_pattern()
            .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
        let candidate_pattern = candidate_pattern.as_ref();
        let candidate_payload =
            serde_json::to_value(UrlPatternReviewCandidate::new(decision, current_pattern))?;
        let validation_summary = json!({
            "sample_count": urls.len(),
            "candidate_product_count": candidate_product_count(urls, candidate_pattern),
        });
        let mut transaction = self.pool.begin().await?;
        let placement = place_url_pattern_review(
            &mut transaction,
            listing_source_id,
            reason,
            candidate_payload,
            validation_summary,
        )
        .await?;
        if let ReviewPlacement::Opened(review_id) = placement {
            for raw_url in urls {
                let current_match = current_pattern.map(|pattern| pattern_takes(pattern, raw_url));
                let candidate =
                    CandidateClassification::of(self.url_classifier, raw_url, candidate_pattern);
                let review_url_id = CrawlerReviewUrlId::new();
                sqlx::query(
                    "INSERT INTO crawler_review_urls (
                        review_url_id, review_id, url, current_pattern_match, candidate_pattern_match, candidate_class
                     ) VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(review_url_id.as_uuid())
                .bind(review_id.as_uuid())
                .bind(raw_url)
                .bind(current_match)
                .bind(candidate.pattern_match)
                .bind(candidate.class)
                .execute(&mut *transaction)
                .await?;
            }
        }
        transaction.commit().await?;
        if let ReviewPlacement::Opened(review_id) = placement {
            log_committed_review(&self.pool, review_id, vec![ReviewLogEntry::opened(reason)]).await;
        }
        Ok(placement.review_id())
    }

    pub async fn create_schema_review(
        &self,
        listing_source_id: &ListingSourceId,
        reason: &str,
        schemas: &[ProductCssSelectorSchema],
        pages: Vec<SchemaReviewPageInput>,
        validation_summary: serde_json::Value,
    ) -> Result<CrawlerReviewId, ReviewRepositoryError> {
        self.insert_schema_review(SchemaReviewWithStatusInput {
            listing_source_id,
            reason,
            schemas,
            pages,
            validation_summary,
            status: STATUS_PENDING_REVIEW,
            notes: None,
        })
        .await
        .map(ReviewPlacement::review_id)
    }

    pub async fn create_schema_review_with_status(
        &self,
        input: SchemaReviewWithStatusInput<'_>,
    ) -> Result<CrawlerReviewId, ReviewRepositoryError> {
        self.insert_schema_review(input)
            .await
            .map(ReviewPlacement::review_id)
    }

    async fn insert_schema_review(
        &self,
        input: SchemaReviewWithStatusInput<'_>,
    ) -> Result<ReviewPlacement, ReviewRepositoryError> {
        let SchemaReviewWithStatusInput {
            listing_source_id,
            reason,
            schemas,
            pages,
            validation_summary,
            status,
            notes,
        } = input;
        let OpeningCandidate {
            candidate_payload,
            removed_page_schemas_base,
        } = self.opening_candidate(listing_source_id, schemas).await?;
        let mut transaction = self.pool.begin().await?;
        let placement = place_schema_review(
            &mut transaction,
            NewSchemaReviewRow {
                listing_source_id,
                reason,
                candidate_payload,
                validation_summary,
                status,
                notes,
                removed_page_schemas_base,
            },
        )
        .await?;
        match placement {
            ReviewPlacement::Joined(review_id) => {
                attach_waiting_pages(&mut transaction, review_id, &pages).await?;
            }
            ReviewPlacement::Opened(review_id) => {
                for page in &pages {
                    insert_review_page(
                        &mut transaction,
                        review_id,
                        &page.url,
                        &page.role,
                        &page.raw_html,
                    )
                    .await?;
                }
            }
        }
        let cap_park = if matches!(placement, ReviewPlacement::Opened(_))
            && status == STATUS_PENDING_REVIEW
            && reason == MANUAL_SCHEMA_REASON
        {
            commit_opened_manual_review(
                transaction,
                placement.review_id(),
                listing_source_id,
                &self.agent_decisions,
            )
            .await?
        } else {
            transaction.commit().await?;
            None
        };
        if let Some(park) = cap_park {
            self.log_review_cap_park(listing_source_id, park).await;
        }
        if let ReviewPlacement::Opened(review_id) = placement {
            // A review created already decided is not opened: its decision is its only event.
            let entries = if status == STATUS_PENDING_REVIEW {
                vec![ReviewLogEntry::opened(reason)]
            } else {
                ReviewLogEntry::born_decided(status).into_iter().collect()
            };
            log_committed_review(&self.pool, review_id, entries).await;
        }
        Ok(placement)
    }

    /// The candidate a new product-schema review of `listing_source_id` opens with: `schemas`, which
    /// must pass validation, and the stored removed-page templates, so the reviewer edits the live
    /// list, with the base approval rebases onto.
    async fn opening_candidate(
        &self,
        listing_source_id: &ListingSourceId,
        schemas: &[ProductCssSelectorSchema],
    ) -> Result<OpeningCandidate, ReviewRepositoryError> {
        // Schema generation classifies this refusal as an invalid generated schema by its variant.
        validate_product_schemas(schemas)
            .map_err(|_| ReviewRepositoryError::InvalidProductSchemaCandidate)?;
        // The base records what was read for approval to rebase onto. Reading without a lock keeps
        // the lock order of approval, which locks the review first.
        let stored_removed_page_schemas = RemovedPageSchemaRepositoryImpl::new(&self.pool)
            .find_removed_page_schema(listing_source_id)
            .await?
            .map(|stored| stored.removed_page_schemas)
            .unwrap_or_default();
        Ok(OpeningCandidate {
            removed_page_schemas_base: serde_json::to_value(&stored_removed_page_schemas)?,
            candidate_payload: ProductSchemaReviewCandidate::new(
                schemas,
                stored_removed_page_schemas,
            )
            .to_payload()?,
        })
    }

    /// Attaches a page that failed every cached schema to the ListingSource's pending
    /// product-schema review as a waiting page and returns that review, or `None` when no
    /// product-schema review is pending. The page is attached once per URL and only while the
    /// review holds fewer than [`MAX_WAITING_PAGES`] waiting pages; it waits on the review either
    /// way.
    pub async fn join_pending_schema_review(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        raw_html: &str,
    ) -> Result<Option<CrawlerReviewId>, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let Some(review_id) = sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT review_id FROM crawler_reviews \
             WHERE listing_source_id = $1 AND artifact_type = 'PRODUCT_SCHEMA' AND status = 'PENDING_REVIEW' \
             ORDER BY created DESC LIMIT 1 FOR UPDATE",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&mut *transaction)
        .await?
        else {
            return Ok(None);
        };
        let review_id = crawler_review_id_from_uuid(review_id)?;
        let page = SchemaReviewPageInput {
            url: url.to_string(),
            role: PAGE_ROLE_WAITING_PAGE.to_owned(),
            raw_html: raw_html.to_owned(),
        };
        attach_waiting_pages(&mut transaction, review_id, std::slice::from_ref(&page)).await?;
        transaction.commit().await?;
        Ok(Some(review_id))
    }

    /// Checks, before the page is fetched, that `actor` may add `url` to the review.
    pub async fn check_reviewer_page_target(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        url: &Url,
    ) -> Result<(), ReviewRepositoryError> {
        let url = reviewer_page_url(url);
        let mut transaction = self.pool.begin().await?;
        lock_reviewer_page_target(
            &mut transaction,
            review_id,
            actor,
            &self.agent_decisions,
            &url,
        )
        .await?;
        transaction.rollback().await?;
        Ok(())
    }

    /// Stores a page the reviewer chose, fetched from `requested_url` and served from
    /// `fetched_url`, as a `REVIEWER_ADDED` review page and drops the cached schema matrix, which
    /// does not cover the new page yet. A redirect to a page that is not a product page, such as
    /// a sold listing the shop sends to its homepage, is refused. The page is stored under the
    /// spelling the crawler stores it under ([`Redirect::of`]), so a language-only redirect does
    /// not store the prefixed URL.
    pub async fn add_reviewer_page(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        requested_url: &Url,
        fetched_url: &Url,
        raw_html: &str,
    ) -> Result<CrawlerReviewPage, ReviewRepositoryError> {
        let fetched_url = reviewer_page_url(fetched_url);
        let mut transaction = self.pool.begin().await?;
        let product_url_pattern = lock_reviewer_page_target(
            &mut transaction,
            review_id,
            actor,
            &self.agent_decisions,
            &fetched_url,
        )
        .await?;
        if is_redirect_to_non_product_page(
            requested_url,
            &fetched_url,
            product_url_pattern.as_ref(),
        ) {
            return Err(ReviewRepositoryError::RedirectedToNonProductPage(
                fetched_url.to_string(),
            ));
        }
        // The page is stored under the URL the crawler stores it under: the requested one when
        // the redirect only changed the language segment or the trailing slash, and the target
        // without its language segment when the pattern takes that spelling.
        let url = reviewer_page_url(
            &Redirect::of(requested_url, &fetched_url, product_url_pattern.as_ref()).url,
        );
        if url != fetched_url {
            lock_reviewer_page_target(
                &mut transaction,
                review_id,
                actor,
                &self.agent_decisions,
                &url,
            )
            .await?;
        }
        let page = sqlx::query(
            "INSERT INTO crawler_review_pages (review_page_id, review_id, url, role, html_hash) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING review_page_id, review_id, url, role, html_hash, fetched, not_product_reason",
        )
        .bind(CrawlerReviewPageId::new().as_uuid())
        .bind(review_id.as_uuid())
        .bind(url.as_str())
        .bind(PAGE_ROLE_REVIEWER_ADDED)
        .bind(sha256_hex(raw_html.as_bytes()))
        .fetch_one(&mut *transaction)
        .await
        .and_then(row_to_page)?;
        drop_cached_schema_matrix(&mut transaction, review_id).await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::PageAdded {
                url: url.as_str(),
                role: PAGE_ROLE_REVIEWER_ADDED,
            },
        )
        .await?;
        debug!(
            review_id = %review_id,
            actor = %actor,
            url = %url,
            "Reviewer added a page to a product schema review"
        );
        Ok(page)
    }

    /// Removes a page a reviewer added or a page waiting on the review, for example once the shop
    /// has deleted it and every live matrix refresh would fail on it, and drops the cached schema
    /// matrix. Seed and triggering pages stay, and the review agent removes pages of pending
    /// reviews only.
    pub async fn remove_reviewer_page(
        &self,
        review_page_id: CrawlerReviewPageId,
        actor: ReviewActor,
    ) -> Result<(), ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let page = sqlx::query(
            "SELECT r.review_id, r.status, p.role, p.url \
             FROM crawler_review_pages p JOIN crawler_reviews r ON r.review_id = p.review_id \
             WHERE p.review_page_id = $1 \
             FOR UPDATE OF r",
        )
        .bind(review_page_id.as_uuid())
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ReviewRepositoryError::ReviewPageNotFound(review_page_id))?;
        let review_id = crawler_review_id_from_uuid(page.try_get("review_id")?)?;
        let status: String = page.try_get("status")?;
        check_actor_may_change(
            &mut transaction,
            review_id,
            actor,
            &status,
            &self.agent_decisions,
        )
        .await?;
        let role: String = page.try_get("role")?;
        if !matches!(
            role.as_str(),
            PAGE_ROLE_REVIEWER_ADDED | PAGE_ROLE_WAITING_PAGE
        ) {
            return Err(ReviewRepositoryError::NotReviewerAddedPage(review_page_id));
        }
        if !matches!(status.as_str(), STATUS_PENDING_REVIEW | STATUS_APPROVED) {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }

        let deleted = sqlx::query("DELETE FROM crawler_review_pages WHERE review_page_id = $1")
            .bind(review_page_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        if deleted.rows_affected() == 0 {
            return Err(ReviewRepositoryError::ReviewPageNotFound(review_page_id));
        }
        drop_cached_schema_matrix(&mut transaction, review_id).await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::PageRemoved {
                url: page.try_get("url")?,
                role,
            },
        )
        .await?;
        debug!(
            review_id = %review_id,
            actor = %actor,
            review_page_id = %review_page_id,
            "Reviewer removed a page from a product schema review"
        );
        Ok(())
    }

    /// Replaces the review's candidate, read at `expected_candidate_version`, and returns its
    /// candidate version after the edit. The review agent edits pending reviews only; an edit of
    /// the approved review whose candidate is live rewrites the live schemas.
    pub async fn update_candidate_payload(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        expected_candidate_version: i64,
        candidate_payload: serde_json::Value,
    ) -> Result<i64, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let ReviewUnderEdit {
            listing_source_id,
            artifact_type,
            status,
            candidate_payload: stored_candidate_payload,
            validation_summary,
            ..
        } = lock_review_for_edit(
            &mut transaction,
            review_id,
            actor,
            &self.agent_decisions,
            expected_candidate_version,
        )
        .await?;

        if status == STATUS_PENDING_REVIEW {
            let (candidate_payload, removed_page_schemas_changed) = match artifact_type.as_str() {
                ARTIFACT_URL_PATTERN => {
                    let (candidate, candidate_pattern) =
                        url_pattern_candidate_edit(candidate_payload, &stored_candidate_payload)?;
                    reclassify_sample(
                        &mut transaction,
                        review_id,
                        self.url_classifier,
                        candidate_pattern.as_ref(),
                    )
                    .await?;
                    (serde_json::to_value(candidate)?, false)
                }
                ARTIFACT_PRODUCT_SCHEMA => {
                    let edit = ProductSchemaCandidateEdit::parse(&candidate_payload)?;
                    let current =
                        ProductSchemaReviewCandidate::decode_stored(&stored_candidate_payload)
                            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
                    let candidate = edit.apply_to(&current)?;
                    let removed_page_schemas_changed =
                        candidate.removed_page_schemas != current.removed_page_schemas;
                    (candidate.to_payload()?, removed_page_schemas_changed)
                }
                _ => (candidate_payload, false),
            };
            let candidate_version =
                store_pending_candidate(&mut transaction, review_id, candidate_payload).await?;
            commit_with_event(
                transaction,
                review_id,
                actor,
                ReviewMutation::CandidateEdited {
                    removed_page_schemas_changed,
                    replaced_product_schemas: None,
                },
            )
            .await?;
            return Ok(candidate_version);
        }

        if status != STATUS_APPROVED || artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }

        let edit = ProductSchemaCandidateEdit::parse(&candidate_payload)?;
        // A stored candidate that no longer decodes is not provably the live list.
        let current = ProductSchemaReviewCandidate::decode_stored(&stored_candidate_payload)
            .map_err(|_| ReviewRepositoryError::StaleApprovedReview(review_id))?;
        let candidate = edit.apply_to(&current)?;
        if candidate.removed_page_schemas != current.removed_page_schemas {
            return Err(ReviewRepositoryError::ApprovedRemovedPageTemplatesChanged(
                review_id,
            ));
        }
        let LiveSchemaEdit {
            candidate_version,
            replaced_product_schemas,
        } = persist_approved_schema_edit(
            &mut transaction,
            review_id,
            &listing_source_id,
            &stored_candidate_payload,
            &candidate,
            validation_summary,
        )
        .await?;
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::CandidateEdited {
                removed_page_schemas_changed: false,
                replaced_product_schemas: Some(replaced_product_schemas),
            },
        )
        .await?;
        log_approved_schema_edit(
            review_id,
            actor,
            &listing_source_id,
            candidate.schemas.len(),
        );
        Ok(candidate_version)
    }

    /// Sets or deletes one rule of a candidate schema, read at `expected_candidate_version`: a
    /// core field by its schema key, a raw attribute as `raw_attributes.<key>`. Returns the
    /// candidate version after the edit.
    pub async fn update_schema_field(
        &self,
        review_id: CrawlerReviewId,
        actor: ReviewActor,
        expected_candidate_version: i64,
        schema_index: usize,
        field: &str,
        rule: Option<ExtractionRule>,
    ) -> Result<i64, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let ReviewUnderEdit {
            listing_source_id,
            artifact_type,
            status,
            candidate_payload: stored_candidate_payload,
            validation_summary,
        } = lock_review_for_edit(
            &mut transaction,
            review_id,
            actor,
            &self.agent_decisions,
            expected_candidate_version,
        )
        .await?;

        if artifact_type != ARTIFACT_PRODUCT_SCHEMA {
            return Err(ReviewRepositoryError::UnsupportedArtifact(
                review_id,
                artifact_type,
            ));
        }
        if !matches!(status.as_str(), STATUS_PENDING_REVIEW | STATUS_APPROVED) {
            return Err(ReviewRepositoryError::NotPending(review_id));
        }

        let candidate =
            update_schema_field_payload(&stored_candidate_payload, schema_index, field, rule)?;

        let (candidate_version, replaced_product_schemas) = if status == STATUS_APPROVED {
            let edit = persist_approved_schema_edit(
                &mut transaction,
                review_id,
                &listing_source_id,
                &stored_candidate_payload,
                &candidate,
                validation_summary,
            )
            .await?;
            (edit.candidate_version, Some(edit.replaced_product_schemas))
        } else {
            let candidate_version =
                store_pending_candidate(&mut transaction, review_id, candidate.to_payload()?)
                    .await?;
            (candidate_version, None)
        };
        let live_edit = replaced_product_schemas.is_some();
        commit_with_event(
            transaction,
            review_id,
            actor,
            ReviewMutation::SchemaFieldEdited {
                schema_index,
                field,
                replaced_product_schemas,
            },
        )
        .await?;

        if live_edit {
            log_approved_schema_edit(
                review_id,
                actor,
                &listing_source_id,
                candidate.schemas.len(),
            );
        }
        Ok(candidate_version)
    }
}

/// Why the persisted candidate of `review` fails the validation approving it applies, for a
/// review whose candidate can still change: a pending review, or the approved review whose
/// candidate is live. The review still reads, so the reviewer sees the candidate and the reason
/// next to it and can repair it; approval keeps refusing it. The review API logs such invalid
/// persisted state at ERROR once per load of the review detail, not on every internal read. A
/// decided review's candidate is a record of what was decided and is not judged by today's
/// validation.
fn changeable_candidate_error(review: &CrawlerReview, candidate_is_live: bool) -> Option<String> {
    if review.status != STATUS_PENDING_REVIEW && !candidate_is_live {
        return None;
    }
    match review.artifact_type.as_str() {
        ARTIFACT_PRODUCT_SCHEMA => {
            ProductSchemaReviewCandidate::validation_failure(&review.candidate_payload)
        }
        ARTIFACT_URL_PATTERN => {
            UrlPatternReviewCandidate::validation_failure(&review.candidate_payload)
        }
        _ => None,
    }
}

/// The URL-pattern candidate a whole-candidate edit with `posted` stores in place of `stored`, and
/// the regex of its decision: the posted decision, decoded with unknown keys refused and refused
/// when undecided or no regex, with the stored sample labels, which change only through the sample
/// labels. A posted candidate that names other labels is refused rather than silently losing
/// them; one that names none keeps the stored ones. A stored candidate that no longer decodes
/// keeps no labels, so an edit can still repair it.
fn url_pattern_candidate_edit(
    posted: serde_json::Value,
    stored: &serde_json::Value,
) -> Result<(UrlPatternReviewCandidate, Option<ProductUrlPattern>), ReviewRepositoryError> {
    let candidate = UrlPatternReviewCandidate::decode_edit(posted)
        .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
    if candidate.decision == UrlPatternDecision::Undecided {
        return Err(ReviewRepositoryError::InvalidUrlPatternCandidate);
    }
    let pattern = candidate
        .decision
        .candidate_pattern()
        .map_err(|_| ReviewRepositoryError::InvalidUrlPatternCandidate)?;
    let stored_labels = serde_json::from_value::<UrlPatternReviewCandidate>(stored.clone())
        .ok()
        .and_then(|stored| stored.sample_labels);
    if candidate
        .sample_labels
        .as_ref()
        .is_some_and(|posted| Some(posted) != stored_labels.as_ref())
    {
        return Err(ReviewRepositoryError::SampleLabelsChangedThroughCandidate);
    }
    Ok((candidate.with_sample_labels(stored_labels), pattern))
}

/// Locks and reads the ListingSource's live product schemas for the rest of the transaction.
async fn lock_live_product_schemas(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<Option<ListingSourceProductSchema>, ReviewRepositoryError> {
    read_live_product_schemas(
        transaction,
        listing_source_id,
        "SELECT product_schema FROM listing_source_product_schemas \
         WHERE listing_source_id = $1 FOR UPDATE",
    )
    .await
}

/// Reads the ListingSource's live product schemas without a lock, for a read that only reports
/// on them.
async fn live_product_schemas(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<Option<ListingSourceProductSchema>, ReviewRepositoryError> {
    read_live_product_schemas(
        transaction,
        listing_source_id,
        "SELECT product_schema FROM listing_source_product_schemas WHERE listing_source_id = $1",
    )
    .await
}

/// Reads the ListingSource's live product schemas with `query`, which selects the stored
/// payload of the ListingSource bound as `$1`.
async fn read_live_product_schemas(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    query: &'static str,
) -> Result<Option<ListingSourceProductSchema>, ReviewRepositoryError> {
    let existing_payload = sqlx::query_scalar::<_, serde_json::Value>(query)
        .bind(uuid::Uuid::from(*listing_source_id))
        .fetch_optional(&mut **transaction)
        .await?;
    existing_payload
        .map(|payload| {
            parse_product_schema_payload(payload).map(|product_schemas| {
                ListingSourceProductSchema {
                    listing_source_id: *listing_source_id,
                    product_schemas,
                    created: OffsetDateTime::UNIX_EPOCH,
                    updated: OffsetDateTime::UNIX_EPOCH,
                }
            })
        })
        .transpose()
}

/// The state of a review a candidate edit decides on, read under the review's row lock.
struct ReviewUnderEdit {
    listing_source_id: ListingSourceId,
    artifact_type: String,
    status: String,
    candidate_payload: serde_json::Value,
    validation_summary: serde_json::Value,
}

/// Locks the review for `actor`'s candidate edit based on `expected_candidate_version`, so
/// concurrent edits of it apply one after the other, and reads what the edit decides on. A review
/// agent's edit the review refuses by `agent_decisions` (see [`check_actor_may_change`]) is refused
/// whatever its version. An edit based on another version than the review's is refused: it would
/// silently overwrite every edit made since its writer read the candidate.
async fn lock_review_for_edit(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    agent_decisions: &AgentDecisionPolicy,
    expected_candidate_version: i64,
) -> Result<ReviewUnderEdit, ReviewRepositoryError> {
    let (review, candidate_version) =
        lock_review_for_change(transaction, review_id, actor, agent_decisions).await?;
    if candidate_version != expected_candidate_version {
        return Err(ReviewRepositoryError::StaleCandidateVersion {
            review_id,
            expected: expected_candidate_version,
            current: candidate_version,
        });
    }
    Ok(review)
}

/// Locks the review for a change by `actor` that does not rest on a candidate version, such as a
/// record of the author's findings, and reads the review with its current candidate version. The
/// same actors and review states are refused as for an edit of the candidate.
async fn lock_review_for_change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<(ReviewUnderEdit, i64), ReviewRepositoryError> {
    let review = sqlx::query(
        "SELECT listing_source_id, artifact_type, status, candidate_payload, \
                candidate_version, validation_summary \
         FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
    )
    .bind(review_id.as_uuid())
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ReviewRepositoryError::NotFound(review_id))?;
    let status: String = review.try_get("status")?;
    check_actor_may_change(transaction, review_id, actor, &status, agent_decisions).await?;
    let candidate_version: i64 = review.try_get("candidate_version")?;
    Ok((
        ReviewUnderEdit {
            listing_source_id: listing_source_id_from_uuid(
                review.try_get::<uuid::Uuid, _>("listing_source_id")?,
            )?,
            artifact_type: review.try_get("artifact_type")?,
            status,
            candidate_payload: review.try_get("candidate_payload")?,
            validation_summary: review.try_get("validation_summary")?,
        },
        candidate_version,
    ))
}

/// Locks the review for `actor`'s change that only a pending product-schema review takes, such as
/// a mark of one of its pages or a record of the author's findings, and refuses it unless the
/// review is one, with the refusals of every other change of a review ([`lock_review_for_change`]).
async fn lock_pending_product_schema_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<(), ReviewRepositoryError> {
    let (
        ReviewUnderEdit {
            artifact_type,
            status,
            ..
        },
        _,
    ) = lock_review_for_change(transaction, review_id, actor, agent_decisions).await?;
    if artifact_type != ARTIFACT_PRODUCT_SCHEMA {
        return Err(ReviewRepositoryError::UnsupportedArtifact(
            review_id,
            artifact_type,
        ));
    }
    if status != STATUS_PENDING_REVIEW {
        return Err(ReviewRepositoryError::NotPending(review_id));
    }
    Ok(())
}

/// Refuses `actor`'s change of the candidate or pages of the review `review_id` in `status`
/// unless the actor may change candidates at all (see [`ReviewActor::may_change_candidates`]), the
/// review is pending or the actor may change decided reviews (see
/// [`ReviewActor::may_change_decided_reviews`]), and a review agent's review does not wait for a
/// human by `agent_decisions`. The caller holds the review's row lock, so the status and the
/// agents' needs-repair rounds are the ones the change would apply to.
async fn check_actor_may_change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    status: &str,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<(), ReviewRepositoryError> {
    if !actor.may_change_candidates() {
        return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
    }
    if status != STATUS_PENDING_REVIEW && !actor.may_change_decided_reviews() {
        return Err(ReviewRepositoryError::AgentMayChangeOnlyPendingReviews(
            review_id,
        ));
    }
    refuse_agent_while_human_required(transaction, review_id, actor, status, agent_decisions).await
}

/// Stores the edited candidate of a pending review and returns its candidate version.
async fn store_pending_candidate(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    candidate_payload: serde_json::Value,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE crawler_reviews SET candidate_payload = $2, updated = NOW() \
         WHERE review_id = $1 \
         RETURNING candidate_version",
    )
    .bind(review_id.as_uuid())
    .bind(candidate_payload)
    .fetch_one(&mut **transaction)
    .await
}

/// An edit of an approved review written to the live schemas.
struct LiveSchemaEdit {
    /// The review's candidate version after the edit.
    candidate_version: i64,
    /// The live schema list the edit replaced.
    replaced_product_schemas: Vec<ProductCssSelectorSchema>,
}

/// Writes an edit of an approved review to the live schemas and records it on the review.
///
/// The edit replaces the whole live list, so it is refused unless the review's stored
/// candidate is the live list: an edit through an older review would otherwise silently
/// revert every schema change approved since.
async fn persist_approved_schema_edit(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    listing_source_id: &ListingSourceId,
    stored_candidate_payload: &serde_json::Value,
    candidate: &ProductSchemaReviewCandidate,
    validation_summary: serde_json::Value,
) -> Result<LiveSchemaEdit, ReviewRepositoryError> {
    let live = lock_live_product_schemas(transaction, listing_source_id).await?;
    let Some(live) = live
        .filter(|live| holds_live_schemas(stored_candidate_payload, Some(&live.product_schemas)))
    else {
        return Err(ReviewRepositoryError::StaleApprovedReview(review_id));
    };
    persist_product_schemas(transaction, listing_source_id, &candidate.schemas).await?;
    let validation_summary = append_manual_schema_edit(validation_summary, candidate.schemas.len());
    let candidate_version = sqlx::query_scalar(
        "UPDATE crawler_reviews \
         SET candidate_payload = $2, validation_summary = $3, updated = NOW() \
         WHERE review_id = $1 \
         RETURNING candidate_version",
    )
    .bind(review_id.as_uuid())
    .bind(candidate.to_payload()?)
    .bind(validation_summary)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(LiveSchemaEdit {
        candidate_version,
        replaced_product_schemas: live.product_schemas,
    })
}

/// Commits the transaction that opened the pending `manual_schema_required` review `review_id`.
/// In it, the [review cap](review_cap) of `agent_decisions` parks `listing_source_id` once the
/// review brings the source's reviews of the day to the cap, which the answer names; otherwise
/// the review is handed to a human when the source's latest such reviews show the
/// [non-product page loop](non_product_loop), so only the agents' final round works it.
async fn commit_opened_manual_review(
    mut transaction: sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    listing_source_id: &ListingSourceId,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<Option<ReviewCapPark>, ReviewRepositoryError> {
    if let Some(cap) = agent_decisions.manual_review_cap()
        && let Some(park) = park_at_review_cap(
            &mut transaction,
            listing_source_id,
            cap,
            agent_decisions.park_schedule(),
        )
        .await?
    {
        transaction.commit().await?;
        return Ok(Some(park));
    }
    let Some(non_product_loop) =
        NonProductLoop::detect(&mut *transaction, listing_source_id).await?
    else {
        transaction.commit().await?;
        return Ok(None);
    };
    commit_with_event(
        transaction,
        review_id,
        NonProductLoop::ACTOR,
        ReviewMutation::HandedToHumanByCrawler {
            note: &non_product_loop.note(),
            reason: NonProductLoop::REASON,
        },
    )
    .await?;
    Ok(None)
}

impl CrawlerReviewRepository {
    /// Records the review cap's committed `park` of `listing_source_id`: its label in the source's
    /// log and a warning naming the source, which operators find in the crawler log.
    async fn log_review_cap_park(&self, listing_source_id: &ListingSourceId, park: ReviewCapPark) {
        tracing::warn!(
            event = "crawler.review.cap_parked",
            listing_source_id = %listing_source_id,
            opened_reviews = park.opened,
            window_hours = review_cap::REVIEW_CAP_WINDOW_HOURS,
            "The crawler parked a ListingSource that reached the daily cap of manual schema reviews"
        );
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::source_labelled(ReviewActor::System, park.request.label(), true)
                .with_park(park.stored.park),
        )
        .await;
    }
}

/// The candidate a new product-schema review opens with, and the stored removed-page templates it
/// read, which approval rebases the reviewed templates onto.
struct OpeningCandidate {
    candidate_payload: serde_json::Value,
    removed_page_schemas_base: serde_json::Value,
}

/// The row of a product-schema review [`place_schema_review`] inserts.
struct NewSchemaReviewRow<'a> {
    listing_source_id: &'a ListingSourceId,
    reason: &'a str,
    candidate_payload: serde_json::Value,
    validation_summary: serde_json::Value,
    status: &'a str,
    notes: Option<&'a str>,
    removed_page_schemas_base: serde_json::Value,
}

/// Inserts a pending URL-pattern review of `listing_source_id` with `candidate_payload` and
/// `validation_summary`, or finds the ListingSource's pending URL-pattern review when one is already
/// open. A ListingSource that does not exist is refused; the database allows one pending review per
/// source and artifact type.
async fn place_url_pattern_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    reason: &str,
    candidate_payload: serde_json::Value,
    validation_summary: serde_json::Value,
) -> Result<ReviewPlacement, ReviewRepositoryError> {
    let source_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM listing_sources \
         WHERE listing_source_id = $1 FOR KEY SHARE)",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_one(&mut **transaction)
    .await?;
    if !source_exists {
        return Err(ReviewRepositoryError::Database(sqlx::Error::RowNotFound));
    }
    let requested_review_id = CrawlerReviewId::new();
    let inserted = sqlx::query_scalar::<_, uuid::Uuid>(
        "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, validation_summary, reviewer_notes, reviewed) \
         VALUES ($1, $2, 'URL_PATTERN', 'PENDING_REVIEW', $3, $4, $5, NULL, NULL) \
         ON CONFLICT (listing_source_id) WHERE status = 'PENDING_REVIEW' AND artifact_type = 'URL_PATTERN' \
         DO NOTHING RETURNING review_id",
    )
    .bind(requested_review_id.as_uuid())
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(reason)
    .bind(candidate_payload)
    .bind(validation_summary)
    .fetch_optional(&mut **transaction)
    .await?;
    if let Some(review_id) = inserted {
        return Ok(ReviewPlacement::Opened(crawler_review_id_from_uuid(
            review_id,
        )?));
    }
    let review_id = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT review_id FROM crawler_reviews \
         WHERE listing_source_id = $1 \
           AND artifact_type = 'URL_PATTERN' AND status = 'PENDING_REVIEW' \
         ORDER BY created DESC LIMIT 1",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_one(&mut **transaction)
    .await?;
    Ok(ReviewPlacement::Joined(crawler_review_id_from_uuid(
        review_id,
    )?))
}

/// Inserts `row` as a new review, or joins the ListingSource's pending product-schema review when
/// `row` is pending and one is already open; the joined review stays locked for the transaction.
/// A review born decided is always inserted.
async fn place_schema_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: NewSchemaReviewRow<'_>,
) -> Result<ReviewPlacement, ReviewRepositoryError> {
    let requested_review_id = CrawlerReviewId::new();
    let inserted = if row.status == STATUS_PENDING_REVIEW {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, validation_summary, reviewer_notes, reviewed, removed_page_schemas_base) \
             VALUES ($1, $2, 'PRODUCT_SCHEMA', 'PENDING_REVIEW', $3, $4, $5, NULL, NULL, $6) \
             ON CONFLICT (listing_source_id) WHERE status = 'PENDING_REVIEW' AND artifact_type = 'PRODUCT_SCHEMA' \
             DO NOTHING RETURNING review_id",
        )
        .bind(requested_review_id.as_uuid())
        .bind(uuid::Uuid::from(*row.listing_source_id))
        .bind(row.reason)
        .bind(row.candidate_payload)
        .bind(row.validation_summary)
        .bind(row.removed_page_schemas_base)
        .fetch_optional(&mut **transaction)
        .await?
    } else {
        Some(
            sqlx::query_scalar::<_, uuid::Uuid>(
                "INSERT INTO crawler_reviews (review_id, listing_source_id, artifact_type, status, reason, candidate_payload, validation_summary, reviewer_notes, reviewed, removed_page_schemas_base) \
                 VALUES ($1, $2, 'PRODUCT_SCHEMA', $3, $4, $5, $6, $7, CASE WHEN $3 = 'PENDING_REVIEW' THEN NULL ELSE NOW() END, $8) \
                 RETURNING review_id",
            )
            .bind(requested_review_id.as_uuid())
            .bind(uuid::Uuid::from(*row.listing_source_id))
            .bind(row.status)
            .bind(row.reason)
            .bind(row.candidate_payload)
            .bind(row.validation_summary)
            .bind(row.notes)
            .bind(row.removed_page_schemas_base)
            .fetch_one(&mut **transaction)
            .await?,
        )
    };
    if let Some(review_id) = inserted {
        return Ok(ReviewPlacement::Opened(crawler_review_id_from_uuid(
            review_id,
        )?));
    }
    let review_id = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT review_id FROM crawler_reviews \
         WHERE listing_source_id = $1 AND artifact_type = 'PRODUCT_SCHEMA' AND status = 'PENDING_REVIEW' \
         ORDER BY created DESC LIMIT 1 FOR UPDATE",
    )
    .bind(uuid::Uuid::from(*row.listing_source_id))
    .fetch_one(&mut **transaction)
    .await?;
    Ok(ReviewPlacement::Joined(crawler_review_id_from_uuid(
        review_id,
    )?))
}

/// Attaches `pages` to the pending review `review_id` as waiting pages, whatever role they were
/// collected under: once per page under the reviewer-page identity, up to [`MAX_WAITING_PAGES`].
/// Drops the cached schema matrix when a page was attached, so the next refresh covers it. The
/// caller holds the review row lock.
async fn attach_waiting_pages(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    pages: &[SchemaReviewPageInput],
) -> Result<(), sqlx::Error> {
    let stored = sqlx::query_as::<_, (String, String)>(
        "SELECT url, role FROM crawler_review_pages WHERE review_id = $1",
    )
    .bind(review_id.as_uuid())
    .fetch_all(&mut **transaction)
    .await?;
    let mut waiting_pages = stored
        .iter()
        .filter(|(_, role)| role == PAGE_ROLE_WAITING_PAGE)
        .count();
    let mut identities = stored
        .iter()
        .filter_map(|(url, _)| ReviewPageIdentity::of_stored(url))
        .collect::<Vec<_>>();
    let mut attached = 0_usize;
    for page in pages {
        if waiting_pages >= MAX_WAITING_PAGES {
            break;
        }
        let Some(identity) = ReviewPageIdentity::of_stored(&page.url) else {
            continue;
        };
        if identities.contains(&identity) {
            continue;
        }
        insert_review_page(
            transaction,
            review_id,
            &page.url,
            PAGE_ROLE_WAITING_PAGE,
            &page.raw_html,
        )
        .await?;
        identities.push(identity);
        waiting_pages += 1;
        attached += 1;
    }
    if attached > 0 {
        drop_cached_schema_matrix(transaction, review_id).await?;
        debug!(
            review_id = %review_id,
            attached_pages = attached,
            waiting_pages,
            "Attached pages waiting on a pending product schema review"
        );
    }
    Ok(())
}

async fn insert_review_page(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    url: &str,
    role: &str,
    raw_html: &str,
) -> Result<(), sqlx::Error> {
    // The time of the write, not of the transaction's start, as the review's events record it: a
    // page that joins a pending review is written under its row lock, so a page written after a
    // verdict is stored as fetched after that verdict's event.
    sqlx::query(
        "INSERT INTO crawler_review_pages (review_page_id, review_id, url, role, html_hash, fetched) \
         VALUES ($1, $2, $3, $4, $5, clock_timestamp())",
    )
    .bind(CrawlerReviewPageId::new().as_uuid())
    .bind(review_id.as_uuid())
    .bind(url)
    .bind(role)
    .bind(sha256_hex(raw_html.as_bytes()))
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// The review's pages, seed and triggering pages first, each group in the order they joined.
async fn fetch_review_pages<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    review_id: CrawlerReviewId,
) -> Result<Vec<CrawlerReviewPage>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT review_page_id, review_id, url, role, html_hash, fetched, not_product_reason
         FROM crawler_review_pages
         WHERE review_id = $1
         ORDER BY
           CASE role
             WHEN 'PRIMARY' THEN 0
              WHEN 'TRIGGERING_GENERATION_PAGE' THEN 0
              WHEN 'TRIGGERING_REPAIR_PAGE' THEN 0
             ELSE 1
           END,
           created",
    )
    .bind(review_id.as_uuid())
    .fetch_all(executor)
    .await?;

    rows.into_iter().map(row_to_page).collect()
}

/// Drops the cached schema matrix, and the summary schema generation recorded of it, after the
/// review's page set changed.
async fn drop_cached_schema_matrix(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE crawler_reviews \
         SET validation_summary = validation_summary - 'schema_matrix' - 'schema_matrix_summary', \
             updated = NOW() \
         WHERE review_id = $1 AND jsonb_typeof(validation_summary) = 'object'",
    )
    .bind(review_id.as_uuid())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Locks the review and checks that `actor` may make `url` a reviewer page of it: the review is a
/// pending product schema review, or an approved one and `actor` is not a review agent, a review
/// agent's review does not wait for a human by `agent_decisions`, `url` is an http(s) URL on the
/// crawl host of the review's ListingSource, it is not a page of the review yet, and the reviewer
/// page limit is not reached. Returns the ListingSource's product URL pattern, once one is
/// decided.
async fn lock_reviewer_page_target(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    agent_decisions: &AgentDecisionPolicy,
    url: &Url,
) -> Result<Option<ProductUrlPattern>, ReviewRepositoryError> {
    let review = sqlx::query(
        "SELECT listing_source_id, artifact_type, status \
         FROM crawler_reviews WHERE review_id = $1 FOR UPDATE",
    )
    .bind(review_id.as_uuid())
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ReviewRepositoryError::NotFound(review_id))?;
    let status: String = review.try_get("status")?;
    check_actor_may_change(transaction, review_id, actor, &status, agent_decisions).await?;
    let artifact_type: String = review.try_get("artifact_type")?;
    if artifact_type != ARTIFACT_PRODUCT_SCHEMA {
        return Err(ReviewRepositoryError::UnsupportedArtifact(
            review_id,
            artifact_type,
        ));
    }
    if !matches!(status.as_str(), STATUS_PENDING_REVIEW | STATUS_APPROVED) {
        return Err(ReviewRepositoryError::NotPending(review_id));
    }

    let product_url_pattern = review_source_url_pattern(
        &mut **transaction,
        review.try_get::<uuid::Uuid, _>("listing_source_id")?,
        url,
    )
    .await?;

    let pages = sqlx::query_as::<_, (uuid::Uuid, String, String, bool)>(
        "SELECT review_page_id, url, role, not_product_reason IS NOT NULL \
         FROM crawler_review_pages WHERE review_id = $1",
    )
    .bind(review_id.as_uuid())
    .fetch_all(&mut **transaction)
    .await?;
    let identity = ReviewPageIdentity::of(url);
    if let Some((page_id, _, _, marked)) = pages.iter().find(|(_, page_url, _, _)| {
        ReviewPageIdentity::of_stored(page_url).as_ref() == Some(&identity)
    }) {
        return Err(duplicate_page_error(url, *page_id, *marked)?);
    }
    let reviewer_pages = pages
        .iter()
        .filter(|(_, _, role, _)| role == PAGE_ROLE_REVIEWER_ADDED)
        .count();
    if reviewer_pages >= MAX_REVIEWER_ADDED_PAGES {
        return Err(ReviewRepositoryError::ReviewPageLimitReached(review_id));
    }
    Ok(product_url_pattern)
}

/// The refusal of `url`, already the review page `page_id`: a page marked as no product page is
/// named, so whoever adds it again clears its mark instead.
fn duplicate_page_error(
    url: &Url,
    page_id: uuid::Uuid,
    marked: bool,
) -> Result<ReviewRepositoryError, sqlx::Error> {
    if !marked {
        return Ok(ReviewRepositoryError::DuplicateReviewPage(url.to_string()));
    }
    let review_page_id = CrawlerReviewPageId::try_from(page_id)
        .map_err(|source| persisted_object_id_error("CrawlerReviewPageId", page_id, source))?;
    Ok(ReviewRepositoryError::DuplicateMarkedReviewPage {
        url: url.to_string(),
        review_page_id,
    })
}

/// The approved product URL pattern of the ListingSource, `None` without one or when its regex
/// does not compile; a listing-row rule or product page selector that does not decode or parse
/// fails. A URL a reviewer may not add, off the ListingSource's crawl host or not an http(s) URL
/// on the default port without credentials, is refused.
async fn review_source_url_pattern<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: uuid::Uuid,
    url: &Url,
) -> Result<Option<ProductUrlPattern>, ReviewRepositoryError> {
    let (
        crawl_host,
        include,
        exclude,
        matching,
        requires_product_markup,
        listing_rows,
        product_page_selector,
    ) = sqlx::query_as::<
        _,
        (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
            Option<serde_json::Value>,
            Option<String>,
        ),
    >(
        "SELECT crawl_host, \
                CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern END, \
                CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern_exclude END, \
                CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern_matching END, \
                url_pattern_requires_product_markup, \
                CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern_listing_rows END, \
                CASE WHEN url_pattern_state = 'MATCHED' THEN url_pattern_product_page_selector END \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id)
    .fetch_optional(executor)
    .await?
    .unwrap_or_default();
    if !is_review_source_url(url, crawl_host.as_deref()) {
        return Err(ReviewRepositoryError::ReviewPageUrlNotAllowed(
            without_credentials(url).to_string(),
        ));
    }
    // A rule or a product page selector that does not decode, or whose selectors do not parse,
    // fails, so its listing pages or its other pages are never judged as product pages; a pattern
    // without either that does not compile reads as none, as before they existed.
    let listing_rows = listing_rows_from_persisted(listing_rows)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let has_rule = listing_rows.is_some() || product_page_selector.is_some();
    match UrlPatternMatching::from_persisted_column(matching.as_deref()).and_then(|matching| {
        ProductUrlPattern::from_stored(
            include.as_deref(),
            exclude.as_deref(),
            matching,
            requires_product_markup,
            listing_rows,
            product_page_selector.as_deref(),
        )
    }) {
        Ok(pattern) => Ok(pattern),
        Err(error) if has_rule => Err(sqlx::Error::Decode(Box::new(error)).into()),
        Err(_) => Ok(None),
    }
}

fn log_approved_schema_edit(
    review_id: CrawlerReviewId,
    actor: ReviewActor,
    listing_source_id: &ListingSourceId,
    schema_count: usize,
) {
    debug!(
        review_id = %review_id,
        actor = %actor,
        listing_source_id = %listing_source_id,
        schema_count,
        "Approved product schema edited from review console"
    );
}

async fn persist_product_schemas(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_source_id: &ListingSourceId,
    schemas: &[ProductCssSelectorSchema],
) -> Result<(), ReviewRepositoryError> {
    let product_schema = serde_json::to_value(schemas)?;
    sqlx::query(
        "INSERT INTO listing_source_product_schemas (listing_source_id, product_schema, created, updated) \
         VALUES ($1, $2, NOW(), NOW()) \
         ON CONFLICT (listing_source_id) DO UPDATE \
         SET product_schema = EXCLUDED.product_schema, updated = NOW()",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(product_schema)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

fn parse_product_schema_payload(
    payload: serde_json::Value,
) -> Result<Vec<ProductCssSelectorSchema>, ReviewRepositoryError> {
    match serde_json::from_value::<Vec<ProductCssSelectorSchema>>(payload.clone()) {
        Ok(schemas) => Ok(schemas),
        Err(_) => Ok(vec![serde_json::from_value(payload)?]),
    }
}

/// The review of `row`, with the agents' needs-repair rounds of it from `agent_rounds` (see
/// [`agent_repair_rounds`]) and whether it waits for a human by `agent_decisions`.
fn row_to_review(
    row: sqlx::postgres::PgRow,
    agent_rounds: &HashMap<CrawlerReviewId, AgentRounds>,
    agent_decisions: &AgentDecisionPolicy,
) -> Result<CrawlerReview, sqlx::Error> {
    let review_id = crawler_review_id_from_uuid(row.try_get("review_id")?)?;
    let status: String = row.try_get("status")?;
    let rounds = agent_rounds.get(&review_id).copied().unwrap_or_default();
    Ok(CrawlerReview {
        review_id,
        listing_source_id: listing_source_id_from_uuid(
            row.try_get::<uuid::Uuid, _>("listing_source_id")?,
        )?,
        listing_source_name: row.try_get("listing_source_name")?,
        listing_source_crawl_enabled: row.try_get("listing_source_crawl_enabled")?,
        listing_source_crawl_host: row.try_get("listing_source_crawl_host")?,
        artifact_type: row.try_get("artifact_type")?,
        human_required: agent_decisions.waits_for_human(&status, rounds),
        status,
        reason: row.try_get("reason")?,
        candidate_payload: row.try_get("candidate_payload")?,
        candidate_version: row.try_get("candidate_version")?,
        validation_summary: row.try_get("validation_summary")?,
        reviewer_notes: row.try_get("reviewer_notes")?,
        repair_request: row_to_repair_request(&row)?,
        agent_rounds: rounds.needs_repair,
        created: row.try_get("created")?,
        updated: row.try_get("updated")?,
        reviewed: row.try_get("reviewed")?,
    })
}

pub(crate) fn row_to_repair_request(
    row: &sqlx::postgres::PgRow,
) -> Result<Option<RepairRequest>, sqlx::Error> {
    match (
        row.try_get::<Option<OffsetDateTime>, _>("repair_requested")?,
        row.try_get::<Option<String>, _>("repair_note")?,
    ) {
        (None, None) => Ok(None),
        (Some(requested), Some(note)) => Ok(Some(RepairRequest { note, requested })),
        _ => Err(sqlx::Error::Decode(
            "a review's repair request must record both its time and its note".into(),
        )),
    }
}

fn row_to_page(row: sqlx::postgres::PgRow) -> Result<CrawlerReviewPage, sqlx::Error> {
    Ok(CrawlerReviewPage {
        review_page_id: crawler_review_page_id_from_uuid(row.try_get("review_page_id")?)?,
        review_id: crawler_review_id_from_uuid(row.try_get("review_id")?)?,
        url: row.try_get("url")?,
        role: row.try_get("role")?,
        html_hash: row.try_get("html_hash")?,
        fetched: row.try_get("fetched")?,
        not_product_reason: row.try_get("not_product_reason")?,
    })
}

fn row_to_review_url(row: sqlx::postgres::PgRow) -> Result<CrawlerReviewUrl, sqlx::Error> {
    Ok(CrawlerReviewUrl {
        review_url_id: crawler_review_url_id_from_uuid(row.try_get("review_url_id")?)?,
        review_id: crawler_review_id_from_uuid(row.try_get("review_id")?)?,
        url: row.try_get("url")?,
        previous_class: row.try_get("previous_class")?,
        current_pattern_match: row.try_get("current_pattern_match")?,
        candidate_pattern_match: row.try_get("candidate_pattern_match")?,
        candidate_class: row.try_get("candidate_class")?,
    })
}

#[derive(Debug, thiserror::Error)]
#[error("invalid persisted {object_type} UUID `{value}`")]
pub(crate) struct PersistedObjectIdError {
    pub(crate) object_type: &'static str,
    pub(crate) value: uuid::Uuid,
    #[source]
    source: domain_primitives::object_id::ObjectIdError,
}

fn persisted_object_id_error(
    object_type: &'static str,
    value: uuid::Uuid,
    source: domain_primitives::object_id::ObjectIdError,
) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(PersistedObjectIdError {
        object_type,
        value,
        source,
    }))
}

pub(crate) fn listing_source_id_from_uuid(
    value: uuid::Uuid,
) -> Result<ListingSourceId, sqlx::Error> {
    ListingSourceId::try_from(value)
        .map_err(|source| persisted_object_id_error("ListingSourceId", value, source))
}

pub(crate) fn crawler_review_id_from_uuid(
    value: uuid::Uuid,
) -> Result<CrawlerReviewId, sqlx::Error> {
    CrawlerReviewId::try_from(value)
        .map_err(|source| persisted_object_id_error("CrawlerReviewId", value, source))
}

fn crawler_review_page_id_from_uuid(value: uuid::Uuid) -> Result<CrawlerReviewPageId, sqlx::Error> {
    CrawlerReviewPageId::try_from(value)
        .map_err(|source| persisted_object_id_error("CrawlerReviewPageId", value, source))
}

fn crawler_review_url_id_from_uuid(value: uuid::Uuid) -> Result<CrawlerReviewUrlId, sqlx::Error> {
    CrawlerReviewUrlId::try_from(value)
        .map_err(|source| persisted_object_id_error("CrawlerReviewUrlId", value, source))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn append_manual_schema_edit(
    mut validation_summary: serde_json::Value,
    schema_count: usize,
) -> serde_json::Value {
    let edit = json!({
        "at": OffsetDateTime::now_utc().to_string(),
        "source": "review_console",
        "operation": "approved_schema_live_update",
        "schema_count": schema_count,
    });

    if !validation_summary.is_object() {
        validation_summary = json!({ "summary": validation_summary });
    }

    if let Some(object) = validation_summary.as_object_mut() {
        let edits = object
            .entry("manual_schema_edits")
            .or_insert_with(|| json!([]));
        if let Some(edits) = edits.as_array_mut() {
            edits.push(edit);
        } else {
            *edits = json!([edit]);
        }
    }
    validation_summary
}

#[cfg(test)]
mod tests {
    use super::{ReviewRepositoryError, append_manual_schema_edit};
    use crate::CrawlerReviewId;
    use serde_json::json;

    /// A review an agent handed over waits for a human whatever its rounds, so the refusal names
    /// the hand-over rather than a count of needs-repair verdicts that did not reach the cap.
    #[test]
    fn should_name_the_hand_over_or_the_capped_rounds_a_review_waits_for_a_human_after() {
        let refusal = |agent_rounds, handed_to_human| {
            ReviewRepositoryError::HumanRequired {
                review_id: CrawlerReviewId::new(),
                agent_rounds,
                handed_to_human,
                max_repair_rounds: 3,
            }
            .to_string()
        };

        let handed = refusal(1, true);
        assert!(
            handed.contains("waits for a human: a review agent or the crawler handed it to a human since a human last changed or judged it, or a human opened it to edit the live configuration; leave it"),
            "{handed}"
        );
        assert!(!handed.contains("needs-repair"), "{handed}");
        let capped = refusal(3, false);
        assert!(
            capped.contains("the review agents gave it 3 needs-repair verdicts since a human last changed or judged it, and CRAWLER_REVIEW_AGENT_MAX_REPAIR_ROUNDS is 3; leave it"),
            "{capped}"
        );
    }

    #[test]
    fn appends_manual_schema_edit_audit_entry() {
        let summary = json!({ "auto_schema_evaluation": { "confidence": "HIGH" } });

        let updated = append_manual_schema_edit(summary, 2);

        let edits = updated
            .get("manual_schema_edits")
            .and_then(serde_json::Value::as_array)
            .expect("manual edits should be an array");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0]["source"], "review_console");
        assert_eq!(edits[0]["operation"], "approved_schema_live_update");
        assert_eq!(edits[0]["schema_count"], 2);
        assert_eq!(
            updated["auto_schema_evaluation"]["confidence"],
            json!("HIGH")
        );
    }
}
