//! The approval guard's checks of what the review pages show against what the candidate captures:
//! a `price` or `description` rule the pages call for and a sold or unavailable page among them
//! (`docs/crawler/extraction-and-review.md`, approval guard). They read the matrix's page signals
//! and extractions, never the pages themselves.

use crate::review::approval_guard::GuardedPage;
use crate::review::model::{
    CrawlerReviewPage, PageSignals, SchemaCandidateEvaluation, SchemaMatrix, SchemaPageEvaluation,
    SchemaPageReference,
};
use crate::review::page_coverage::PageCoverage;
use crate::scraper::availability_text::resolved_availability;
use crate::scraper::plausibility::is_cart_or_enquiry_action;
use product_listing_core::listing_availability::ListingAvailability;
use serde::Serialize;

/// An optional field whose rule no schema applying to the pages has, though the pages show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingContentRule {
    pub field: &'static str,
    pub pages: Vec<GuardedPage>,
}

/// The pages a matrix evaluated that carry no signals, which a matrix stored before the signals
/// does for all of them.
pub(crate) fn pages_without_signals(matrix: &SchemaMatrix) -> bool {
    matrix
        .candidates
        .iter()
        .flat_map(|candidate| &candidate.pages)
        .any(|page| signals_of(matrix, &page.page_reference).is_none())
}

fn signals_of<'a>(
    matrix: &'a SchemaMatrix,
    page_reference: &SchemaPageReference,
) -> Option<&'a PageSignals> {
    matrix
        .page_signals
        .iter()
        .find(|signals| signals.page_reference == *page_reference)
}

/// The `price`, `description` and `state` rules missing for review pages that show a price, a
/// description block or an availability: on a page a candidate schema applies to, none of the schemas that apply has
/// the rule. An estimate rule captures the amount a price element shows too, as an auction-style
/// shop shows its estimate there instead of a price. A page no schema applies to, or a template
/// captures as removed, is left to the coverage checks, and so is a page the matrix did not
/// evaluate.
pub(crate) fn missing_content_rules(
    matrix: &SchemaMatrix,
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
) -> Vec<MissingContentRule> {
    let mut price = Vec::new();
    let mut description = Vec::new();
    let mut state = Vec::new();
    for (page, coverage) in coverages {
        if *coverage != PageCoverage::CoveredBySchema {
            continue;
        }
        let reference = SchemaPageReference::Persisted {
            review_page_id: page.review_page_id,
        };
        let Some(signals) = signals_of(matrix, &reference) else {
            continue;
        };
        let applying: Vec<&SchemaPageEvaluation> = matrix
            .candidates
            .iter()
            .filter_map(|candidate| {
                candidate
                    .pages
                    .iter()
                    .find(|evaluation| evaluation.page_reference == reference)
            })
            .filter(|evaluation| evaluation.apply_ok)
            .collect();
        let guarded = || GuardedPage {
            review_page_id: page.review_page_id,
            url: page.url.clone(),
        };
        if signals.shows_price_text && !any_has_rule(&applying, &PRICE_RULES) {
            price.push(guarded());
        }
        if signals.shows_description_block && !any_has_rule(&applying, &["description"]) {
            description.push(guarded());
        }
        if signals.shows_availability && !any_has_rule(&applying, &["state"]) {
            state.push(guarded());
        }
    }
    [
        ("price", price),
        ("description", description),
        ("state", state),
    ]
    .into_iter()
    .filter(|(_, pages)| !pages.is_empty())
    .map(|(field, pages)| MissingContentRule { field, pages })
    .collect()
}

/// The rules that capture an amount a price element shows.
const PRICE_RULES: [&str; 3] = ["price", "price_estimate_min", "price_estimate_max"];

/// Whether a schema of `evaluations` has a rule for one of `fields`.
fn any_has_rule(evaluations: &[&SchemaPageEvaluation], fields: &[&str]) -> bool {
    evaluations.iter().any(|evaluation| {
        evaluation
            .fields
            .iter()
            .any(|rule| fields.contains(&rule.field.as_str()))
    })
}

/// What the ProductListing normalization makes of an extracted `state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StateReading {
    /// What the whole `state` resolves to, as the scraper does at runtime and the only value that
    /// becomes the listing's availability; `None` for a value that is no whole availability label.
    pub resolved: Option<ListingAvailability>,
    /// Sold, out of stock or unavailable, named by a window of one to four words of a `state` that
    /// does not resolve as a whole, such as a sentence announcing the sale.
    pub mentioned: Option<ListingAvailability>,
}

impl StateReading {
    /// One reading for the approval guard and the matrix view, so they agree.
    pub(crate) fn of(state: &str) -> Self {
        let resolved = resolved_availability(state);
        let mentioned = match resolved {
            Some(_) => None,
            None => mentioned_unsold_status(state),
        };
        Self {
            resolved,
            mentioned,
        }
    }

    /// Whether the sold-page check counts the `state` as sold or unavailable: it resolves to such
    /// an availability or mentions one.
    pub(crate) fn shows_sold_or_unavailable(self) -> bool {
        self.mentioned.is_some() || is_sold_or_unavailable(self.resolved)
    }
}

/// The most words of a status label the normalization's tables hold, such as "out of stock".
const MAX_STATUS_WORDS: usize = 4;

fn mentioned_unsold_status(state: &str) -> Option<ListingAvailability> {
    let words: Vec<&str> = state
        .split_whitespace()
        .map(|word| word.trim_matches(|character: char| !character.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect();
    (1..=MAX_STATUS_WORDS.min(words.len()))
        .flat_map(|size| words.windows(size))
        .map(|window| resolved_availability(&window.join(" ")))
        .find(|availability| is_sold_or_unavailable(*availability))
        .flatten()
}

fn is_sold_or_unavailable(availability: Option<ListingAvailability>) -> bool {
    matches!(
        availability,
        Some(
            ListingAvailability::SoldOut
                | ListingAvailability::OutOfStock
                | ListingAvailability::Unavailable
        )
    )
}

/// Whether a candidate's `state` rule resolves to sold, out of stock or unavailable on one of the
/// pages it applies to: a status slot, which shows an amount while the item is for sale.
pub(crate) fn candidate_has_sold_state(pages: &[SchemaPageEvaluation]) -> bool {
    pages
        .iter()
        .filter_map(SchemaPageEvaluation::applied_state)
        .any(|state| StateReading::of(state).shows_sold_or_unavailable())
}

/// The `state` each candidate schema extracts on `page`, for the schemas that apply to it, with
/// whether that schema reads the same `state` on every covered review page.
fn applied_states<'a>(
    matrix: &'a SchemaMatrix,
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
    page: &CrawlerReviewPage,
) -> impl Iterator<Item = (&'a str, bool)> {
    let reference = persisted(page);
    let covered = covered_references(coverages);
    matrix.candidates.iter().flat_map(move |candidate| {
        let constant = state_on_every_covered_page(candidate, &covered);
        let reference = reference.clone();
        candidate
            .pages
            .iter()
            .filter(move |evaluation| evaluation.page_reference == reference)
            .filter_map(SchemaPageEvaluation::applied_state)
            .map(move |state| (state, constant.is_some_and(|constant| constant == state)))
    })
}

fn persisted(page: &CrawlerReviewPage) -> SchemaPageReference {
    SchemaPageReference::Persisted {
        review_page_id: page.review_page_id,
    }
}

/// The review pages a candidate schema covers, the pages a `state` must tell apart.
fn covered_references(
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
) -> Vec<SchemaPageReference> {
    coverages
        .iter()
        .filter(|(_, coverage)| *coverage == PageCoverage::CoveredBySchema)
        .map(|(page, _)| persisted(page))
        .collect()
}

/// The one `state` `candidate` extracts on every covered review page, when there are at least two
/// and it applies to all of them. Such a state does not tell a sold page from one for sale, as a
/// presence label whose marker the page chrome also carries, or a selector on the whole page,
/// does not. A schema that applies to only some covered pages, such as one for the shop's
/// sold-item template, is judged by its pages' states as they are.
fn state_on_every_covered_page<'a>(
    candidate: &'a SchemaCandidateEvaluation,
    covered: &[SchemaPageReference],
) -> Option<&'a str> {
    if covered.len() < 2 {
        return None;
    }
    let mut states = covered.iter().map(|reference| {
        candidate
            .pages
            .iter()
            .find(|evaluation| evaluation.page_reference == *reference && evaluation.apply_ok)
            .and_then(SchemaPageEvaluation::applied_state)
    });
    let first = states.next().flatten()?;
    states.all(|state| state == Some(first)).then_some(first)
}

/// A candidate schema that reads one sold or unavailable `state` on every covered review page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SoldStateOnEveryPage {
    pub schema_index: usize,
    pub state: String,
}

/// The candidate schemas that read one sold or unavailable `state` on every covered review page,
/// at least two. Approving one would mark every listing of the shop sold, so the approval guard
/// refuses it whether or not the review records that the shop shows no sold page.
pub(crate) fn sold_states_on_every_page(
    matrix: &SchemaMatrix,
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
) -> Vec<SoldStateOnEveryPage> {
    let covered = covered_references(coverages);
    matrix
        .candidates
        .iter()
        .filter_map(|candidate| {
            let state = state_on_every_covered_page(candidate, &covered)?;
            StateReading::of(state)
                .shows_sold_or_unavailable()
                .then(|| SoldStateOnEveryPage {
                    schema_index: candidate.schema_index,
                    state: shortened(state),
                })
        })
        .collect()
}

/// A candidate schema whose `state` names no availability on any review page it applies to,
/// with the states it reads there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateWithoutAvailability {
    pub schema_index: usize,
    /// The distinct states, shortened, at most [`MAX_NAMED_STATES`] of them.
    pub states: Vec<String>,
}

/// The most states a `STATE_NAMES_NO_AVAILABILITY` refusal names per schema.
const MAX_NAMED_STATES: usize = 3;

/// The candidate schemas whose `state` names no availability ([`names_an_availability`]) on any
/// review page it is extracted from, such as a contact form's submit button ("Senden", "Send
/// request") or a class attribute that is no label. Such a rule gives no listing an availability,
/// so the approval guard refuses it whether or not the review records that the shop shows no sold
/// page; a schema that extracts no `state` on any page is left alone.
pub(crate) fn states_without_availability(matrix: &SchemaMatrix) -> Vec<StateWithoutAvailability> {
    matrix
        .candidates
        .iter()
        .filter_map(|candidate| {
            let states: Vec<&str> = candidate
                .pages
                .iter()
                .filter_map(SchemaPageEvaluation::applied_state)
                .collect();
            if states.is_empty() || states.iter().any(|state| names_an_availability(state)) {
                return None;
            }
            let mut named: Vec<String> = Vec::new();
            for state in states.into_iter().map(shortened) {
                if !named.contains(&state) {
                    named.push(state);
                }
            }
            named.truncate(MAX_NAMED_STATES);
            Some(StateWithoutAvailability {
                schema_index: candidate.schema_index,
                states: named,
            })
        })
        .collect()
}

/// Whether a `state` says something about the listing's availability: the normalization resolves
/// it or finds a sold or unavailable status in it ([`StateReading`]), or it is a cart or enquiry
/// action, which the `state` contract accepts where a page shows no label even when the
/// normalization does not resolve its wording yet, such as "Buy this piece".
fn names_an_availability(state: &str) -> bool {
    let reading = StateReading::of(state);
    reading.resolved.is_some() || reading.mentioned.is_some() || is_cart_or_enquiry_action(state)
}

/// Whether a review page shows a sold or unavailable product: a template captures it as removed,
/// or a candidate schema extracts a `state` that the ProductListing normalization resolves to sold
/// out, out of stock or unavailable, as a `schema.org/SoldOut` read from JSON-LD or the label
/// "Sold" does, or a sentence that mentions such a status. A `state` that names none, such as an
/// add-to-cart button's text, says nothing about the page, and neither does one its schema reads
/// the same on every covered review page.
pub(crate) fn shows_sold_or_unavailable_page(
    matrix: &SchemaMatrix,
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
) -> bool {
    coverages.iter().any(|(page, coverage)| {
        *coverage == PageCoverage::CapturedAsRemoved
            || applied_states(matrix, coverages, page).any(|(state, on_every_page)| {
                !on_every_page && StateReading::of(state).shows_sold_or_unavailable()
            })
    })
}

/// A `state` a candidate schema extracts on a review page, with what it resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeenState {
    pub url: String,
    pub state: String,
    /// The availability's catalogue code the whole `state` resolves to, `None` when it does not.
    pub resolves_to: Option<&'static str>,
    /// The sold, out of stock or unavailable code a word window of an unresolved `state` names.
    pub mentions: Option<&'static str>,
    /// Whether its schema reads this `state` on every covered review page, so it shows no page as
    /// sold.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub on_every_page: bool,
}

/// The states the candidate schemas extract on the review pages they apply to, once per page and
/// value, as `NO_SOLD_PAGE_TESTED` names them.
pub(crate) fn states_seen(
    matrix: &SchemaMatrix,
    coverages: &[(&CrawlerReviewPage, PageCoverage)],
) -> Vec<SeenState> {
    let mut seen: Vec<SeenState> = Vec::new();
    for (page, _) in coverages {
        for (state, on_every_page) in applied_states(matrix, coverages, page) {
            let reading = StateReading::of(state);
            let entry = SeenState {
                url: page.url.clone(),
                state: shortened(state),
                resolves_to: reading.resolved.map(ListingAvailability::as_str),
                mentions: reading.mentioned.map(ListingAvailability::as_str),
                on_every_page,
            };
            match seen
                .iter_mut()
                .find(|known| known.url == entry.url && known.state == entry.state)
            {
                // A state one schema reads on every page and another does not tells pages apart.
                Some(known) => known.on_every_page &= entry.on_every_page,
                None => seen.push(entry),
            }
        }
    }
    seen
}

const SEEN_STATE_MAX_CHARS: usize = 80;

fn shortened(state: &str) -> String {
    let mut chars = state.trim().chars();
    let kept: String = chars.by_ref().take(SEEN_STATE_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}
