//! Whether a ListingSource's own terms (AGB, terms of use, legal notice) allow the crawler, decided
//! before it is crawled: a refused permission, like robots.txt, not an eligibility question. In
//! `agent` mode the author agent decides it from the terms pages it reads; a human may decide or
//! clear any source's. The clauses that refuse the crawler are in
//! `docs/provider-eligibility.md#crawl-eligibility`; the gate and its schedule in
//! `docs/crawler/README.md#terms-check`.

use super::source_label::is_quotation_mark;
use super::{
    MAX_SOURCE_LABEL_NOTE_CHARS, ParkSchedule, ReviewActor, SourceLabel, SourceLabelError,
    SourceLabelNote,
};
use crate::authoring::CrawlerAuthoringMode;
use listing_source_core::ListingSourceId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use url::Url;

/// What a terms decision found. Serialized and persisted by its `SCREAMING_SNAKE_CASE` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermsVerdict {
    /// Terms were found and read, and nothing in them refuses the crawler.
    Allowed,
    /// The shop publishes no terms the decider could find: a missing AGB is no refusal.
    NoTerms,
    /// The terms refuse the crawler; the decision quotes the clause and sets `TERMS_DISALLOWED`.
    Disallowed,
    /// Terms exist but could not be read or judged, such as behind a bot challenge or as an
    /// unreadable PDF, or a clause is unclear. Fails closed: the source is not crawled.
    Undecided,
    /// The shop agreed in writing that Aura Historia may crawl it, which overrides its terms. Only
    /// a human records it.
    #[schemars(skip)]
    PartnerConsent,
}

impl TermsVerdict {
    pub const ALL: [Self; 5] = [
        Self::Allowed,
        Self::NoTerms,
        Self::Disallowed,
        Self::Undecided,
        Self::PartnerConsent,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "ALLOWED",
            Self::NoTerms => "NO_TERMS",
            Self::Disallowed => "DISALLOWED",
            Self::Undecided => "UNDECIDED",
            Self::PartnerConsent => "PARTNER_CONSENT",
        }
    }

    pub fn from_persisted(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|verdict| verdict.as_str() == value)
    }

    /// Whether the verdict lets the scope refresh crawl the source.
    pub const fn admits_crawl(self) -> bool {
        matches!(self, Self::Allowed | Self::NoTerms | Self::PartnerConsent)
    }

    /// Whether only a human may record the verdict.
    pub const fn is_human_only(self) -> bool {
        matches!(self, Self::PartnerConsent)
    }

    /// Whether the decision reads the terms pages again when it is stored, to fingerprint their
    /// text: the verdicts that rest on terms that were read.
    pub const fn reads_terms(self) -> bool {
        matches!(self, Self::Allowed | Self::Disallowed)
    }
}

/// Whether a ListingSource's terms must admit the crawler before it is crawled
/// (`docs/crawler/README.md#terms-check`). The gate is keyed on the source alone: it holds
/// whatever else the scope or a label decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermsGate {
    /// A source is crawled only once its terms admit it; a source that existed before the terms
    /// check did is crawled while it waits for its first terms decision.
    Required,
    /// No terms decision holds back crawling.
    Off,
}

impl TermsGate {
    /// The gate of `mode`: only the review agents of `agent` mode decide terms, so only that mode
    /// waits for a decision.
    pub const fn of(mode: CrawlerAuthoringMode) -> Self {
        if mode.has_review_agents() {
            Self::Required
        } else {
            Self::Off
        }
    }

    pub const fn is_required(self) -> bool {
        matches!(self, Self::Required)
    }
}

/// The most terms pages one decision names.
pub const MAX_TERMS_PAGES: usize = 4;

/// The fewest and most characters of a quoted clause.
pub const MIN_TERMS_CLAUSE_CHARS: usize = super::MIN_QUOTED_CLAUSE_CHARS;
pub const MAX_TERMS_CLAUSE_CHARS: usize = 300;

/// How long an `ALLOWED` or `NO_TERMS` decision stands before the terms are checked again: an
/// `ALLOWED` one by fingerprint, without an LLM, a `NO_TERMS` one by the agents, since a fingerprint
/// cannot find terms a shop added.
pub const TERMS_RECHECK_INTERVAL_DAYS: i64 = 30;

/// How long a review agent's `UNDECIDED` stands before the agents try the source again while they
/// still retry it daily: most come from a terms page that was out of reach for the moment.
pub const AGENT_UNDECIDED_RETRY_HOURS: i64 = 24;

/// How many daily `UNDECIDED` decisions of the review agents in a row a source gets, since its
/// terms history last recorded anything else, before the agents give it their final round; every later try is a
/// final round too, on the park schedule.
pub const AGENT_UNDECIDED_BEFORE_FINAL_ROUND: u32 = 3;

impl ParkSchedule {
    /// The wait after a source's `undecided`-th agent `UNDECIDED` terms decision in a row, the one
    /// just decided included: a day while the agents retry it
    /// daily and before their final round, then the park schedule from its first interval on.
    pub fn terms_retry_after(&self, undecided: u32) -> Duration {
        if undecided <= AGENT_UNDECIDED_BEFORE_FINAL_ROUND {
            return Duration::hours(AGENT_UNDECIDED_RETRY_HOURS);
        }
        self.label_retry_after(undecided - AGENT_UNDECIDED_BEFORE_FINAL_ROUND)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TermsDecisionError {
    #[error(transparent)]
    Note(#[from] SourceLabelError),
    #[error("a terms decision names at most {MAX_TERMS_PAGES} terms pages")]
    TooManyPages,
    #[error("a terms page must be an absolute http(s) URL: {0}")]
    InvalidPage(String),
    #[error("an ALLOWED decision names the terms pages it read in terms_urls")]
    AllowedNeedsPages,
    #[error(
        "a NO_TERMS decision names no terms page; when terms exist but cannot be read, decide UNDECIDED"
    )]
    NoTermsWithPages,
    #[error(
        "a DISALLOWED decision quotes the refusing clause word for word in clause and names the page it is on in clause_url, one of terms_urls"
    )]
    DisallowedNeedsClause,
    #[error("only a DISALLOWED decision quotes a clause")]
    ClauseWithoutDisallowed,
    #[error(
        "the clause must be {MIN_TERMS_CLAUSE_CHARS} to {MAX_TERMS_CLAUSE_CHARS} characters, quoted word for word"
    )]
    ClauseLength,
}

/// A clause of a shop's terms, quoted word for word: trimmed, [`MIN_TERMS_CLAUSE_CHARS`] to
/// [`MAX_TERMS_CLAUSE_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermsClause(String);

impl TermsClause {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TermsClause {
    type Error = TermsDecisionError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let trimmed = value
            .trim()
            .trim_matches(|c: char| super::source_label::is_quotation_mark(c))
            .trim();
        let chars = trimmed.chars().count();
        if !(MIN_TERMS_CLAUSE_CHARS..=MAX_TERMS_CLAUSE_CHARS).contains(&chars) {
            return Err(TermsDecisionError::ClauseLength);
        }
        Ok(Self(trimmed.to_owned()))
    }
}

/// The clause a `DISALLOWED` decision quotes and the page it was read on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusingClause {
    clause: TermsClause,
    page: Url,
    /// The note of the `TERMS_DISALLOWED` label the decision sets: the clause in quotation marks
    /// and the page's URL, which a label note of that label must carry.
    label_note: SourceLabelNote,
}

impl RefusingClause {
    fn new(clause: TermsClause, page: Url) -> Result<Self, SourceLabelError> {
        let label_note = terms_label_note(&clause, &page)?;
        Ok(Self {
            clause,
            page,
            label_note,
        })
    }

    pub fn clause(&self) -> &TermsClause {
        &self.clause
    }

    pub fn page(&self) -> &Url {
        &self.page
    }

    pub fn label_note(&self) -> &SourceLabelNote {
        &self.label_note
    }
}

/// The note of the `TERMS_DISALLOWED` label of `clause` on `page`: the clause in quotation marks,
/// its own quotation marks turned into apostrophes so the note's quote stays one, then the page's
/// URL. A clause too long to leave the URL room in a note is cut with an ellipsis; the URL is never
/// cut.
fn terms_label_note(clause: &TermsClause, page: &Url) -> Result<SourceLabelNote, SourceLabelError> {
    let link = format!(" ({page})");
    let room = MAX_SOURCE_LABEL_NOTE_CHARS.saturating_sub(link.chars().count() + 2);
    let quoted: Vec<char> = clause
        .as_str()
        .chars()
        .map(|c| if is_quotation_mark(c) { '\'' } else { c })
        .collect();
    let quoted: String = if quoted.len() > room {
        quoted[..room.saturating_sub(1)]
            .iter()
            .chain(std::iter::once(&'…'))
            .collect()
    } else {
        quoted.into_iter().collect()
    };
    SourceLabelNote::try_from(format!("“{quoted}”{link}"))
}

/// A terms decision as decided: the verdict, the terms pages read, the clause of a `DISALLOWED`
/// one and the note with the evidence, which every decision carries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TermsDecisionPayload")]
pub struct TermsDecision {
    verdict: TermsVerdict,
    terms_urls: Vec<Url>,
    refusing_clause: Option<RefusingClause>,
    note: SourceLabelNote,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TermsDecisionPayload {
    verdict: TermsVerdict,
    note: String,
    #[serde(default)]
    terms_urls: Vec<String>,
    #[serde(default)]
    clause: Option<String>,
    #[serde(default)]
    clause_url: Option<String>,
}

impl TermsDecision {
    pub fn new(
        verdict: TermsVerdict,
        terms_urls: Vec<Url>,
        clause: Option<(TermsClause, Url)>,
        note: SourceLabelNote,
    ) -> Result<Self, TermsDecisionError> {
        let mut pages: Vec<Url> = Vec::with_capacity(terms_urls.len());
        for mut page in terms_urls {
            if !matches!(page.scheme(), "http" | "https") || page.host_str().is_none() {
                return Err(TermsDecisionError::InvalidPage(page.to_string()));
            }
            page.set_fragment(None);
            if !pages.contains(&page) {
                pages.push(page);
            }
        }
        if pages.len() > MAX_TERMS_PAGES {
            return Err(TermsDecisionError::TooManyPages);
        }
        match verdict {
            TermsVerdict::Allowed if pages.is_empty() => {
                return Err(TermsDecisionError::AllowedNeedsPages);
            }
            TermsVerdict::NoTerms if !pages.is_empty() => {
                return Err(TermsDecisionError::NoTermsWithPages);
            }
            _ => {}
        }
        let refusing_clause = match (verdict, clause) {
            (TermsVerdict::Disallowed, Some((clause, mut page))) => {
                page.set_fragment(None);
                if !pages.contains(&page) {
                    return Err(TermsDecisionError::DisallowedNeedsClause);
                }
                Some(RefusingClause::new(clause, page)?)
            }
            (TermsVerdict::Disallowed, None) => {
                return Err(TermsDecisionError::DisallowedNeedsClause);
            }
            (_, Some(_)) => return Err(TermsDecisionError::ClauseWithoutDisallowed),
            (_, None) => None,
        };
        Ok(Self {
            verdict,
            terms_urls: pages,
            refusing_clause,
            note,
        })
    }

    pub fn verdict(&self) -> TermsVerdict {
        self.verdict
    }

    pub fn terms_urls(&self) -> &[Url] {
        &self.terms_urls
    }

    pub fn refusing_clause(&self) -> Option<&RefusingClause> {
        self.refusing_clause.as_ref()
    }

    pub fn note(&self) -> &SourceLabelNote {
        &self.note
    }

    /// The same decision with its terms pages as the source's crawl host spells them, in their
    /// order and once each, and its label note linking the refusing clause's page in that
    /// spelling; `pages` holds one URL for each of [`Self::terms_urls`].
    pub fn with_pages(mut self, pages: Vec<Url>) -> Result<Self, TermsDecisionError> {
        if let Some(refusing) = self.refusing_clause.take() {
            let page = self
                .terms_urls
                .iter()
                .position(|url| url == &refusing.page)
                .and_then(|position| pages.get(position))
                .cloned()
                .unwrap_or(refusing.page);
            self.refusing_clause = Some(RefusingClause::new(refusing.clause, page)?);
        }
        self.terms_urls = Vec::with_capacity(pages.len());
        for page in pages {
            if !self.terms_urls.contains(&page) {
                self.terms_urls.push(page);
            }
        }
        Ok(self)
    }
}

impl TryFrom<TermsDecisionPayload> for TermsDecision {
    type Error = TermsDecisionError;

    fn try_from(payload: TermsDecisionPayload) -> Result<Self, Self::Error> {
        let page = |raw: &str| {
            Url::parse(raw.trim()).map_err(|_| TermsDecisionError::InvalidPage(raw.to_owned()))
        };
        let terms_urls = payload
            .terms_urls
            .iter()
            .map(|raw| page(raw))
            .collect::<Result<Vec<_>, _>>()?;
        let clause = match (payload.clause, payload.clause_url) {
            (Some(clause), Some(clause_url)) => {
                Some((TermsClause::try_from(clause)?, page(&clause_url)?))
            }
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) if payload.verdict == TermsVerdict::Disallowed => {
                return Err(TermsDecisionError::DisallowedNeedsClause);
            }
            _ => return Err(TermsDecisionError::ClauseWithoutDisallowed),
        };
        Self::new(
            payload.verdict,
            terms_urls,
            clause,
            SourceLabelNote::try_from(payload.note)?,
        )
    }
}

/// The text of a terms page as a decision and a recheck compare it: the readable text of the page,
/// letters and digits only, lower-cased, with every other run of characters a single space, so a
/// quoted clause is found whatever its quotation marks, punctuation, line breaks or markup.
pub fn normalized_terms_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if space && !normalized.is_empty() {
                normalized.push(' ');
            }
            space = false;
            normalized.push(c);
        } else {
            space = true;
        }
    }
    normalized
}

/// Whether the clause appears word for word in the normalised text of its page.
pub fn page_quotes_clause(normalized_page_text: &str, clause: &TermsClause) -> bool {
    let clause = normalized_terms_text(clause.as_str());
    !clause.is_empty() && normalized_page_text.contains(&clause)
}

/// The fingerprint of a decision's terms: the SHA-256 hex digest of each page's URL and normalised
/// text, in the order of the URLs, so the same pages with the same text always give the same
/// fingerprint and any change to a page's text changes it.
pub fn terms_fingerprint<'a>(pages: impl IntoIterator<Item = (&'a Url, &'a str)>) -> String {
    let mut pages: Vec<(&Url, &str)> = pages.into_iter().collect();
    pages.sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
    let mut hasher = Sha256::new();
    for (url, normalized_text) in pages {
        hasher.update(url.as_str().as_bytes());
        hasher.update([0]);
        hasher.update(normalized_text.as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The terms decision a ListingSource carries, with who decided it and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppliedTerms {
    pub verdict: TermsVerdict,
    pub note: String,
    pub clause: Option<String>,
    pub terms_urls: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub decided_at: OffsetDateTime,
    pub decided_by: ReviewActor,
    /// When the text of the terms pages was last read and found to be the decided text.
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// When the agents decide the terms again while the decision stands, if they do.
    #[serde(with = "time::serde::rfc3339::option")]
    pub retry_at: Option<OffsetDateTime>,
}

/// What a decided terms decision did to the source's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermsLabelEffect {
    /// The label stayed as it was.
    None,
    /// A `DISALLOWED` decision set `TERMS_DISALLOWED`, replacing the label the source had, if
    /// any, which stays in its label history.
    Labelled,
    /// A human's decision that admits crawling cleared the source's `TERMS_DISALLOWED`.
    ClearedLabel,
}

/// The answer to a decided terms decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TermsOutcome {
    #[serde(flatten)]
    pub applied: AppliedTerms,
    pub label_effect: TermsLabelEffect,
    /// The label the source carries after the decision, if any.
    pub label: Option<SourceLabel>,
}

/// What one entry of a ListingSource's terms history did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermsEventKind {
    /// A decision, replacing the one the source had, if any.
    Decided,
    /// The decision was cleared, so the source waits for a new one.
    Cleared,
    /// A recheck found the terms text changed, which cleared the decision.
    TermsChanged,
}

impl TermsEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decided => "DECIDED",
            Self::Cleared => "CLEARED",
            Self::TermsChanged => "TERMS_CHANGED",
        }
    }

    pub fn from_persisted(value: &str) -> Option<Self> {
        [Self::Decided, Self::Cleared, Self::TermsChanged]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }
}

/// One entry of a ListingSource's append-only terms history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TermsEvent {
    pub event: TermsEventKind,
    pub verdict: Option<TermsVerdict>,
    pub note: Option<String>,
    pub clause: Option<String>,
    pub terms_urls: Vec<String>,
    pub actor: ReviewActor,
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: OffsetDateTime,
}

/// A ListingSource the agents decide the terms of, as the terms queue lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceAwaitingTerms {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    /// The start page the decider opens first.
    pub crawl_root_url: String,
    pub crawl_host: String,
    /// The source existed before the terms check did: it is crawled while it waits.
    pub backfill: bool,
    /// The decision that stands and is decided again, if any: an `UNDECIDED` the agents retry, a
    /// `NO_TERMS` whose interval passed, terms a recheck could not read.
    pub earlier_verdict: Option<TermsVerdict>,
    /// The note of that decision, as evidence.
    pub earlier_note: Option<String>,
    /// The terms pages that decision read, where the decider looks first.
    pub earlier_terms_urls: Vec<String>,
    /// Whether this try is the agents' final round: their daily `UNDECIDED` tries since a human
    /// last decided are spent, so the strongest model decides, and a further `UNDECIDED` parks
    /// the source.
    pub final_round: bool,
}

/// How a recheck found a source's `ALLOWED` terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermsRecheckOutcome {
    /// The text is the decided text: the decision stands for another interval.
    Unchanged,
    /// The text changed: the decision is cleared, crawling stops, and the agents decide again.
    Changed,
    /// A terms page could not be read: the decision stands, and the agents decide again now.
    Unreadable,
}

/// A source a recheck read the terms of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermsRecheck {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    pub outcome: TermsRecheckOutcome,
}

/// An `ALLOWED` decision due for its recheck: the pages it read and their fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermsDueForRecheck {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    pub terms_urls: Vec<Url>,
    pub fingerprint: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    fn note(text: &str) -> SourceLabelNote {
        SourceLabelNote::try_from(text.to_owned()).unwrap_or_else(|error| panic!("{error}"))
    }

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap_or_else(|error| panic!("{error}"))
    }

    fn clause(text: &str) -> TermsClause {
        TermsClause::try_from(text.to_owned()).unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn should_round_trip_every_verdict_by_its_persisted_name() {
        for verdict in TermsVerdict::ALL {
            assert_eq!(
                Some(verdict),
                TermsVerdict::from_persisted(verdict.as_str())
            );
            assert_eq!(
                serde_json::json!(verdict.as_str()),
                serde_json::to_value(verdict).unwrap_or_else(|error| panic!("{error}"))
            );
        }
        assert_eq!(None, TermsVerdict::from_persisted("allowed"));
    }

    #[test]
    fn should_crawl_only_on_a_verdict_that_admits_it() {
        let admitting: Vec<TermsVerdict> = TermsVerdict::ALL
            .into_iter()
            .filter(|verdict| verdict.admits_crawl())
            .collect();
        assert_eq!(
            vec![
                TermsVerdict::Allowed,
                TermsVerdict::NoTerms,
                TermsVerdict::PartnerConsent
            ],
            admitting
        );
    }

    #[test]
    fn should_leave_partner_consent_out_of_the_agents_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(TermsVerdict))
            .unwrap_or_else(|error| panic!("{error}"))
            .to_string();
        assert!(!schema.contains("PARTNER_CONSENT"), "{schema}");
        assert!(schema.contains("DISALLOWED"), "{schema}");
    }

    #[test]
    fn should_retry_an_undecided_daily_then_on_the_park_schedule() {
        let schedule = ParkSchedule::new(NonZeroU32::new(30).unwrap_or(NonZeroU32::MIN));
        let waits: Vec<Duration> = (1..=6)
            .map(|undecided| schedule.terms_retry_after(undecided))
            .collect();
        assert_eq!(
            vec![
                Duration::hours(24),
                Duration::hours(24),
                Duration::hours(24),
                Duration::days(30),
                Duration::days(60),
                Duration::days(120),
            ],
            waits
        );
    }

    #[test]
    fn should_quote_the_clause_and_link_its_page_in_the_label_note() {
        let decision = TermsDecision::new(
            TermsVerdict::Disallowed,
            vec![url("https://shop.example/agb/#p7")],
            Some((
                clause("„Das automatisierte Auslesen von Daten ist untersagt.“"),
                url("https://shop.example/agb/"),
            )),
            note("§ 7 of /agb/ bans automated reading"),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        let refusing = decision
            .refusing_clause()
            .unwrap_or_else(|| panic!("a clause"));
        assert_eq!(
            "“Das automatisierte Auslesen von Daten ist untersagt.” (https://shop.example/agb/)",
            refusing.label_note().as_str()
        );
        assert!(
            crate::review::model::SourceLabelRequest::new(
                SourceLabel::TermsDisallowed,
                Some(refusing.label_note().clone())
            )
            .is_ok(),
            "the label note passes the label's own rule"
        );
    }

    /// The label note links the page as the crawl host spells it, keeps its quote one quote when
    /// the clause quotes a word itself, and cuts a clause rather than its link when both would
    /// not fit; the pages that spelling makes one are named once.
    #[test]
    fn should_keep_the_label_note_a_valid_quote_and_link_of_the_page_the_source_reads() {
        let label = |note: &SourceLabelNote| {
            crate::review::model::SourceLabelRequest::new(
                SourceLabel::TermsDisallowed,
                Some(note.clone()),
            )
        };
        let decision = TermsDecision::new(
            TermsVerdict::Disallowed,
            vec![
                url("http://shop.example/agb"),
                url("http://www.shop.example/agb"),
            ],
            Some((
                clause("Der Einsatz von \"Bots\" ist untersagt."),
                url("http://www.shop.example/agb"),
            )),
            note("§ 7 bans bots"),
        )
        .and_then(|decision| {
            decision.with_pages(vec![
                url("https://www.shop.example/agb"),
                url("https://www.shop.example/agb"),
            ])
        })
        .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(decision.terms_urls(), [url("https://www.shop.example/agb")]);
        let refusing = decision
            .refusing_clause()
            .unwrap_or_else(|| panic!("a clause"));
        assert_eq!(refusing.page(), &url("https://www.shop.example/agb"));
        assert_eq!(
            refusing.clause().as_str(),
            "Der Einsatz von \"Bots\" ist untersagt.",
            "the clause itself stays word for word"
        );
        assert_eq!(
            refusing.label_note().as_str(),
            "“Der Einsatz von 'Bots' ist untersagt.” (https://www.shop.example/agb)"
        );
        assert!(label(refusing.label_note()).is_ok());

        let long_page = url(&format!("https://shop.example/{}", "agb/".repeat(60)));
        let long = TermsDecision::new(
            TermsVerdict::Disallowed,
            vec![long_page.clone()],
            Some((
                clause(&"Automatisiertes Auslesen ist untersagt. ".repeat(7)),
                long_page.clone(),
            )),
            note("§ 7 bans scraping"),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let note = long
            .refusing_clause()
            .unwrap_or_else(|| panic!("a clause"))
            .label_note();
        assert_eq!(note.as_str().chars().count(), MAX_SOURCE_LABEL_NOTE_CHARS);
        assert!(
            note.as_str().ends_with(&format!("…” ({long_page})")),
            "{}",
            note.as_str()
        );
        assert!(label(note).is_ok());
    }

    #[test]
    fn should_accept_only_the_pages_and_clause_that_fit_the_verdict() {
        let page = || vec![url("https://shop.example/agb/")];
        let refusal = || {
            Some((
                clause("Scraping und Crawler sind untersagt"),
                url("https://shop.example/agb/"),
            ))
        };
        for (verdict, pages, clause) in [
            (TermsVerdict::Allowed, page(), None),
            (TermsVerdict::NoTerms, Vec::new(), None),
            (TermsVerdict::Disallowed, page(), refusal()),
            (TermsVerdict::Undecided, page(), None),
            (TermsVerdict::Undecided, Vec::new(), None),
            (TermsVerdict::PartnerConsent, Vec::new(), None),
        ] {
            assert!(
                TermsDecision::new(verdict, pages, clause, note("read")).is_ok(),
                "{verdict:?}"
            );
        }
        for (verdict, pages, clause, error) in [
            (
                TermsVerdict::Allowed,
                Vec::new(),
                None,
                TermsDecisionError::AllowedNeedsPages,
            ),
            (
                TermsVerdict::NoTerms,
                page(),
                None,
                TermsDecisionError::NoTermsWithPages,
            ),
            (
                TermsVerdict::Disallowed,
                page(),
                None,
                TermsDecisionError::DisallowedNeedsClause,
            ),
            (
                TermsVerdict::Disallowed,
                vec![url("https://shop.example/impressum/")],
                refusal(),
                TermsDecisionError::DisallowedNeedsClause,
            ),
            (
                TermsVerdict::Allowed,
                page(),
                refusal(),
                TermsDecisionError::ClauseWithoutDisallowed,
            ),
            (
                TermsVerdict::Allowed,
                (1..=5)
                    .map(|n| url(&format!("https://shop.example/{n}")))
                    .collect(),
                None,
                TermsDecisionError::TooManyPages,
            ),
            (
                TermsVerdict::Allowed,
                vec![url("ftp://shop.example/agb")],
                None,
                TermsDecisionError::InvalidPage("ftp://shop.example/agb".to_owned()),
            ),
        ] {
            assert_eq!(
                Err(error),
                TermsDecision::new(verdict, pages, clause, note("read")),
                "{verdict:?}"
            );
        }
    }

    #[test]
    fn should_deserialize_a_decision_through_its_constructors() {
        let decision: TermsDecision = serde_json::from_str(
            r#"{"verdict":"DISALLOWED","note":" § 7 ","terms_urls":["https://shop.example/agb/"],
                "clause":"„Jede Nutzung durch Bots ist verboten“","clause_url":"https://shop.example/agb/"}"#,
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(TermsVerdict::Disallowed, decision.verdict());
        assert_eq!("§ 7", decision.note().as_str());
        assert_eq!(
            Some("Jede Nutzung durch Bots ist verboten"),
            decision
                .refusing_clause()
                .map(|refusing| refusing.clause().as_str())
        );

        for body in [
            r#"{"verdict":"ALLOWED","terms_urls":["https://shop.example/agb/"]}"#,
            r#"{"verdict":"DISALLOWED","note":"x","terms_urls":["https://shop.example/agb/"],"clause":"Scraping ist verboten"}"#,
            r#"{"verdict":"ALLOWED","note":"x","terms_urls":["https://shop.example/agb/"],"clause_url":"https://shop.example/agb/"}"#,
            r#"{"verdict":"DISALLOWED","note":"x","terms_urls":["https://shop.example/agb/"],"clause":"kurz","clause_url":"https://shop.example/agb/"}"#,
            r#"{"verdict":"NO_TERMS","note":"x","extra":1}"#,
            r#"{"verdict":"allowed","note":"x"}"#,
        ] {
            assert!(
                serde_json::from_str::<TermsDecision>(body).is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn should_find_a_quoted_clause_whatever_its_punctuation_and_markup() {
        let page = normalized_terms_text(
            "## § 7 Nutzung\n\n- Das **automatisierte** Auslesen von Daten\n  (Scraping, Crawler, Bots) ist untersagt.",
        );
        assert!(page_quotes_clause(
            &page,
            &clause(
                "„Das automatisierte Auslesen von Daten (Scraping, Crawler, Bots) ist untersagt.“"
            )
        ));
        assert!(!page_quotes_clause(
            &page,
            &clause("Das Auslesen von Daten ist erlaubt")
        ));
    }

    #[test]
    fn should_fingerprint_the_pages_text_and_nothing_else() {
        let agb = url("https://shop.example/agb/");
        let impressum = url("https://shop.example/impressum/");
        let fingerprint = terms_fingerprint([(&agb, "a b"), (&impressum, "c")]);

        assert_eq!(64, fingerprint.len());
        assert_eq!(
            fingerprint,
            terms_fingerprint([(&impressum, "c"), (&agb, "a b")]),
            "the order the pages were read in does not matter"
        );
        assert_ne!(
            fingerprint,
            terms_fingerprint([(&agb, "a b"), (&impressum, "d")])
        );
        assert_ne!(
            fingerprint,
            terms_fingerprint([(&agb, "a"), (&impressum, "b c")])
        );
        assert_eq!(
            normalized_terms_text("Scraping   ist\nuntersagt!"),
            normalized_terms_text("scraping ist untersagt")
        );
    }
}
