use crate::{CrawlerReviewEventId, CrawlerReviewId};
use listing_source_core::ListingSourceId;
use serde::{Deserialize, Serialize, Serializer};
use time::OffsetDateTime;

/// One accepted mutation of a review in its append-only event trail: who made it, what it did
/// and the review's candidate version after it.
#[derive(Debug, Clone, Serialize)]
pub struct CrawlerReviewEvent {
    pub event_id: CrawlerReviewEventId,
    pub review_id: CrawlerReviewId,
    pub actor: ReviewActor,
    pub action: ReviewEventAction,
    pub candidate_version: i64,
    /// The notes of a verdict: the needs-repair note, or the approval or rejection notes.
    pub notes: Option<String>,
    /// What the action keeps, such as the edited field, the page, or what an approval replaced
    /// in the ListingSource's live configuration.
    pub details: serde_json::Value,
    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,
}

/// An event of the trail as `GET /api/review-events` lists the events of all reviews: what
/// happened to which review and by whom, without the action's details, with the review's artifact
/// type and ListingSource.
#[derive(Debug, Clone, Serialize)]
pub struct ReviewEventSummary {
    pub event_id: CrawlerReviewEventId,
    pub review_id: CrawlerReviewId,
    pub artifact_type: String,
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: Option<String>,
    pub actor: ReviewActor,
    pub action: ReviewEventAction,
    pub candidate_version: i64,
    pub notes: Option<String>,
    /// The URL-pattern state an `APPROVED` event of a URL-pattern review made live, such as
    /// `NO_PATTERN`; `None` for every other event.
    pub approved_url_pattern_state: Option<String>,
    /// Whether a `REJECTED` event rests on the page classifier's verdicts, which the review agent
    /// runner sent with it (`docs/crawler/extraction-and-review.md#page-classifier`).
    pub classifier_rejection: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,
}

/// Who made a review mutation. The review console resolves it from the request's credential:
/// in `agent` authoring mode the author agent's generated token acts as `AgentAuthor` and the
/// reviewer agent's as `AgentReviewer`; the review token, a browser session and the `dev` binary's
/// local same-origin requests act as `Human`. `System` is the crawler itself, which approves an
/// inferred URL pattern directly in `auto` authoring mode; no request acts as it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewActor {
    Human,
    AgentAuthor,
    AgentReviewer,
    System,
}

impl ReviewActor {
    pub const ALL: [Self; 4] = [
        Self::Human,
        Self::AgentAuthor,
        Self::AgentReviewer,
        Self::System,
    ];

    /// The actors that are review agents, whose decisions the approval guard, the hourly cap and
    /// the four-eyes rule govern.
    pub const AGENTS: [Self; 2] = [Self::AgentAuthor, Self::AgentReviewer];

    /// The persisted and serialized name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "HUMAN",
            Self::AgentAuthor => "AGENT_AUTHOR",
            Self::AgentReviewer => "AGENT_REVIEWER",
            Self::System => "SYSTEM",
        }
    }

    /// The actor a persisted name stands for, or `None` for a name no actor has.
    pub fn from_persisted(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|actor| actor.as_str() == value)
    }

    pub const fn is_agent(self) -> bool {
        matches!(self, Self::AgentAuthor | Self::AgentReviewer)
    }

    /// Whether the actor may change what a review approves: its candidate, schema fields,
    /// removed-page declarations and pages. The reviewer agent only judges what the author agent or
    /// a human staged.
    pub const fn may_change_candidates(self) -> bool {
        !matches!(self, Self::AgentReviewer)
    }

    /// Whether the actor may approve or reject a review. The author agent stages candidates for
    /// the reviewer agent or a human to decide.
    pub const fn may_decide(self) -> bool {
        !matches!(self, Self::AgentAuthor)
    }

    /// Whether the actor may change a review that is no longer pending, such as the approved
    /// review whose candidate is live, where an edit rewrites the live configuration. Agents
    /// change only pending reviews, so they change live configuration only through an approval.
    pub const fn may_change_decided_reviews(self) -> bool {
        !self.is_agent()
    }

    /// Whether the actor may undo a decision, restoring the live configuration an approval replaced
    /// or revoking a rejection: only a human undoes a decision.
    pub const fn may_undo_decisions(self) -> bool {
        matches!(self, Self::Human)
    }
}

/// What a review mutation did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewEventAction {
    /// `POST /api/reviews/{id}/candidate`, which also declares removed pages, and
    /// `POST /api/reviews/{id}/sample-labels`: sample labels belong to the candidate.
    CandidateEdited,
    /// `POST /api/reviews/{id}/schema-field`.
    SchemaFieldEdited,
    /// `POST /api/reviews/{id}/pages`.
    PageAdded,
    /// `DELETE /api/review-pages/{id}`.
    PageRemoved,
    /// `POST /api/reviews/{id}/pages/{review_page_id}/not-product`: the author or a human marked a
    /// review page as no product page. It changes the review's pages, so it counts as a change of
    /// what the review approves.
    PageMarkedNotProduct,
    /// `DELETE /api/reviews/{id}/pages/{review_page_id}/not-product`: the mark was cleared.
    PageNotProductCleared,
    /// `POST /api/reviews/{id}/no-sold-page`: the author looked for a sold or unavailable page of
    /// the ListingSource and found none. It changes no candidate.
    NoSoldPageRecorded,
    /// `POST /api/reviews/{id}/no-sold-page/withdraw`: the author or a human withdrew the review's
    /// standing no-sold-page record, saying why, such as a sold page found since. The record stays
    /// in the trail and no longer counts. It changes no candidate.
    NoSoldPageWithdrawn,
    /// `POST /api/reviews/{id}/no-url-pattern-exclusion`: on a review the crawler holds for the
    /// non-product page loop, the author recorded why no exclusion of the URL pattern separates the
    /// review's pages from the shop's products. It changes no candidate.
    NoUrlPatternExclusionRecorded,
    RepairRequested,
    /// `POST /api/reviews/{id}/hand-to-human`: a review agent made the review wait for a human
    /// without a further needs-repair round, saying why in the event's notes.
    HandedToHuman,
    /// `POST /api/reviews/{id}/final-round`: the author agent opened the agents' final round on a
    /// review that would wait for a human, with the strongest model, before the source is parked.
    FinalRoundStarted,
    Approved,
    Rejected,
    /// `POST /api/reviews/{id}/restore`: a human brought back what the review's approval replaced.
    Restored,
    /// `POST /api/reviews/{id}/revoke-rejection`: a human lifted the non-product verdict the
    /// review's rejection gave its pages; the review stays rejected.
    RejectionRevoked,
}

impl ReviewEventAction {
    pub const ALL: [Self; 16] = [
        Self::CandidateEdited,
        Self::SchemaFieldEdited,
        Self::PageAdded,
        Self::PageRemoved,
        Self::PageMarkedNotProduct,
        Self::PageNotProductCleared,
        Self::NoSoldPageRecorded,
        Self::NoSoldPageWithdrawn,
        Self::NoUrlPatternExclusionRecorded,
        Self::RepairRequested,
        Self::HandedToHuman,
        Self::FinalRoundStarted,
        Self::Approved,
        Self::Rejected,
        Self::Restored,
        Self::RejectionRevoked,
    ];

    /// The persisted and serialized name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CandidateEdited => "CANDIDATE_EDITED",
            Self::SchemaFieldEdited => "SCHEMA_FIELD_EDITED",
            Self::PageAdded => "PAGE_ADDED",
            Self::PageRemoved => "PAGE_REMOVED",
            Self::PageMarkedNotProduct => "PAGE_MARKED_NOT_PRODUCT",
            Self::PageNotProductCleared => "PAGE_NOT_PRODUCT_CLEARED",
            Self::NoSoldPageRecorded => "NO_SOLD_PAGE_RECORDED",
            Self::NoSoldPageWithdrawn => "NO_SOLD_PAGE_WITHDRAWN",
            Self::NoUrlPatternExclusionRecorded => "NO_URL_PATTERN_EXCLUSION_RECORDED",
            Self::RepairRequested => "REPAIR_REQUESTED",
            Self::HandedToHuman => "HANDED_TO_HUMAN",
            Self::FinalRoundStarted => "FINAL_ROUND_STARTED",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
            Self::Restored => "RESTORED",
            Self::RejectionRevoked => "REJECTION_REVOKED",
        }
    }

    /// The action a persisted name stands for, or `None` for a name no action has.
    pub fn from_persisted(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|action| action.as_str() == value)
    }

    /// The actions that change what a review approves: its candidate, removed-page declarations
    /// included, and its pages. An agent that made one of them on a review never approves it.
    pub const CHANGES_CANDIDATE: [Self; 6] = [
        Self::CandidateEdited,
        Self::SchemaFieldEdited,
        Self::PageAdded,
        Self::PageRemoved,
        Self::PageMarkedNotProduct,
        Self::PageNotProductCleared,
    ];
}

/// Why a review agent handed a review to a human (`POST /api/reviews/{id}/hand-to-human`): a
/// short stable cause that logs and the event trail group by, while the agent's own reasoning
/// stays in the event's note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HandoverReason {
    /// The author reported `NEEDS_HUMAN`: it cannot decide the review from what it can read.
    NeedsHuman,
    /// The author reported `NOTHING_TO_STAGE` on a candidate the reviewer already judged, so a
    /// reviewer process would only repeat its verdict.
    NothingToStageAfterReview,
}

impl HandoverReason {
    /// The name `crawler.review.decided` and the runner's logs carry, in the lower-case vocabulary
    /// of their other values.
    pub const fn log_name(self) -> &'static str {
        match self {
            Self::NeedsHuman => "needs_human",
            Self::NothingToStageAfterReview => "nothing_to_stage_after_review",
        }
    }
}

/// What brought a review to the agents' final round: the step after which it would have waited
/// for a human. The `FINAL_ROUND_STARTED` event keeps it as its details' `after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FinalRoundCause {
    /// The agents' needs-repair rounds reached the cap.
    RepairCap,
    /// An agent, or the crawler's non-product page loop guard, handed the review to a human.
    HandedOver,
    /// The final round ended on the reviewer's needs-repair verdict of a candidate the approval
    /// guard passes, and an arbiter judges it once more.
    Arbitration,
}

impl FinalRoundCause {
    /// The name the logs carry, as [`HandoverReason::log_name`].
    pub const fn log_name(self) -> &'static str {
        match self {
            Self::RepairCap => "repair_cap",
            Self::HandedOver => "handed_over",
            Self::Arbitration => "arbitration",
        }
    }
}

/// Why the crawler itself, not an agent, handed a review it opened to a human. The
/// `HANDED_TO_HUMAN` event keeps it as its details' `reason`, beside the agents' [`HandoverReason`]
/// values, which no agent may send for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SystemHandoverReason {
    /// The ListingSource's latest product-schema reviews kept closing with their pages ruled no
    /// product pages, so its URL pattern likely takes non-product pages
    /// (`docs/crawler/extraction-and-review.md`, non-product page loop).
    NonProductPageLoop,
    /// A human opened the review from the ListingSource's page to edit its live configuration, so
    /// it stays with humans until it is decided (`docs/crawler/extraction-and-review.md`, human
    /// edits of the live configuration).
    HumanEdit,
}

impl SystemHandoverReason {
    /// The name the logs carry, as [`HandoverReason::log_name`].
    pub const fn log_name(self) -> &'static str {
        match self {
            Self::NonProductPageLoop => "non_product_page_loop",
            Self::HumanEdit => "human_edit",
        }
    }
}

/// What the author agent names as the obstacle a human must take over, as its report's
/// `handover_category` says. It is the agent's own account, so the reasons that are the runner's
/// decision stay in [`HandoverReason`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HandoverCategory {
    /// The author named none: it staged or skipped, or its report predates the category.
    #[default]
    None,
    /// The pages or the URL sample cannot be read, such as behind a login wall or bot challenge.
    PagesUnreadable,
    /// The URL sample supports no defensible shop-wide distinction of product URLs.
    NoShopWidePattern,
    /// The current candidate is right; the reviewer's verdict asks for nothing the author can
    /// change.
    CandidateAlreadyHolds,
    /// No candidate can work, such as a required value missing from the pages.
    NoWorkableCandidate,
    Other,
}

impl HandoverCategory {
    /// The name the logs carry, as [`HandoverReason::log_name`].
    pub const fn log_name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PagesUnreadable => "pages_unreadable",
            Self::NoShopWidePattern => "no_shop_wide_pattern",
            Self::CandidateAlreadyHolds => "candidate_already_holds",
            Self::NoWorkableCandidate => "no_workable_candidate",
            Self::Other => "other",
        }
    }
}

/// Why a review agent handed a review to a human: the runner's reason and the author's category,
/// which `POST /api/reviews/{id}/hand-to-human` takes and the `HANDED_TO_HUMAN` event keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverCause {
    pub reason: HandoverReason,
    pub category: HandoverCategory,
}

impl std::fmt::Display for ReviewActor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ReviewActor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl Serialize for ReviewEventAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_back_every_persisted_actor_and_refuse_any_other_name() {
        for actor in ReviewActor::ALL {
            assert_eq!(ReviewActor::from_persisted(actor.as_str()), Some(actor));
            assert_eq!(
                serde_json::to_value(actor).ok(),
                Some(serde_json::Value::from(actor.as_str()))
            );
        }
        for unknown in ["human", "Agent", "AGENT", "", "ROBOT", "AGENT_OBSERVER"] {
            assert_eq!(ReviewActor::from_persisted(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn should_let_only_a_human_undo_a_decision() {
        for actor in ReviewActor::ALL {
            assert_eq!(
                actor.may_undo_decisions(),
                actor == ReviewActor::Human,
                "{actor}"
            );
        }
    }

    #[test]
    fn should_let_no_agent_change_anything_but_pending_reviews() {
        for actor in ReviewActor::ALL {
            assert_eq!(
                actor.may_change_decided_reviews(),
                !ReviewActor::AGENTS.contains(&actor),
                "{actor}"
            );
        }
    }

    /// The author agent stages and the reviewer agent decides, so neither does the other's part;
    /// humans and the crawler do both.
    #[rstest::rstest]
    #[case::human(ReviewActor::Human, true, true)]
    #[case::author(ReviewActor::AgentAuthor, true, false)]
    #[case::reviewer(ReviewActor::AgentReviewer, false, true)]
    #[case::system(ReviewActor::System, true, true)]
    fn should_split_staging_and_deciding_between_the_agent_roles(
        #[case] actor: ReviewActor,
        #[case] changes_candidates: bool,
        #[case] decides: bool,
    ) {
        assert_eq!(actor.may_change_candidates(), changes_candidates);
        assert_eq!(actor.may_decide(), decides);
        assert_eq!(actor.is_agent(), ReviewActor::AGENTS.contains(&actor));
    }

    /// Marking a page and clearing the mark change what a review approves, as adding a page does.
    #[test]
    fn should_count_marking_a_page_as_no_product_as_a_change_of_what_the_review_approves() {
        for action in [
            ReviewEventAction::PageMarkedNotProduct,
            ReviewEventAction::PageNotProductCleared,
        ] {
            assert!(
                ReviewEventAction::CHANGES_CANDIDATE.contains(&action),
                "{action:?}"
            );
        }
        assert!(
            !ReviewEventAction::CHANGES_CANDIDATE.contains(&ReviewEventAction::NoSoldPageRecorded)
        );
    }

    #[test]
    fn should_read_back_every_persisted_action_and_refuse_any_other_name() {
        for action in ReviewEventAction::ALL {
            assert_eq!(
                ReviewEventAction::from_persisted(action.as_str()),
                Some(action)
            );
            assert_eq!(
                serde_json::to_value(action).ok(),
                Some(serde_json::Value::from(action.as_str()))
            );
        }
        for unknown in ["approved", "CandidateEdited", "", "RESTORE"] {
            assert_eq!(
                ReviewEventAction::from_persisted(unknown),
                None,
                "{unknown}"
            );
        }
    }

    #[test]
    fn should_persist_hand_over_reasons_in_screaming_snake_case_and_refuse_unknown_ones() {
        for (reason, persisted) in [
            (HandoverReason::NeedsHuman, "NEEDS_HUMAN"),
            (
                HandoverReason::NothingToStageAfterReview,
                "NOTHING_TO_STAGE_AFTER_REVIEW",
            ),
        ] {
            assert_eq!(
                serde_json::to_value(reason).ok(),
                Some(serde_json::Value::from(persisted))
            );
            assert_eq!(
                serde_json::from_value::<HandoverReason>(persisted.into()).ok(),
                Some(reason)
            );
        }
        assert!(serde_json::from_value::<HandoverReason>("needs_human".into()).is_err());
    }

    /// An agent's hand-over payload names a [`HandoverReason`], so it cannot claim the crawler's.
    #[test]
    fn should_persist_the_crawler_s_hand_over_reason_apart_from_the_agents_reasons() {
        for (reason, persisted) in [
            (
                SystemHandoverReason::NonProductPageLoop,
                "NON_PRODUCT_PAGE_LOOP",
            ),
            (SystemHandoverReason::HumanEdit, "HUMAN_EDIT"),
        ] {
            assert_eq!(
                serde_json::to_value(reason).ok(),
                Some(serde_json::Value::from(persisted))
            );
            assert!(serde_json::from_value::<HandoverReason>(persisted.into()).is_err());
        }
    }

    #[test]
    fn should_persist_hand_over_categories_in_screaming_snake_case() {
        for (category, persisted) in [
            (HandoverCategory::None, "NONE"),
            (HandoverCategory::PagesUnreadable, "PAGES_UNREADABLE"),
            (HandoverCategory::NoShopWidePattern, "NO_SHOP_WIDE_PATTERN"),
            (
                HandoverCategory::CandidateAlreadyHolds,
                "CANDIDATE_ALREADY_HOLDS",
            ),
            (
                HandoverCategory::NoWorkableCandidate,
                "NO_WORKABLE_CANDIDATE",
            ),
            (HandoverCategory::Other, "OTHER"),
        ] {
            assert_eq!(
                serde_json::to_value(category).ok(),
                Some(serde_json::Value::from(persisted))
            );
            assert_eq!(
                category.log_name(),
                persisted.to_ascii_lowercase(),
                "{persisted}"
            );
        }
        assert!(serde_json::from_value::<HandoverCategory>("LOGIN_WALL".into()).is_err());
    }
}
