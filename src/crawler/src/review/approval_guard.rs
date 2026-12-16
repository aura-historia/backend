//! The deterministic checks an approval by a review agent must pass in `agent` authoring mode. A
//! check reads only what the server itself evaluated and stored, a product-schema review's live
//! matrix or a URL-pattern review's stored sample of crawled URLs and where the console found them
//! to redirect, never a matrix or a verdict a client sends with the approval; the contract is in
//! `docs/crawler/extraction-and-review.md` (approval guard).

use crate::CrawlerReviewPageId;
use crate::network::policy::url_on_crawl_host;
use crate::review::captured_identity_sample::{
    CapturedIdentityOutcome, CapturedIdentityPage, CapturedIdentitySample, CapturedPageLoss,
};
use crate::review::model::{
    CrawlerReviewPage, LiveMatrixEvaluation, SchemaMatrix, SchemaPageReference, UrlPatternDecision,
    UrlPatternReviewCandidate,
};
use crate::review::page_content_checks::{
    MissingContentRule, SeenState, SoldStateOnEveryPage, StateWithoutAvailability,
    missing_content_rules, pages_without_signals, shows_sold_or_unavailable_page,
    sold_states_on_every_page, states_seen, states_without_availability,
};
use crate::review::page_coverage::{PageCoverage, page_coverages};
use crate::review::row_identity_sweep::{MAX_NAMED, SharedRowIdentity};
use crate::review::schema_evaluation::{
    ImplausiblePage, OptionalRuleTotalMiss, PriceTextAcceptance, implausible_pages,
    optional_rules_missing_on_every_page,
};
use crate::review::year_identity::{YearIdentityRule, year_identity_rules};
use crate::scraper::scraper_service::pipeline::scrape_product::{
    RedirectTarget, is_same_logical_host,
};
use crate::spider::classification::listing_rows::ListingRows;
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::classification::url_classifier::UrlClassifier;
use crate::spider::classification::url_metadata::UrlClass;
use crate::spider::utils::url::CrawledUrl;
use serde::Serialize;
use std::fmt;
use std::time::Duration;
use time::OffsetDateTime;
use url::Url;

mod listing_row_checks;
mod product_page_selector_checks;

pub use listing_row_checks::SurveyedRows;
pub(crate) use product_page_selector_checks::{INFORMATION_PAGES, INFORMATION_WORDS};
pub use product_page_selector_checks::{SelectorMatch, selector_reading_from_persisted};

/// One check a guarded agent approval failed, as the refusal names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "check", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FailedApprovalCheck {
    /// The approving agent itself changed the candidate version it approves, or the pages it is
    /// evaluated on: no agent approves its own work.
    ApproverIsAuthor,
    /// The review stores no schema matrix the server evaluated on its live pages.
    LiveMatrixMissing,
    /// The stored live matrix evaluated another candidate version, or another configuration than
    /// approval would make live now: another schema list or other removed-page templates; or a
    /// page that left the review.
    LiveMatrixOutdated {
        reason: String,
    },
    /// The stored live matrix's pages were fetched longer ago than allowed.
    LiveMatrixExpired {
        #[serde(with = "time::serde::rfc3339")]
        fetched_at: OffsetDateTime,
        max_age_minutes: u64,
    },
    /// Review pages the stored live matrix did not evaluate, such as pages that joined since.
    PagesNotEvaluated {
        pages: Vec<GuardedPage>,
    },
    /// Review pages no candidate schema applies to and no removed-page template captures as
    /// removed.
    PagesNotCovered {
        pages: Vec<GuardedPage>,
    },
    /// Rules of a candidate schema that match nothing on every page the schema applies to.
    RuleMatchesNothing {
        rules: Vec<OptionalRuleTotalMiss>,
    },
    /// Candidate extractions that fail a per-page, cross-page or identity agreement plausibility
    /// check, which deterministic approval in `auto` mode refuses too, on any page.
    ImplausibleExtraction {
        pages: Vec<ImplausiblePage>,
    },
    /// Review pages that show a price or a description block while no schema applying to them
    /// has a `price` or a `description` rule.
    ContentRuleMissing {
        rules: Vec<MissingContentRule>,
    },
    /// No review page shows a sold or unavailable product, and the review records no search for
    /// one that found none. `states_seen` lists what the candidate schemas extract as `state` on
    /// the pages they apply to, and what the normalization resolves each to.
    NoSoldPageTested {
        states_seen: Vec<SeenState>,
    },
    /// A candidate schema reads one sold or unavailable `state` on every covered review page, at
    /// least two, as a presence label on a marker the page chrome carries does: approving it
    /// would mark every listing of the shop sold. A record that the shop shows no sold page does
    /// not lift it.
    SoldStateOnEveryPage {
        schemas: Vec<SoldStateOnEveryPage>,
    },
    /// A candidate schema's `state` names no availability on any review page it is extracted
    /// from: neither the normalization resolves it or finds a sold status in it, nor is it a cart
    /// or enquiry action, as a contact form's submit button or a class attribute is not. Such a
    /// rule gives no listing an availability. A record that the shop shows no sold page does not
    /// lift it.
    StateNamesNoAvailability {
        schemas: Vec<StateWithoutAvailability>,
    },
    /// Captured product URLs of the ListingSource outside the review pages, sampled by the live
    /// matrix, from which a candidate schema derives another identity than the one their listing
    /// was captured under: approval would leave every such URL in `SourceListingIdConflict`.
    CapturedIdentityDiffers {
        sample_total: usize,
        pages: Vec<CapturedIdentityPage>,
    },
    /// Identities the candidate derives from rows of the review pages' listing pages that show
    /// different items, such as a page builder's element id the first row of every category page
    /// carries: every listing sharing one would be parked in `SourceListingIdConflict`.
    RowIdentityShared {
        identities: Vec<SharedRowIdentity>,
    },
    /// Candidate schemas that derive a year as the identity of every review page they extract
    /// one from while each page's URL names another number: many products share a year, so all
    /// but one of them would be parked in `SourceListingIdConflict` and never captured.
    IdentityReadsAYear {
        rules: Vec<YearIdentityRule>,
    },
    /// Captured product URLs of the ListingSource outside the review pages, sampled by the live
    /// matrix, that the live schemas extract and the candidate no longer extracts, or extracts
    /// without a title: approval would stop updating their listings, and each page would open the
    /// next review, which is how a repair for one page breaks another (#3168, cause D).
    CapturedPagesBroken {
        sample_total: usize,
        pages: Vec<BrokenCapturedPage>,
    },
    /// The live matrix sampled captured product URLs of the ListingSource but could fetch none of
    /// them, so it shows nothing about the identities approval would derive from them.
    CapturedIdentitySampleNotFetched {
        sample_total: usize,
    },
    /// The URL-pattern candidate decides nothing yet.
    CandidateUndecided,
    /// The candidate's pattern takes none of the review's sample URLs: it describes no product
    /// URL the crawl found, such as one written for another URL shape or another host, and an
    /// empty sample shows nothing.
    PatternMatchesNoSampleUrl {
        sample_total: usize,
    },
    /// The candidate's pattern takes every URL of a sample of at least two: it tells no product
    /// page from the shop's other pages, such as one that takes the whole host.
    PatternMatchesEverySampleUrl {
        sample_total: usize,
    },
    PatternTakesProbePaths {
        paths: Vec<&'static str>,
    },
    /// Most of the sample URLs the pattern takes that the console fetched redirect to a page that
    /// is no product page under it: outside the pattern, the homepage, another host, or a page the
    /// crawler stores as no product URL of the ListingSource, such as a site builder's `goto` link
    /// that lands on a category page at the product's anchor. No scrape extracts such a URL.
    SampleUrlsRedirectToNonProductPages {
        fetched: usize,
        redirects: Vec<SampleRedirectFinding>,
    },
    /// The console has fetched none of the sample URLs the pattern takes whose redirects the guard
    /// reads: where they lead is not known yet, so the guard does not pass the pattern.
    SampleRedirectsNotFetched {
        probe_urls: usize,
    },
    /// The pattern requires product markup, and none of the sample URLs it takes that the console
    /// fetched led to a page whose structured data describes one product: nothing shows that the
    /// shop marks its product pages up, so the scraper might keep none of its pages.
    ProductMarkupNotShown {
        fetched: usize,
    },
    /// The pattern has a product page selector, and the review's sample holds no homepage on the
    /// crawl host, or one that led off it when the console fetched it: nothing shows the selector
    /// leaves a page that is no product out.
    ProductPageSelectorWithoutHomepage,
    /// The pattern has a product page selector, and the console's latest fetch of the sample's
    /// `homepage` failed, so nothing shows yet that the selector leaves it out; the console
    /// fetches it again once the failure is an hour old.
    ProductPageSelectorHomepageNotFetched {
        homepage: String,
    },
    /// The pattern has a product page selector the console has not yet read on the sample's
    /// homepage or an information page, or on enough of the sample URLs it takes, while those
    /// fetches are still queued: what it keeps is not known yet, so the guard does not pass the
    /// pattern.
    ProductPageSelectorNotRead {
        probe_urls: usize,
    },
    /// The pattern's product page selector matched exactly one element of `shown` pages, fewer
    /// than the two it must (or every page the probes name on a sample with fewer), among the
    /// `probe_urls` sample URLs it takes, and the console's latest fetch of `failed` other pages
    /// they name failed, without which the pages read and those still queued cannot make up the
    /// difference: nothing says yet whether it names the product template, and the console
    /// fetches those pages again once each failure is an hour old.
    ProductPageSelectorProbesNotFetched {
        shown: usize,
        failed: usize,
        probe_urls: usize,
    },
    /// The pattern's product page selector matched exactly one element of `shown` pages, fewer
    /// than the `required` two (or every page the probes name on a sample with fewer), among the
    /// `probe_urls` sample URLs it takes, of which the console read it on `read`, and the pages it
    /// has not read cannot make up the difference, so it may name one page rather than the
    /// product template, and the scraper might keep none of the shop's other products. Probes
    /// that led to one page count once.
    ProductPageSelectorNotShown {
        shown: usize,
        required: usize,
        read: usize,
        probe_urls: usize,
    },
    /// The pattern's product page selector matched the shop's homepage, so it reads the shop's
    /// chrome rather than what sets its product pages apart.
    ProductPageSelectorMatchesHomepage {
        homepage: String,
    },
    /// The pattern's product page selector matched an element of the sample's information
    /// `pages`, such as its contact or legal notice page, which are no product pages, so it reads
    /// what the shop's other pages carry too, such as a contact form.
    ProductPageSelectorMatchesInformationPages {
        pages: Vec<String>,
    },
    /// A `NO_PATTERN` decision, which an agent never approves: nothing in a review shows that a
    /// shop has no product URLs, so a human decides it.
    NoPatternNeedsHuman,
    /// A decision that changes or drops the listing-row rule of a ListingSource whose live pattern
    /// has one, which an agent never approves: the items captured under it are named by its keys,
    /// so another rule would remove them all, and a human decides it.
    ListingRowsNeedHuman,
    /// The console has surveyed none of the probe URLs under the candidate's listing-row rule:
    /// what it reads on the listing pages is not known yet.
    ListingRowsNotSurveyed {
        probe_urls: usize,
    },
    /// Most surveyed listing pages show fewer than two rows with a key no other row carries: the
    /// rule reads a page's main block or nothing, not its items.
    ListingRowsTooFew {
        surveyed: usize,
        pages: Vec<String>,
    },
    /// Surveyed listing pages on which most rows have no key, items the rule would never capture.
    ListingRowKeysMissing {
        pages: Vec<String>,
    },
    /// Surveyed listing pages that show a key on more than one row: no item URL names one of
    /// those rows, so none of their items is captured.
    ListingRowKeysRepeated {
        pages: Vec<RepeatedRowKeys>,
    },
    /// Surveyed listing pages whose keys are the rows' positions, 0, 1, 2 … or 1, 2, 3 …: a key
    /// would name another item as soon as the shop adds or sells one.
    ListingRowKeysPositional {
        pages: Vec<String>,
    },
    /// Keys of surveyed listing pages that show a price or an availability: a key changes when
    /// the shop reprices or sells its item, and the item's URL with it. `keys` names the first
    /// of them.
    ListingRowKeysShowPriceOrState {
        keys: Vec<String>,
    },
    /// Surveyed listing pages that show most of the items of another: each item would be
    /// captured once per page that shows it. `keys` names the first of them.
    ListingRowKeysShared {
        keys: Vec<String>,
    },
    /// Surveyed listing pages on which a selected row holds another selected row: the selector
    /// takes containers, not items.
    ListingRowsNested {
        pages: Vec<String>,
    },
    /// Surveyed listing pages on which one row holds most of the page's text: the selector takes
    /// the page's main block, not an item.
    ListingRowCoversPage {
        pages: Vec<String>,
    },
    /// Surveyed listing pages on which most rows with a key show fewer than
    /// [`MIN_ROW_TEXT_CHARS`](crate::spider::classification::listing_rows::MIN_ROW_TEXT_CHARS)
    /// characters of visible text, such as a gallery's pictures or lightbox links: an item's row
    /// shows its title or price.
    ListingRowsWithoutText {
        pages: Vec<String>,
    },
    /// Product URLs of the ListingSource whose listings were captured as products that the
    /// candidate's new listing-row rule takes as listing pages: a listing page is never captured
    /// or withdrawn again, so those listings would stay published as they are, and a human adds
    /// the rule and withdraws them. `urls` names the first of them.
    CapturedListingPages {
        captured_total: usize,
        urls: Vec<String>,
    },
    /// Product URLs of the ListingSource whose listings were captured that approval would
    /// classify as no product URL: the decision drops listings the live pattern keeps, which
    /// would then no longer be scraped. `urls` names the first of them.
    CapturedProductUrlsDropped {
        dropped_total: usize,
        urls: Vec<String>,
    },
    /// The crawler holds the review for the non-product page loop, no narrowing of the URL
    /// pattern is under way, and approval would rule every page that opened the review no product
    /// page: one more round of the loop, which the next such page would repeat.
    NonProductLoopUnresolved,
}

/// A surveyed listing page that shows `keys` on more than one row each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepeatedRowKeys {
    pub url: String,
    pub keys: Vec<String>,
}

/// A sampled captured product page an approval would break, and what it would lose: `page` when
/// no candidate schema extracts it any more, `title` when the one that does fills no title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrokenCapturedPage {
    pub url: String,
    pub lost: &'static str,
}

/// The states of a `NO_SOLD_PAGE_TESTED` refusal, each as `'state' → CODE`, `→ CODE mentioned` or
/// `→ unresolved`, marked when its schema reads it on every page.
/// The checks that block `page`, as `title REPEATED_ACROSS_PAGES on <url>`.
fn describe_blocking_checks(page: &ImplausiblePage) -> String {
    let checks = page
        .plausibility_findings
        .as_slice()
        .iter()
        .map(|finding| (&finding.field, check_code(&finding.check)))
        .chain(
            page.cross_page_findings
                .as_slice()
                .iter()
                .map(|finding| (&finding.field, check_code(&finding.check))),
        )
        .chain(
            page.identity_agreement_findings
                .as_slice()
                .iter()
                .map(|finding| (&finding.field, check_code(&finding.check))),
        )
        .map(|(field, code)| format!("{} {code}", field.as_str()))
        .collect::<Vec<_>>();
    format!("{} on {}", checks.join(", "), page.url)
}

/// The check's persisted `SCREAMING_SNAKE_CASE` code, as the matrix API names it.
fn check_code(check: &impl serde::Serialize) -> String {
    match serde_json::to_value(check) {
        Ok(serde_json::Value::String(code)) => code,
        _ => "UNKNOWN".to_owned(),
    }
}

fn describe_states(states: &[SeenState]) -> String {
    if states.is_empty() {
        return "none, no candidate schema applies to a review page".to_owned();
    }
    states
        .iter()
        .map(|seen| {
            format!(
                "'{}' → {} on {}{}",
                seen.state,
                match (seen.resolves_to, seen.mentions) {
                    (Some(code), _) => code.to_owned(),
                    (None, Some(code)) => format!("{code} mentioned"),
                    (None, None) => "unresolved".to_owned(),
                },
                seen.url,
                if seen.on_every_page {
                    " (read on every page, so it tells no sold page)"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A sample URL the pattern takes and the page it redirected to, as a check names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SampleRedirectFinding {
    pub url: String,
    pub redirect_target: String,
}

/// A sampled captured URL a `CAPTURED_IDENTITY_DIFFERS` refusal names, as
/// `<url> captured as 'J054', derives 'https://…'`.
fn describe_differing_identity(page: &CapturedIdentityPage) -> String {
    let derived = match &page.outcome {
        CapturedIdentityOutcome::Differs { identities } => identities
            .iter()
            .map(|identity| format!("'{identity}'"))
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    };
    format!(
        "{} captured as '{}', derives {derived}",
        page.url, page.captured_identity
    )
}

/// A review page a check names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuardedPage {
    pub review_page_id: CrawlerReviewPageId,
    pub url: String,
}

impl fmt::Display for FailedApprovalCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApproverIsAuthor => write!(
                formatter,
                "the approving agent changed the candidate version it approves or its pages; another agent or a human approves it"
            ),
            Self::LiveMatrixMissing => write!(
                formatter,
                "no schema matrix evaluated on the live review pages is stored; evaluate the matrix"
            ),
            Self::LiveMatrixOutdated { reason } => write!(
                formatter,
                "the stored live evaluation is outdated ({reason}); evaluate the matrix again"
            ),
            Self::LiveMatrixExpired {
                max_age_minutes, ..
            } => write!(
                formatter,
                "the stored live evaluation's pages were fetched more than {max_age_minutes} minutes ago; evaluate the matrix again"
            ),
            Self::PagesNotEvaluated { pages } => {
                write!(formatter, "{} review page(s) not evaluated", pages.len())
            }
            Self::PagesNotCovered { pages } => write!(
                formatter,
                "{} review page(s) covered by no schema and captured as removed by no template",
                pages.len()
            ),
            Self::RuleMatchesNothing { rules } => write!(
                formatter,
                "{} rule(s) match nothing on every page their schema applies to",
                rules.len()
            ),
            Self::ImplausibleExtraction { pages } => write!(
                formatter,
                "{} extraction(s) fail a plausibility check deterministic approval refuses: {}",
                pages.len(),
                pages
                    .iter()
                    .map(describe_blocking_checks)
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::ContentRuleMissing { rules } => write!(
                formatter,
                "the review pages show content no rule captures: {}; add the rule, or the page shows none",
                rules
                    .iter()
                    .map(|rule| format!("{} on {} page(s)", rule.field, rule.pages.len()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::NoSoldPageTested { states_seen } => write!(
                formatter,
                "no review page's state resolves to sold or unavailable; states seen: {}; add a sold page with add_review_page and refresh the matrix, or record the pages you checked with record_no_sold_page when the shop has none; a state read on every page needs a rule that tells the pages apart",
                describe_states(states_seen)
            ),
            Self::SoldStateOnEveryPage { schemas } => write!(
                formatter,
                "a schema reads the same sold or unavailable state on every review page: {}; it would mark every listing sold: point the state rule at the listing's own status element, or add a review page of an item for sale with add_review_page to show that the rule tells them apart",
                schemas
                    .iter()
                    .map(|schema| format!(
                        "schema {} reads '{}'",
                        schema.schema_index, schema.state
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::StateNamesNoAvailability { schemas } => write!(
                formatter,
                "a schema's state names no availability on any review page: {}; such a rule gives no listing an availability, as a contact form's submit button or a class attribute does not: point it at the listing's status label or its cart or enquiry action, use label_when_present on a sold marker, or drop the rule; a status label the normalization does not resolve, such as 'Auf Anfrage', gives no availability either: drop the rule and name the label in the review",
                schemas
                    .iter()
                    .map(|schema| format!(
                        "schema {} reads {}",
                        schema.schema_index,
                        schema
                            .states
                            .iter()
                            .map(|state| format!("'{state}'"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::RowIdentityShared { identities } => write!(
                formatter,
                "the candidate derives one identity from rows of the listing pages that the scraper would not read as one item: {}; all but one such listing would be parked in SourceListingIdConflict or retired as a duplicate, so read the identity from an item number the row prints, or leave source_listing_id out so each row is captured under its own URL; when the rows are one item that two listing pages show under different titles, the URL pattern takes overlapping pages, which no schema can repair and only a human can change",
                identities
                    .iter()
                    .map(|shared| format!(
                        "{} on {}",
                        shared.identity,
                        shared
                            .rows
                            .iter()
                            .map(|row| match &row.title {
                                Some(title) => format!("{} ({title})", row.url),
                                None => row.url.clone(),
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::CapturedIdentityDiffers {
                sample_total,
                pages,
            } => write!(
                formatter,
                "the candidate derives another identity than the captured one from {} of the {sample_total} captured product URL(s) sampled: {}; approval would leave every such URL in SourceListingIdConflict, so keep an identity rule that derives the identities the listings were captured under",
                pages.len(),
                pages
                    .iter()
                    .map(describe_differing_identity)
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::IdentityReadsAYear { rules } => write!(
                formatter,
                "the source_listing_id rule derives a year beside the shop's own number in the page URL on every page: {}; many products share a year, so all but one would be parked in SourceListingIdConflict and never captured: read the product's own number instead",
                rules
                    .iter()
                    .map(|rule| format!(
                        "schema {}: {}",
                        rule.schema_index,
                        rule.pages
                            .iter()
                            .map(|page| format!("{} derives '{}'", page.url, page.identity))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::CapturedPagesBroken {
                sample_total,
                pages,
            } => write!(
                formatter,
                "the candidate no longer extracts {} of the {sample_total} captured product page(s) sampled that the live schemas extract ({}): approval would stop updating their listings and each would open the next review; keep the rules that read them, and add a schema for the page that failed instead of rewriting one that works",
                pages.len(),
                pages
                    .iter()
                    .map(|page| format!("{} loses its {}", page.url, page.lost))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::CapturedIdentitySampleNotFetched { sample_total } => write!(
                formatter,
                "none of the {sample_total} captured product URL(s) sampled could be fetched, so nothing shows that the candidate keeps their identities; evaluate the matrix again"
            ),
            Self::CandidateUndecided => write!(formatter, "the URL-pattern candidate is undecided"),
            Self::PatternMatchesNoSampleUrl { sample_total } => write!(
                formatter,
                "the pattern takes none of the sample's {sample_total} URL(s): it describes no product URL the crawl found; write it for the product URLs the sample shows"
            ),
            Self::PatternMatchesEverySampleUrl { sample_total } => write!(
                formatter,
                "the pattern takes every one of the sample's {sample_total} URLs: it tells no product page from the shop's other pages; write it for the product URLs alone"
            ),
            Self::PatternTakesProbePaths { paths } => write!(
                formatter,
                "the pattern takes made-up paths no product URL has ({}): it describes the shop's URLs in general, not its product URLs; anchor it on what only the product URLs share, such as a path prefix, an id, a file extension or a slug of several words joined by a separator",
                paths.join(", ")
            ),
            Self::SampleUrlsRedirectToNonProductPages { fetched, redirects } => write!(
                formatter,
                "{} of the {fetched} sample URL(s) the pattern takes that the console fetched redirect to no product page under it ({}): they link to a listing or other page, not to product pages, and no scrape extracts them; write the pattern for the shop's product pages, such as the pages they redirect to when each shows one product, or label the source URL_PATTERN_APPROACH_NOT_APPLICABLE when the shop has no product pages of their own",
                redirects.len(),
                redirects
                    .iter()
                    .map(|redirect| format!("{} → {}", redirect.url, redirect.redirect_target))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::SampleRedirectsNotFetched { probe_urls } => write!(
                formatter,
                "the console has not yet fetched any of the {probe_urls} sample URL(s) the pattern takes to see where they redirect; it fetches them at the shop's crawl delay, so check again in a few minutes"
            ),
            Self::ProductMarkupNotShown { fetched } => write!(
                formatter,
                "the pattern requires product markup, and none of the {fetched} sample URL(s) it takes that the console fetched describes one schema.org Product in its structured data as the page's own, so the scraper might keep none of the shop's pages; write the pattern for the product URLs alone without requires_product_markup, or, when the product pages share their URL shape with other pages and carry no product markup, give a product_page_selector that matches only product pages instead"
            ),
            Self::ProductPageSelectorWithoutHomepage => write!(
                formatter,
                "the pattern has a product page selector, and the review's sample holds no homepage on the crawl host, or its homepage led to another site, to show the selector leaves the shop's other pages out; write the pattern for the product URLs alone, or leave the source to a human"
            ),
            Self::ProductPageSelectorHomepageNotFetched { homepage } => write!(
                formatter,
                "the console could not fetch the shop's homepage {homepage} to show the product page selector leaves it out; it tries again once the failure is an hour old, so keep the selector, as the review is tried again later, and leave the source to a human if the homepage keeps failing"
            ),
            Self::ProductPageSelectorNotRead { probe_urls } => write!(
                formatter,
                "the console has not yet read the product page selector on the sample's homepage, its information pages and enough of the {probe_urls} sample URL(s) the pattern takes; it fetches them at the shop's crawl delay, so check again in a few minutes; a refusal listed beside it that names what the pages already read showed stands, so fix that first, while one that names a failed fetch waits for the console like this one"
            ),
            Self::ProductPageSelectorProbesNotFetched {
                shown,
                failed,
                probe_urls,
            } => write!(
                formatter,
                "the product page selector matched exactly one element of {shown} page(s) among the {probe_urls} sample URL(s) the pattern takes that the console fetches, and its latest fetch of {failed} other page(s) they name failed, so nothing shows yet whether the selector names the product template; it tries each again once the failure is an hour old, so keep the selector, as the review is tried again later, and leave the source to a human if they keep failing"
            ),
            Self::ProductPageSelectorNotShown {
                shown,
                required,
                read,
                probe_urls,
            } => write!(
                formatter,
                "the product page selector matched exactly one element of {shown} page(s), fewer than {required}, among the {probe_urls} sample URL(s) the pattern takes that the console fetches, of which it read the selector on {read}, and the pages it has not read cannot make up the difference, so it may name one page, such as a post's own id class, rather than the product template, and the scraper might keep none of the shop's other products; select a class every product page carries, such as the body class of the product template"
            ),
            Self::ProductPageSelectorMatchesHomepage { homepage } => write!(
                formatter,
                "the product page selector matched the shop's homepage {homepage}, so it reads the shop's layout rather than what sets its product pages apart; select an element or class only the shop's product pages carry, such as a body class of the product template"
            ),
            Self::ProductPageSelectorMatchesInformationPages { pages } => write!(
                formatter,
                "the product page selector matched the shop's information page(s) {}, which are no product pages, so it reads what the shop's other pages carry too, such as a contact form or the page layout; select an element or class only the shop's product pages carry, such as a body class of the product template",
                pages.join(", ")
            ),
            Self::NoPatternNeedsHuman => write!(
                formatter,
                "an agent does not approve NO_PATTERN; a human decides it"
            ),
            Self::ListingRowsNeedHuman => write!(
                formatter,
                "the decision changes or drops the listing-row rule the ListingSource's items were captured under, which would remove them all; keep the live rule as it is (leave listing_rows out), a human decides a change of it"
            ),
            Self::ListingRowsNotSurveyed { probe_urls } => write!(
                formatter,
                "the console has not yet read the listing-row rule on any of the {probe_urls} sample URL(s) the pattern takes; it fetches them at the shop's crawl delay, so check again in a few minutes"
            ),
            Self::ListingRowsTooFew { surveyed, pages } => write!(
                formatter,
                "on {} of the {surveyed} listing page(s) the console read, the rule finds fewer than two rows each with a key no other row carries ({}): its row selector takes the page's main block or nothing; select the element that holds one item",
                pages.len(),
                pages.join(", ")
            ),
            Self::ListingRowKeysMissing { pages } => write!(
                formatter,
                "most rows the selector takes have no key on {}: those items would never be captured; key the rows by what each item carries, such as its id attribute or its item number",
                pages.join(", ")
            ),
            Self::ListingRowKeysRepeated { pages } => write!(
                formatter,
                "rows share a key on {}: no item URL can name one of them, so none of their items is captured; key the rows by what names one item, such as its id or item number rather than its title",
                pages
                    .iter()
                    .map(|page| format!("{} ({})", page.url, page.keys.join(", ")))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::ListingRowKeysPositional { pages } => write!(
                formatter,
                "the keys on {} are the rows' positions 1, 2, 3 …: a key would name another item as soon as the shop adds or sells one; key the rows by what names the item itself",
                pages.join(", ")
            ),
            Self::ListingRowKeysShowPriceOrState { keys } => write!(
                formatter,
                "keys show a price or an availability ({}): a key changes when the shop reprices or sells the item, and the item would be captured again as another; key the rows by what stays the same, such as an id attribute or an item number alone",
                keys.join(" | ")
            ),
            Self::ListingRowKeysShared { keys } => write!(
                formatter,
                "listing pages the pattern takes show the same items ({}): each would be captured once per page; write the pattern for one set of listing pages that shows each item once, such as the categories without an all-items or new-items page",
                keys.join(", ")
            ),
            Self::ListingRowsNested { pages } => write!(
                formatter,
                "rows the selector takes hold other rows it takes on {}: it selects containers; select the element that holds exactly one item",
                pages.join(", ")
            ),
            Self::ListingRowCoversPage { pages } => write!(
                formatter,
                "one row holds most of the page's text on {}: the selector takes the page's main block; select the element that holds exactly one item",
                pages.join(", ")
            ),
            Self::ListingRowsWithoutText { pages } => write!(
                formatter,
                "most rows show fewer than three characters of visible text on {}: the selector takes pictures or links, not items; select the element that holds an item's picture together with its visible title or price",
                pages.join(", ")
            ),
            Self::CapturedProductUrlsDropped {
                dropped_total,
                urls,
            } => write!(
                formatter,
                "the decision no longer takes {dropped_total} product URL(s) whose listings were captured ({}): approval would classify them as no product URLs and stop scraping their listings; take them again, for an exclusion one that matches only the non-product URLs",
                urls.join(", ")
            ),
            Self::CapturedListingPages {
                captured_total,
                urls,
            } => write!(
                formatter,
                "the listing-row rule takes {captured_total} URL(s) as listing pages whose listings were captured as products ({}): their listings would stay published and never be scraped again; leave the rule to a human, who withdraws them",
                urls.join(", ")
            ),
            Self::NonProductLoopUnresolved => formatter.write_str(NON_PRODUCT_LOOP_UNRESOLVED),
        }
    }
}

/// Why an agent may not close a review the non-product page loop holds by ruling its opening
/// pages no product pages, and what ends the loop instead.
pub(crate) const NON_PRODUCT_LOOP_UNRESOLVED: &str = "the crawler holds this review for the non-product page loop and no narrowing of the URL pattern is under way, so ruling the pages that opened it no product pages would only close one more round of the loop: when those pages share a URL shape no product has, propose an exclusion for it with propose_url_pattern_exclusion and then finish this review; when they share the URL shape of the shop's products, record why with record_no_url_pattern_exclusion and then finish it; when they show a bot check, a login wall or a page that needs JavaScript, label the source with label_source";

/// What the review is now, against which a stored live matrix is current or outdated.
pub(crate) struct CurrentReview<'a> {
    pub candidate_version: i64,
    /// The fingerprint of the product-schema configuration approval would make live now.
    pub configuration_sha256: &'a str,
    pub pages: &'a [CrawlerReviewPage],
    /// Whether the review's trail records that the author looked for a sold or unavailable page
    /// of the ListingSource and found none.
    pub no_sold_page_recorded: bool,
}

/// The checks an agent approval of a product-schema review fails, none when it may go ahead: the
/// review's stored `matrix` is a live evaluation of exactly what approval would make live, of
/// exactly the review's current product pages (a page marked as no product page is no page of the
/// guard: the matrix leaves it out and no check reads it), fetched within `max_age` of `now`; every review page is
/// covered by a schema or captured as removed; no schema leaves a required field empty on a
/// product page; no rule matches nothing on every page its schema applies to; no extraction fails
/// a plausibility check that deterministic approval refuses, so the guard is never less strict
/// than the `auto` gate; no schema's `state` names no availability on every page it is read
/// from; a review page shows a sold or unavailable product, or the review records that its author
/// found none; no page shows a price or a description no rule captures; no
/// schema reads a year as every page's identity beside another number in the page URL; and no
/// schema derives another identity than the captured one from the matrix's sample of the
/// ListingSource's captured product URLs, of which it fetched at least one when it sampled any.
pub(crate) fn product_schema_approval_checks(
    matrix: Option<&SchemaMatrix>,
    review: &CurrentReview<'_>,
    now: OffsetDateTime,
    max_age: Duration,
) -> Vec<FailedApprovalCheck> {
    let Some((matrix, evaluation)) =
        matrix.and_then(|matrix| Some((matrix, matrix.live_evaluation.as_ref()?)))
    else {
        return vec![FailedApprovalCheck::LiveMatrixMissing];
    };
    if let Some(reason) = outdated_reason(matrix, evaluation, review) {
        return vec![FailedApprovalCheck::LiveMatrixOutdated { reason }];
    }
    let mut failed = Vec::new();
    if let Some(expired) = expired_check(evaluation, now, max_age) {
        failed.push(expired);
    }
    let coverages = page_coverages(Some(matrix), review.pages);
    let pages_with = |wanted: PageCoverage| -> Vec<GuardedPage> {
        coverages
            .iter()
            .filter(|(_, coverage)| *coverage == wanted)
            .map(|(page, _)| GuardedPage {
                review_page_id: page.review_page_id,
                url: page.url.clone(),
            })
            .collect()
    };
    let not_evaluated = pages_with(PageCoverage::NotEvaluated);
    if !not_evaluated.is_empty() {
        failed.push(FailedApprovalCheck::PagesNotEvaluated {
            pages: not_evaluated,
        });
    }
    let not_covered = pages_with(PageCoverage::NotCovered);
    if !not_covered.is_empty() {
        failed.push(FailedApprovalCheck::PagesNotCovered { pages: not_covered });
    }
    let rules = optional_rules_missing_on_every_page(matrix);
    if !rules.is_empty() {
        failed.push(FailedApprovalCheck::RuleMatchesNothing { rules });
    }
    let implausible = implausible_pages(
        matrix,
        PriceTextAcceptance::OnStatusSlot,
        evaluation.link_identity(),
    );
    if !implausible.is_empty() {
        failed.push(FailedApprovalCheck::ImplausibleExtraction { pages: implausible });
    }
    let sold_everywhere = sold_states_on_every_page(matrix, &coverages);
    if !sold_everywhere.is_empty() {
        failed.push(FailedApprovalCheck::SoldStateOnEveryPage {
            schemas: sold_everywhere,
        });
    }
    let without_availability = states_without_availability(matrix);
    if !without_availability.is_empty() {
        failed.push(FailedApprovalCheck::StateNamesNoAvailability {
            schemas: without_availability,
        });
    }
    if !review.no_sold_page_recorded && !shows_sold_or_unavailable_page(matrix, &coverages) {
        failed.push(FailedApprovalCheck::NoSoldPageTested {
            states_seen: states_seen(matrix, &coverages),
        });
    }
    let content_rules = missing_content_rules(matrix, &coverages);
    if !content_rules.is_empty() {
        failed.push(FailedApprovalCheck::ContentRuleMissing {
            rules: content_rules,
        });
    }
    let year_rules = year_identity_rules(matrix);
    if !year_rules.is_empty() {
        failed.push(FailedApprovalCheck::IdentityReadsAYear { rules: year_rules });
    }
    if !evaluation.shared_row_identities.is_empty() {
        failed.push(FailedApprovalCheck::RowIdentityShared {
            identities: evaluation
                .shared_row_identities
                .iter()
                .take(MAX_NAMED)
                .cloned()
                .collect(),
        });
    }
    if let Some(sample) = &evaluation.captured_identity_sample {
        failed.extend(captured_identity_check(sample));
        failed.extend(captured_pages_broken_check(sample));
    }
    failed
}

/// The refusal of a candidate that breaks a sampled captured page: one the live schemas extract
/// that no candidate schema extracts, or extracts without a title. A lost price, state or images
/// blocks nothing, since a repair may rightly drop a rule that read the wrong element; the live
/// evaluation shows them to the reviewer instead.
fn captured_pages_broken_check(sample: &CapturedIdentitySample) -> Option<FailedApprovalCheck> {
    let pages: Vec<BrokenCapturedPage> = sample
        .losses()
        .filter_map(|(page, loss)| {
            let lost = match loss {
                CapturedPageLoss::Page => "page",
                CapturedPageLoss::Fields(fields) if fields.contains(&"title") => "title",
                CapturedPageLoss::Fields(_) => return None,
            };
            Some(BrokenCapturedPage {
                url: page.url.clone(),
                lost,
            })
        })
        .collect();
    (!pages.is_empty()).then_some(FailedApprovalCheck::CapturedPagesBroken {
        sample_total: sample.pages.len(),
        pages,
    })
}

/// The check the matrix's captured-identity `sample` fails, if any.
fn captured_identity_check(sample: &CapturedIdentitySample) -> Option<FailedApprovalCheck> {
    let sample_total = sample.pages.len();
    if sample.fetched_none() {
        return Some(FailedApprovalCheck::CapturedIdentitySampleNotFetched { sample_total });
    }
    let pages = sample.differing_pages();
    (!pages.is_empty()).then_some(FailedApprovalCheck::CapturedIdentityDiffers {
        sample_total,
        pages,
    })
}

/// Why a stored live matrix no longer describes the review, `None` while it does.
fn outdated_reason(
    matrix: &SchemaMatrix,
    evaluation: &LiveMatrixEvaluation,
    review: &CurrentReview<'_>,
) -> Option<String> {
    if evaluation.candidate_version != review.candidate_version {
        return Some(format!(
            "it evaluated candidate version {}, the review is at {}",
            evaluation.candidate_version, review.candidate_version
        ));
    }
    if evaluation.configuration_sha256 != review.configuration_sha256 {
        return Some(
            "the live schemas or stored removed-page templates approval would merge or rebase onto changed since"
                .to_owned(),
        );
    }
    if pages_without_signals(matrix) {
        return Some(
            "it predates the page signals the guard reads; evaluate the matrix again".to_owned(),
        );
    }
    if evaluation.captured_identity_sample.is_none() {
        return Some(
            "it predates the sample of captured product URLs the guard reads; evaluate the matrix again"
                .to_owned(),
        );
    }
    let evaluates_a_review_page = |reference: &SchemaPageReference| match reference {
        SchemaPageReference::Persisted { review_page_id } => review
            .pages
            .iter()
            .any(|page| page.review_page_id == *review_page_id && !page.is_marked_not_product()),
        SchemaPageReference::Input { .. } => false,
    };
    let evaluated_pages = matrix
        .candidates
        .iter()
        .flat_map(|candidate| &candidate.pages);
    (!evaluated_pages
        .map(|page| &page.page_reference)
        .chain(
            matrix
                .removed_page_matches
                .iter()
                .map(|matched| &matched.page_reference),
        )
        .all(evaluates_a_review_page))
    .then(|| "it evaluated a page that is no longer on the review".to_owned())
}

/// Whether `candidate`, as its approval would store it, changes or drops `live_rows`, the
/// ListingSource's live listing-row rule: a pattern with another rule or none, a decided
/// `NO_PATTERN`, or a pattern that does not compile, which keeps no rule. The items captured under
/// a live rule are named by its keys, so only a human changes it, and no agent approves or labels
/// on such a candidate. An undecided candidate stores nothing and changes nothing.
pub(crate) fn changes_live_listing_rows(
    candidate: &UrlPatternReviewCandidate,
    live_rows: Option<&ListingRows>,
) -> bool {
    let Some(live) = live_rows else {
        return false;
    };
    match &candidate.decision {
        UrlPatternDecision::Undecided => false,
        decision => !matches!(
            decision.candidate_pattern(),
            Ok(Some(pattern)) if pattern.listing_rows() == Some(live)
        ),
    }
}

/// The checks an agent approval of the URL-pattern `candidate` fails, none when it may go ahead.
/// Induction is label-blind, so the checks read no label: the candidate is decided, its pattern
/// compiles (decoding the candidate guarantees it), and it takes at least one URL of the review's
/// `sample` of crawled URLs and, on a sample of at least two, not every one.
/// Only sample URLs on `domain`, the crawl host of the review's ListingSource and the one host the
/// decision applies to, count. The one fetched evidence is where the [redirect probe
/// URLs](redirect_probe_urls) led, as `redirects` records them: most of those the console fetched
/// must not redirect to a page that is no product page under the pattern, and at least one must
/// have been fetched. A probe URL without a recorded fetch is no evidence either way;
/// `failed_fetches` names the probe URLs whose latest fetch failed, which the selector checks tell
/// from those still queued.
///
/// A pattern that [requires product markup](ProductUrlPattern::requires_product_markup) may take
/// every sample URL and the [probe paths](PROBE_PATHS): the scraper keeps only the pages whose
/// structured data describes one product, so the URL's shape need not tell them apart. In their
/// stead, at least one fetched probe page must describe one product by its own markup. A pattern
/// with a [product page selector](ProductUrlPattern::product_page_selector) may take them alike,
/// and must pass the [selector checks](product_page_selector_checks::product_page_selector_checks)
/// instead: the selector matches the probe pages and neither the sample's homepage nor its
/// information pages.
///
/// A candidate with a [listing-row rule](ProductUrlPattern::listing_rows) must keep `live_rows`,
/// the ListingSource's live rule, read from the source rather than from what the candidate says
/// of it, and pass the [listing-row checks](listing_row_checks::listing_row_checks) on what its
/// rule read on the fetched probe pages.
///
/// The checks show the pattern is a usable rule, not that it is right: no URL is classified by
/// keywords here, Claude decides what a product page is. A `NO_PATTERN` decision is a human's to
/// approve.
pub(crate) fn url_pattern_approval_checks(
    candidate: &UrlPatternReviewCandidate,
    live_rows: Option<&ListingRows>,
    domain: &str,
    sample: &[String],
    redirects: &[SampleRedirect],
    failed_fetches: &[Url],
) -> Vec<FailedApprovalCheck> {
    if changes_live_listing_rows(candidate, live_rows) {
        return vec![FailedApprovalCheck::ListingRowsNeedHuman];
    }
    let pattern = match &candidate.decision {
        UrlPatternDecision::Undecided => return vec![FailedApprovalCheck::CandidateUndecided],
        decision => match decision.candidate_pattern() {
            Ok(Some(pattern)) => pattern,
            Ok(None) => return vec![FailedApprovalCheck::NoPatternNeedsHuman],
            // Approval refuses an invalid pattern on its own.
            Err(_) => return Vec::new(),
        },
    };
    let takes = |url: &Url| CrawledUrl::new(url.clone()).matches_pattern(&pattern);
    let probe_urls = probe_urls_taken(&pattern, domain, sample);
    let shape_checks = if reads_product_pages_apart(&pattern) {
        vec![
            sample_share_check(&takes, domain, sample).filter(|check| {
                matches!(check, FailedApprovalCheck::PatternMatchesNoSampleUrl { .. })
            }),
            // The shared shape may take an invented route; the homepage and a query variant of a
            // product page describe one product too, so the shape must still leave them out.
            probe_path_check(&takes, domain, &MARKUP_PROBE_PATHS),
            pattern
                .requires_product_markup()
                .then(|| product_markup_check(&probe_urls, redirects))
                .flatten(),
        ]
    } else {
        vec![
            sample_share_check(&takes, domain, sample),
            probe_path_check(&takes, domain, &PROBE_PATHS),
        ]
    };
    shape_checks
        .into_iter()
        .flatten()
        .chain(sample_redirect_check(&pattern, &probe_urls, redirects))
        .chain(
            pattern
                .listing_rows()
                .map(|rule| listing_row_checks::listing_row_checks(rule, &probe_urls, redirects))
                .unwrap_or_default(),
        )
        .chain(
            pattern
                .product_page_selector()
                .map(|selector| {
                    product_page_selector_checks::product_page_selector_checks(
                        selector,
                        &probe_urls,
                        product_page_selector_checks::PagesLeftOut {
                            homepage: product_page_selector_checks::sample_homepage(domain, sample)
                                .as_ref(),
                            information_pages:
                                &product_page_selector_checks::sample_information_pages(
                                    domain, sample,
                                ),
                        },
                        redirects,
                        failed_fetches,
                    )
                })
                .unwrap_or_default(),
        )
        .collect()
}

/// Whether `pattern` keeps only some of the pages it takes, by their [product
/// markup](ProductUrlPattern::requires_product_markup) or its [product page
/// selector](ProductUrlPattern::product_page_selector), so its URLs' shape may be shared with a
/// shop's other pages.
fn reads_product_pages_apart(pattern: &ProductUrlPattern) -> bool {
    pattern.requires_product_markup() || pattern.product_page_selector().is_some()
}

/// The refusal of a pattern requiring product markup none of whose fetched `probe_urls` led to a
/// page that describes one product. While none was fetched, [`sample_redirect_check`] refuses.
fn product_markup_check(
    probe_urls: &[Url],
    redirects: &[SampleRedirect],
) -> Option<FailedApprovalCheck> {
    let fetched: Vec<&SampleRedirect> = probe_urls
        .iter()
        .filter_map(|url| redirects.iter().find(|redirect| redirect.url == *url))
        .collect();
    (!fetched.is_empty()
        && !fetched
            .iter()
            .any(|redirect| redirect.describes_one_product))
    .then_some(FailedApprovalCheck::ProductMarkupNotShown {
        fetched: fetched.len(),
    })
}

/// The most dropped captured product URLs a [`FailedApprovalCheck::CapturedProductUrlsDropped`]
/// refusal names.
const MAX_DROPPED_URLS_NAMED: usize = 10;

/// The refusal of a URL-pattern `candidate` under which `url_classifier`, as approval classifies
/// the stored URLs with it, would classify any of the ListingSource's `captured` product URLs as
/// no product URL. The guard fetches nothing for it: an exclusion that narrows an over-broad
/// pattern must leave every product whose listing was captured a product URL. An undecided or
/// `NO_PATTERN` candidate is refused by checks of its own.
pub(crate) fn captured_product_url_check(
    candidate: &UrlPatternReviewCandidate,
    captured: &[String],
    url_classifier: UrlClassifier,
) -> Option<FailedApprovalCheck> {
    let Ok(Some(pattern)) = candidate.decision.candidate_pattern() else {
        return None;
    };
    let dropped: Vec<&String> = captured
        .iter()
        .filter(|url| url_classifier.classify(url, Some(&pattern)) != UrlClass::ProductListing)
        .collect();
    (!dropped.is_empty()).then(|| FailedApprovalCheck::CapturedProductUrlsDropped {
        dropped_total: dropped.len(),
        urls: dropped
            .into_iter()
            .take(MAX_DROPPED_URLS_NAMED)
            .cloned()
            .collect(),
    })
}

/// The refusal of a URL-pattern `candidate` that adds a listing-row rule to a ListingSource whose
/// live pattern has none (`live_rows`) while it takes some of the source's `captured` product
/// URLs as listing pages, URLs that name no row. A live rule the candidate keeps was added by a
/// human, who settled the listings captured before it.
pub(crate) fn captured_listing_page_check(
    candidate: &UrlPatternReviewCandidate,
    live_rows: Option<&ListingRows>,
    captured: &[String],
    url_classifier: UrlClassifier,
) -> Option<FailedApprovalCheck> {
    let Ok(Some(pattern)) = candidate.decision.candidate_pattern() else {
        return None;
    };
    if live_rows.is_some() || pattern.listing_rows().is_none() {
        return None;
    }
    let listing_pages: Vec<&String> = captured
        .iter()
        .filter(|url| {
            Url::parse(url).is_ok_and(|url| {
                crate::spider::classification::listing_rows::row_key(&url).is_none()
            }) && url_classifier.classify(url, Some(&pattern)) == UrlClass::ProductListing
        })
        .collect();
    (!listing_pages.is_empty()).then(|| FailedApprovalCheck::CapturedListingPages {
        captured_total: listing_pages.len(),
        urls: listing_pages
            .into_iter()
            .take(MAX_DROPPED_URLS_NAMED)
            .cloned()
            .collect(),
    })
}

/// The most sample URLs the console fetches to see where a URL-pattern candidate's URLs redirect.
const MAX_REDIRECT_PROBES: usize = 5;
/// The most sample URLs the console fetches under a pattern that [reads its product pages
/// apart](reads_product_pages_apart): a shared shape takes a shop's routes and categories too, so
/// more pages give its products a chance to show.
const MAX_MARKUP_PROBES: usize = 8;

/// Where the console found a sample URL to lead when it fetched it: `final_url` is the URL itself
/// when it did not redirect. `final_url_stored_as_non_product` says whether the crawler stores the
/// redirect target as no product URL of the review's ListingSource, as the scraper's redirect
/// settlement reads it (`docs/crawler/networking.md#duplicate-targets`), and
/// `describes_one_product` whether the page it led to [describes one
/// product](crate::review::product_markup::describes_one_product) by its structured data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SampleRedirect {
    pub url: Url,
    pub final_url: Url,
    pub final_url_stored_as_non_product: bool,
    pub describes_one_product: bool,
    /// What a listing-row rule read on the page, when the console fetched it for a candidate with
    /// one.
    pub rows: Option<SurveyedRows>,
    /// How many elements of the page a product page selector matched, when the console fetched it
    /// for a candidate with one.
    pub selector_match: Option<SelectorMatch>,
}

/// The sample URLs whose redirects the guard reads for the URL-pattern `candidate`: the first
/// [`MAX_REDIRECT_PROBES`] on the crawl host `domain` that its pattern takes, in sample order, or,
/// under a pattern that [reads its product pages apart](reads_product_pages_apart),
/// [`MAX_MARKUP_PROBES`] of them spread over the sample by a hash of the URL; under a product page
/// selector, the sample's information pages and then its homepage too, which the selector must not
/// match, each once. None for a candidate without a usable pattern.
pub(crate) fn redirect_probe_urls(
    candidate: &UrlPatternReviewCandidate,
    domain: &str,
    sample: &[String],
) -> Vec<Url> {
    let Ok(Some(pattern)) = candidate.decision.candidate_pattern() else {
        return Vec::new();
    };
    let mut probes = probe_urls_taken(&pattern, domain, sample);
    if pattern.product_page_selector().is_some() {
        let left_out = product_page_selector_checks::sample_information_pages(domain, sample)
            .into_iter()
            .chain(product_page_selector_checks::sample_homepage(
                domain, sample,
            ));
        for page in left_out {
            if !probes.contains(&page) {
                probes.push(page);
            }
        }
    }
    probes
}

/// The sample URLs `pattern` takes on the crawl host `domain`, in sample order; under a
/// listing-row rule each item URL stands for the listing page it names, taken once, since the
/// console serves an item URL as its row alone.
fn probe_urls_taken(pattern: &ProductUrlPattern, domain: &str, sample: &[String]) -> Vec<Url> {
    let mut listing_pages = std::collections::HashSet::new();
    let taken = sample
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .filter(|url| {
            url_on_crawl_host(url, domain) && CrawledUrl::new(url.clone()).matches_pattern(pattern)
        })
        .map(|url| match pattern.listing_rows() {
            Some(_) => crate::spider::classification::listing_rows::listing_page_url(&url),
            None => url,
        })
        .filter(|url| pattern.listing_rows().is_none() || listing_pages.insert(url.clone()));
    if !reads_product_pages_apart(pattern) {
        return taken.take(MAX_REDIRECT_PROBES).collect();
    }
    // The sample stores the URLs of one crawl in URL order, which puts a shop's routes and
    // categories, such as `/a-propos/` and `/boutique/`, before most products.
    let mut taken: Vec<Url> = taken.collect();
    taken.sort_by_cached_key(|url| {
        use sha2::{Digest, Sha256};
        Sha256::digest(url.as_str().as_bytes())
    });
    taken.truncate(MAX_MARKUP_PROBES);
    taken
}

/// The refusal of a pattern most of whose fetched `probe_urls` redirect to no product page under
/// `pattern`, the way the scraper reads a product URL's redirect
/// (`docs/crawler/networking.md#redirect-removal-evidence`): a redirect that names the same page
/// is none, one to another page the pattern takes is a product page, and any other, or one to a
/// page stored as no product URL of the ListingSource, is not. A shop that redirects a few removed
/// products to a category page passes; a pattern whose URLs are such links does not. While none
/// of the probe URLs has a recorded fetch, the check fails closed.
fn sample_redirect_check(
    pattern: &ProductUrlPattern,
    probe_urls: &[Url],
    redirects: &[SampleRedirect],
) -> Option<FailedApprovalCheck> {
    let fetched: Vec<&SampleRedirect> = probe_urls
        .iter()
        .filter_map(|url| redirects.iter().find(|redirect| redirect.url == *url))
        .collect();
    let redirects: Vec<SampleRedirectFinding> = fetched
        .iter()
        .filter(|redirect| leads_to_non_product_page(pattern, redirect))
        .map(|redirect| SampleRedirectFinding {
            url: redirect.url.to_string(),
            redirect_target: redirect.final_url.to_string(),
        })
        .collect();
    if fetched.is_empty() && !probe_urls.is_empty() {
        return Some(FailedApprovalCheck::SampleRedirectsNotFetched {
            probe_urls: probe_urls.len(),
        });
    }
    (redirects.len() * 2 > fetched.len()).then_some(
        FailedApprovalCheck::SampleUrlsRedirectToNonProductPages {
            fetched: fetched.len(),
            redirects,
        },
    )
}

fn leads_to_non_product_page(pattern: &ProductUrlPattern, redirect: &SampleRedirect) -> bool {
    match RedirectTarget::of(&redirect.url, &redirect.final_url, Some(pattern)) {
        RedirectTarget::SamePage => false,
        target => {
            !is_same_logical_host(&redirect.url, &redirect.final_url)
                || !target.is_product_page()
                || redirect.final_url_stored_as_non_product
        }
    }
}

/// The refusal of a decision that takes none, or on a sample of two or more every one, of the
/// sample's URLs on the crawl host `domain`.
fn sample_share_check(
    takes: &impl Fn(&Url) -> bool,
    domain: &str,
    sample: &[String],
) -> Option<FailedApprovalCheck> {
    let on_domain: Vec<Url> = sample
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .filter(|url| url_on_crawl_host(url, domain))
        .collect();
    let sample_total = on_domain.len();
    let matched = on_domain.iter().filter(|url| takes(url)).count();
    if matched == 0 {
        Some(FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total })
    } else if sample_total >= 2 && matched == sample_total {
        Some(FailedApprovalCheck::PatternMatchesEverySampleUrl { sample_total })
    } else {
        None
    }
}

/// Paths on a shop's crawl host that no product URL has: its root, and made-up words without a
/// digit at each depth up to three segments and with a query. A decision that takes one
/// constrains no more than a URL's shape, such as `^/.+$`, `^/[^/?#]+/[^/?#]+$` or `.*` with the
/// root excluded, which the sample checks let through as soon as the sample holds one URL the
/// decision leaves out.
///
/// The made-up word in a path's last segment of two or more is a single word without a
/// separator, while one-segment words come both plain and hyphenated, as a shop's own pages are
/// named (`/agb`, `/about-us`). A decision that generalises a category segment but requires the
/// slug after it to hold a separator or a digit, as a product's slug of several words does,
/// therefore takes none: it tells products from the shop's single-word routes (`/cart`,
/// `/account/login`) and takes a category added later.
const PROBE_PATHS: [&str; 7] = [
    "/",
    "/aurahistoriaprobe",
    "/aura-historia-probe",
    "/aurahistoriaprobe/aurahistoriaprobe",
    "/aura-historia-probe/aurahistoriaprobe",
    "/aurahistoriaprobe/aurahistoriaprobe/aurahistoriaprobe",
    "/aura-historia-probe?aura-historia=probe",
];

/// The [`PROBE_PATHS`] a pattern that requires product markup must leave out: the homepage and a
/// query variant, which describe one product as often as the page they vary does.
const MARKUP_PROBE_PATHS: [&str; 2] = [PROBE_PATHS[0], PROBE_PATHS[6]];

/// The refusal of a decision that takes any of `probe_paths` on the crawl host `domain`.
fn probe_path_check(
    takes: &impl Fn(&Url) -> bool,
    domain: &str,
    probe_paths: &[&'static str],
) -> Option<FailedApprovalCheck> {
    let paths: Vec<&'static str> = probe_paths
        .iter()
        .copied()
        .filter(|path| Url::parse(&format!("https://{domain}{path}")).is_ok_and(|url| takes(&url)))
        .collect();
    (!paths.is_empty()).then_some(FailedApprovalCheck::PatternTakesProbePaths { paths })
}

/// The refusal of a live matrix whose pages were fetched more than `max_age` before `now`.
fn expired_check(
    evaluation: &LiveMatrixEvaluation,
    now: OffsetDateTime,
    max_age: Duration,
) -> Option<FailedApprovalCheck> {
    (now - evaluation.fetched_at > max_age).then_some(FailedApprovalCheck::LiveMatrixExpired {
        fetched_at: evaluation.fetched_at,
        max_age_minutes: max_age.as_secs() / 60,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::captured_identity_sample::{
        CapturedFields, CapturedProductUrl, SampledCapturedPage,
    };
    use crate::review::model::PAGE_ROLE_PRIMARY;
    use crate::review::row_identity_sweep::SweptRow;
    use crate::review::schema_evaluation::{
        evaluate_schema_matrix_for_live_review_pages, schema_matrix_deterministic_approval_ok,
    };
    use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
    use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
    use crate::scraper::css_selector::rule::{
        ExtractionCardinality, ExtractionKind, ExtractionRule,
    };
    use crate::scraper::plausibility::{CrossPageCheck, IdentityAgreementCheck};
    use crate::scraper::plausibility::{PlausibilityField, PlausibilityFinding};
    use crate::spider::classification::product_page_selector::ProductPageSelector;
    use crate::spider::classification::product_url_pattern::UrlPatternMatching;
    use crate::{CrawlerReviewId, CrawlerReviewPageId};
    use std::collections::HashMap;

    const CONFIGURATION: &str = "configuration-sha256";
    const MAX_AGE: Duration = Duration::from_secs(30 * 60);
    /// The ListingSource of the reviews, whose name no product title of these tests holds.
    const TEST_SOURCE_NAME: &str = "Example Antiques";

    fn rule(selector: &str, extract: ExtractionKind) -> ExtractionRule {
        ExtractionRule {
            selector: selector.into(),
            additional_selectors: Vec::new(),
            extract,
            cardinality: ExtractionCardinality::First,
        }
    }

    fn schema(title_selector: &str) -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: Some(rule("#product-id", ExtractionKind::Text)),
            title: Some(rule(title_selector, ExtractionKind::Text)),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(rule("#state", ExtractionKind::Text)),
            images: Some(rule(
                "img",
                ExtractionKind::Attribute { name: "src".into() },
            )),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    }

    /// A review page and the HTML the shop serves for it: a product whose title sits in a
    /// `title_tag` element holding `title`.
    fn product_page(slug: &str, title_tag: &str, title: &str) -> (CrawlerReviewPage, String) {
        (
            CrawlerReviewPage {
                review_page_id: CrawlerReviewPageId::new(),
                review_id: CrawlerReviewId::new(),
                url: format!("https://shop.example/products/{slug}"),
                role: PAGE_ROLE_PRIMARY.to_owned(),
                html_hash: String::new(),
                fetched: OffsetDateTime::now_utc(),
                not_product_reason: None,
            },
            format!(
                "<html><body><span id=\"product-id\">{slug}</span><{title_tag}>{title}</{title_tag}><span id=\"state\">Available</span><img src=\"{slug}.jpg\"></body></html>"
            ),
        )
    }

    fn notice_page(slug: &str) -> (CrawlerReviewPage, String) {
        let (page, _) = product_page(slug, "h1", slug);
        (
            page,
            "<html><body><p class=\"notice\">This item is no longer available</p></body></html>"
                .to_owned(),
        )
    }

    /// The live matrix the server stores after evaluating `schemas` and `templates` on `pages`
    /// at candidate version 3, its pages fetched `fetched_ago` before now.
    fn live_matrix(
        schemas: &[ProductCssSelectorSchema],
        templates: &[RemovedPageSchema],
        pages: &[(CrawlerReviewPage, String)],
        fetched_ago: Duration,
    ) -> SchemaMatrix {
        live_matrix_of_captured(schemas, templates, pages, fetched_ago, &HashMap::new())
    }

    /// As [`live_matrix`], with the source listing id each page URL's listing was captured under.
    fn live_matrix_of_captured(
        schemas: &[ProductCssSelectorSchema],
        templates: &[RemovedPageSchema],
        pages: &[(CrawlerReviewPage, String)],
        fetched_ago: Duration,
        captured_identities: &HashMap<String, String>,
    ) -> SchemaMatrix {
        let mut matrix = evaluate_schema_matrix_for_live_review_pages(
            CrawlerReviewId::new(),
            TEST_SOURCE_NAME,
            schemas,
            templates,
            pages,
            &[],
            captured_identities,
        );
        matrix.live_evaluation = Some(LiveMatrixEvaluation {
            candidate_version: 3,
            configuration_sha256: CONFIGURATION.to_owned(),
            fetched_at: OffsetDateTime::now_utc() - fetched_ago,
            captured_identity_sample: Some(CapturedIdentitySample::default()),
            url_hash_review_pages: Vec::new(),
            shared_row_identities: Vec::new(),
        });
        matrix
    }

    /// `matrix` with the captured-identity sample of `schemas` evaluated on `captured`, each a
    /// captured product URL's slug, the identity its listing was captured under, and its HTML
    /// (`None` when its fetch failed).
    fn with_captured_sample(
        mut matrix: SchemaMatrix,
        schemas: &[ProductCssSelectorSchema],
        live: &[ProductCssSelectorSchema],
        captured: &[(&str, &str, Option<String>)],
    ) -> SchemaMatrix {
        let sampled: Vec<SampledCapturedPage> = captured
            .iter()
            .map(|(slug, captured_identity, html)| {
                let url = format!("https://shop.example/products/{slug}");
                SampledCapturedPage {
                    page: CapturedProductUrl::stored(
                        url::Url::parse(&url).unwrap(),
                        (*captured_identity).to_owned(),
                        &url,
                    ),
                    html: html.clone(),
                }
            })
            .collect();
        matrix
            .live_evaluation
            .as_mut()
            .unwrap()
            .captured_identity_sample = Some(CapturedIdentitySample::evaluate(
            schemas,
            &[],
            live,
            &sampled,
        ));
        matrix
    }

    fn checks(
        matrix: Option<&SchemaMatrix>,
        pages: &[CrawlerReviewPage],
    ) -> Vec<FailedApprovalCheck> {
        checks_of(matrix, pages, 3, CONFIGURATION)
    }

    /// The checks of a review whose trail records that its author found no sold page, so the
    /// product pages that show "Available" test no sold page without refusing it.
    fn checks_of(
        matrix: Option<&SchemaMatrix>,
        pages: &[CrawlerReviewPage],
        candidate_version: i64,
        configuration_sha256: &str,
    ) -> Vec<FailedApprovalCheck> {
        checks_recorded(matrix, pages, candidate_version, configuration_sha256, true)
    }

    fn checks_recorded(
        matrix: Option<&SchemaMatrix>,
        pages: &[CrawlerReviewPage],
        candidate_version: i64,
        configuration_sha256: &str,
        no_sold_page_recorded: bool,
    ) -> Vec<FailedApprovalCheck> {
        product_schema_approval_checks(
            matrix,
            &CurrentReview {
                candidate_version,
                configuration_sha256,
                pages,
                no_sold_page_recorded,
            },
            OffsetDateTime::now_utc(),
            MAX_AGE,
        )
    }

    fn review_pages(pages: &[(CrawlerReviewPage, String)]) -> Vec<CrawlerReviewPage> {
        pages.iter().map(|(page, _)| page.clone()).collect()
    }

    fn guarded(page: &CrawlerReviewPage) -> GuardedPage {
        GuardedPage {
            review_page_id: page.review_page_id,
            url: page.url.clone(),
        }
    }

    #[test]
    fn should_pass_a_current_live_matrix_whose_schemas_cover_every_review_page() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h2", "Table"),
        ];
        let matrix = live_matrix(
            &[schema("h1"), schema("h2")],
            &[],
            &pages,
            Duration::from_secs(60),
        );

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
    }

    /// Only the server's own evaluation of the live pages vouches for an approval: neither no
    /// matrix nor the matrix schema generation stored of the pages it was given does.
    #[test]
    fn should_refuse_without_a_live_matrix() {
        let pages = [product_page("chair", "h1", "Chair")];
        let mut generated = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        generated.live_evaluation = None;

        for matrix in [None, Some(&generated)] {
            assert_eq!(
                checks(matrix, &review_pages(&pages)),
                vec![FailedApprovalCheck::LiveMatrixMissing]
            );
        }
    }

    /// A matrix of another candidate version, of another schema list or template set than
    /// approval would make live now, or of a page that left the review is outdated, whatever it
    /// shows.
    #[test]
    fn should_refuse_a_live_matrix_that_no_longer_describes_the_review() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("gone", "h1", "Gone"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        let current = review_pages(&pages);

        for refused in [
            checks_of(Some(&matrix), &current, 4, CONFIGURATION),
            checks_of(Some(&matrix), &current, 3, "another-configuration"),
            checks(Some(&matrix), &current[..1]),
        ] {
            assert!(
                matches!(
                    refused.as_slice(),
                    [FailedApprovalCheck::LiveMatrixOutdated { .. }]
                ),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn should_refuse_a_live_matrix_whose_pages_were_fetched_too_long_ago() {
        let pages = [product_page("chair", "h1", "Chair")];
        let matrix = live_matrix(
            &[schema("h1")],
            &[],
            &pages,
            MAX_AGE + Duration::from_secs(60),
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::LiveMatrixExpired {
                    max_age_minutes: 30,
                    ..
                }]
            ),
            "{refused:?}"
        );
    }

    /// A page that joined after the evaluation is not covered until the matrix evaluates it, and
    /// a page no schema applies to is not covered; neither is acknowledged away.
    #[test]
    fn should_refuse_review_pages_the_matrix_did_not_evaluate_or_no_schema_covers() {
        let evaluated = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h2", "Table"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &evaluated, Duration::ZERO);
        let (joined, _) = product_page("joined", "h1", "Joined");
        let mut current = review_pages(&evaluated);
        current.push(joined.clone());

        assert_eq!(
            checks(Some(&matrix), &current),
            vec![
                FailedApprovalCheck::PagesNotEvaluated {
                    pages: vec![guarded(&joined)],
                },
                FailedApprovalCheck::PagesNotCovered {
                    pages: vec![guarded(&evaluated[1].0)],
                },
            ]
        );
    }

    /// The dealer's profile can be a review's primary page: marked as no product page, it needs no
    /// schema, is not evaluated and no check counts it.
    #[test]
    fn should_not_refuse_a_marked_primary_page_as_not_covered() {
        let product = product_page("chair", "h1", "Chair");
        let (mut profile, _) = product_page("profile", "h1", "Chair");
        let profile_html = "<html><body><h2>Simon Wharton Antiques</h2></body></html>".to_owned();
        let unmarked = [product.clone(), (profile.clone(), profile_html.clone())];
        profile.not_product_reason = Some("the dealer's profile".to_owned());
        let marked = [product, (profile, profile_html)];

        let refused = checks(
            Some(&live_matrix(
                &[schema("h1")],
                &[],
                &unmarked,
                Duration::ZERO,
            )),
            &review_pages(&unmarked),
        );
        assert!(
            refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::PagesNotCovered { .. })),
            "{refused:?}"
        );
        let matrix = live_matrix(&[schema("h1")], &[], &marked, Duration::ZERO);
        assert_eq!(matrix.candidates[0].pages.len(), 1);
        assert_eq!(checks(Some(&matrix), &review_pages(&marked)), Vec::new());
    }

    #[test]
    fn should_not_count_a_marked_page_as_the_sold_page() {
        let (sold, sold_html) = product_page("sold", "h1", "Sold chair");
        let mut sold = sold;
        sold.not_product_reason = Some("a gift card".to_owned());
        let pages = [
            product_page("chair", "h1", "Chair"),
            (sold, sold_html.replace("Available", "Sold")),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(
            Some(&matrix),
            &review_pages(&pages),
            3,
            CONFIGURATION,
            false,
        );

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::NoSoldPageTested { .. }]
            ),
            "{refused:?}"
        );
    }

    /// A marked page shows no product, so a title it shares with a product page is no repetition.
    #[test]
    fn should_not_compare_a_marked_page_with_the_product_pages() {
        let (mut profile, profile_html) = product_page("profile", "h1", "Antique Shop");
        profile.not_product_reason = Some("the dealer's profile".to_owned());
        let pages = [
            product_page("chair", "h1", "Antique Shop"),
            (profile, profile_html),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
    }

    /// A matrix that evaluated a page marked since is outdated; marking drops the stored matrix, so
    /// only a matrix stored in a race can show it.
    #[test]
    fn should_refuse_a_live_matrix_that_evaluated_a_page_marked_since() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        let mut current = review_pages(&pages);
        current[1].not_product_reason = Some("a category page".to_owned());

        let refused = checks(Some(&matrix), &current);

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::LiveMatrixOutdated { .. }]
            ),
            "{refused:?}"
        );
    }

    /// Every field is optional: a page on which the schema finds the title element without text is
    /// captured without a title, which neither leaves it uncovered nor refuses the approval.
    #[test]
    fn should_accept_a_schema_that_leaves_the_title_empty_on_a_product_page() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("untitled", "h1", " "),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(refused, Vec::new());
        assert!(schema_matrix_deterministic_approval_ok(&matrix));
    }

    /// A review page of an artwork named `1973` (#3159), which its page shows in the heading and
    /// the image's alt text, or only in the heading when `repeated` is false.
    fn letterless_title_page(repeated: bool) -> (CrawlerReviewPage, String) {
        let (page, _) = product_page("galerie-1973", "h1", "1973");
        let alt = if repeated { "1973" } else { "Gemälde" };
        (
            page,
            format!(
                "<html><body><span id=\"product-id\">galerie-1973</span><h1>1973</h1><span id=\"state\">Available</span><img src=\"galerie-1973.jpg\" alt=\"{alt}\"></body></html>"
            ),
        )
    }

    /// The approval guard takes a letterless title the page repeats for the product, also when it
    /// reads the matrix back from the review's validation summary, and still refuses one the page
    /// shows once, as a catalogue number in the title slot.
    #[test]
    fn should_accept_a_letterless_title_only_where_the_page_names_the_product_by_it() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            letterless_title_page(true),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        let stored = crate::review::schema_evaluation::stored_schema_matrix(
            &serde_json::json!({ "schema_matrix": matrix }),
        )
        .expect("a stored matrix")
        .expect("it decodes");

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
        assert_eq!(checks(Some(&stored), &review_pages(&pages)), Vec::new());

        let pages = [
            product_page("chair", "h1", "Chair"),
            letterless_title_page(false),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        assert!(
            checks(Some(&matrix), &review_pages(&pages))
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::ImplausibleExtraction { .. }))
        );
    }

    /// The pages of a matrix whose only refusal is its implausible extractions, asserting that
    /// deterministic approval in `auto` mode refuses the same matrix, so the guard is never less
    /// strict than that gate.
    fn implausible_only(
        matrix: &SchemaMatrix,
        pages: &[CrawlerReviewPage],
    ) -> Vec<ImplausiblePage> {
        let refused = checks(Some(matrix), pages);
        assert!(
            !schema_matrix_deterministic_approval_ok(matrix),
            "the auto gate refuses it too"
        );
        match refused.as_slice() {
            [FailedApprovalCheck::ImplausibleExtraction { pages }] => {
                assert_eq!(
                    *pages,
                    implausible_pages(
                        matrix,
                        PriceTextAcceptance::OnStatusSlot,
                        crate::review::model::LinkIdentity::Blocks,
                    )
                );
                pages.clone()
            }
            other => panic!("expected only implausible extractions: {other:?}"),
        }
    }

    /// A status slot shows "Sold" on sold pages and the amount on an odd live one: price text in
    /// `state` short of most pages for sale is accepted once the same rule resolves to sold on a
    /// review page, and then also tests a sold page; `auto` approval still refuses it.
    #[test]
    fn should_accept_price_text_in_a_state_that_resolves_to_sold_on_another_page() {
        let pages = [
            page_in_state("chair", "£ 3,800 plus VAT"),
            page_in_state("desk", "In stock"),
            page_in_state("table", "Sold"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        assert_eq!(
            checks_recorded(
                Some(&matrix),
                &review_pages(&pages),
                3,
                CONFIGURATION,
                false
            ),
            Vec::new()
        );
        assert!(!schema_matrix_deterministic_approval_ok(&matrix));
    }

    /// A slot that shows the amount on most review pages leaves most listings without an
    /// availability, so its price text is refused although the slot resolves to sold on one page.
    #[test]
    fn should_refuse_price_text_in_a_status_slot_on_most_pages() {
        let pages = [
            page_in_state("chair", "£ 3,800 plus VAT"),
            page_in_state("desk", "195,-"),
            page_in_state("table", "Sold"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(
            Some(&matrix),
            &review_pages(&pages),
            3,
            CONFIGURATION,
            false,
        );

        let implausible = refused
            .iter()
            .find_map(|check| match check {
                FailedApprovalCheck::ImplausibleExtraction { pages } => Some(pages),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected implausible extractions: {refused:?}"));
        assert_eq!(implausible.len(), 2, "{implausible:?}");
        for page in implausible {
            assert!(
                page.plausibility_findings
                    .as_slice()
                    .iter()
                    .all(PlausibilityFinding::is_price_text_on_state),
                "{page:?}"
            );
        }
    }

    /// Sold review pages prove the slot a status slot but say nothing about the pages for sale:
    /// adding them does not bring price text on every page for sale below the share.
    #[test]
    fn should_refuse_a_status_slot_that_shows_the_price_on_every_page_for_sale() {
        let pages = [
            page_in_state("chair", "£ 3,800 plus VAT"),
            page_in_state("desk", "195,-"),
            page_in_state("table", "Sold"),
            page_in_state("lamp", "Sold"),
            page_in_state("clock", "Sold"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(
            Some(&matrix),
            &review_pages(&pages),
            3,
            CONFIGURATION,
            false,
        );

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::ImplausibleExtraction { pages }] if pages.len() == 2
            ),
            "{refused:?}"
        );
    }

    /// A review may hold only one page for sale: a status slot that shows the price there is
    /// refused however many sold pages show the label, while a second page for sale with a label
    /// makes the price an odd page the guard accepts on a status slot.
    #[rstest::rstest]
    #[case::the_only_page_for_sale(&[("chair", "£ 3,800 plus VAT")], true)]
    #[case::one_of_two_pages_for_sale(&[("chair", "£ 3,800 plus VAT"), ("desk", "In stock")], false)]
    fn should_refuse_a_status_slot_that_shows_the_price_on_the_only_page_for_sale(
        #[case] for_sale: &[(&str, &str)],
        #[case] refused_expected: bool,
    ) {
        let pages: Vec<_> = for_sale
            .iter()
            .map(|(slug, state)| page_in_state(slug, state))
            .chain([
                page_in_state("table", "Sold"),
                page_in_state("lamp", "Sold"),
            ])
            .collect();
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(
            Some(&matrix),
            &review_pages(&pages),
            3,
            CONFIGURATION,
            false,
        );

        assert_eq!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::ImplausibleExtraction { pages }] if pages.len() == 1
            ),
            refused_expected,
            "{refused:?}"
        );
        assert_eq!(refused.is_empty(), !refused_expected, "{refused:?}");
    }

    /// Without a page on which the slot resolves to sold, price text in `state` stays refused.
    #[test]
    fn should_refuse_price_text_in_a_state_that_resolves_on_no_page() {
        let pages = [
            page_in_state("chair", "£ 3,800 plus VAT"),
            page_in_state("table", "POA"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(
            Some(&matrix),
            &review_pages(&pages),
            3,
            CONFIGURATION,
            false,
        );

        assert!(
            refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::ImplausibleExtraction { .. })),
            "{refused:?}"
        );
        assert!(
            refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::NoSoldPageTested { .. })),
            "{refused:?}"
        );
    }

    /// Two review pages show different products, so a title both extract names the shop or the
    /// category, not the product, even where the schema covers every page.
    #[test]
    fn should_refuse_a_value_the_schema_extracts_from_the_pages_of_two_products() {
        let pages = [
            product_page("chair", "h1", "Antique Shop"),
            product_page("table", "h1", "Antique Shop"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let implausible = implausible_only(&matrix, &review_pages(&pages));

        assert_eq!(implausible.len(), 2, "{implausible:?}");
        for page in &implausible {
            assert!(
                matches!(
                    page.cross_page_findings.as_slice(),
                    [finding] if finding.field == PlausibilityField::Title
                        && finding.check == CrossPageCheck::RepeatedAcrossPages
                ),
                "{page:?}"
            );
        }
    }

    /// The exempt price text of a status slot is no reason for the refusal, so the refusal does not
    /// list it next to the check that blocks.
    #[test]
    fn should_list_only_the_blocking_checks_of_an_implausible_page() {
        let (chair, chair_html) = product_page("chair", "h1", "Antique Shop");
        let (desk, desk_html) = product_page("desk", "h1", "Antique Shop");
        let (table, table_html) = product_page("table", "h1", "Antique Shop");
        let pages = [
            (chair, chair_html.replace("Available", "£ 3,800 plus VAT")),
            (desk, desk_html.replace("Available", "In stock")),
            (table, table_html.replace("Available", "Sold")),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let implausible = implausible_only(&matrix, &review_pages(&pages));

        assert_eq!(implausible.len(), 3, "{implausible:?}");
        for page in &implausible {
            assert!(page.plausibility_findings.is_empty(), "{page:?}");
        }
        assert_eq!(
            FailedApprovalCheck::ImplausibleExtraction { pages: implausible }.to_string(),
            "3 extraction(s) fail a plausibility check deterministic approval refuses: \
             title REPEATED_ACROSS_PAGES on https://shop.example/products/chair; \
             title REPEATED_ACROSS_PAGES on https://shop.example/products/desk; \
             title REPEATED_ACROSS_PAGES on https://shop.example/products/table"
        );
    }

    /// An identity other than the one the page's listing was captured under would split the
    /// product into two listings or stop its updates.
    #[test]
    fn should_refuse_an_identity_that_differs_from_the_captured_one() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ];
        let captured = HashMap::from([(pages[0].0.url.clone(), "chair-1890".to_owned())]);
        let matrix =
            live_matrix_of_captured(&[schema("h1")], &[], &pages, Duration::ZERO, &captured);

        let implausible = implausible_only(&matrix, &review_pages(&pages));

        assert!(
            matches!(
                implausible.as_slice(),
                [page] if page.url == pages[0].0.url
                    && matches!(
                        page.identity_agreement_findings.as_slice(),
                        [finding] if finding.check
                            == IdentityAgreementCheck::DiffersFromCapturedIdentity
                    )
            ),
            "{implausible:?}"
        );
    }

    /// A per-page finding that only lowers a schema's rank, such as a price of zeros, leaves the
    /// page covered and still refuses deterministic approval, so it refuses the agent's too.
    #[test]
    fn should_refuse_a_per_page_finding_that_leaves_the_page_covered() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ]
        .map(|(page, html)| {
            (
                page,
                html.replace("</body>", "<span class=\"price\">£0.00</span></body>"),
            )
        });
        let mut priced = schema("h1");
        priced.price = Some(rule(".price", ExtractionKind::Text));
        let matrix = live_matrix(&[priced], &[], &pages, Duration::ZERO);

        let implausible = implausible_only(&matrix, &review_pages(&pages));

        assert_eq!(implausible.len(), 2, "{implausible:?}");
        for page in &implausible {
            assert!(
                page.plausibility_findings
                    .as_slice()
                    .iter()
                    .all(|finding| finding.field == PlausibilityField::Price),
                "{page:?}"
            );
        }
    }

    /// A page declared removed is resolved only where a template captures it as removed in the
    /// server's evaluation; a template that matches nothing resolves nothing.
    #[test]
    fn should_count_a_page_only_where_a_removed_page_template_captures_it() {
        let pages = [product_page("chair", "h1", "Chair"), notice_page("sold")];
        let template = |text: &str| RemovedPageSchema {
            selector: ".notice".into(),
            text: Some(text.to_owned()),
            regex: None,
        };
        let captured = live_matrix(
            &[schema("h1")],
            &[template("no longer available")],
            &pages,
            Duration::ZERO,
        );
        let unmatched = live_matrix(
            &[schema("h1")],
            &[template("sold out")],
            &pages,
            Duration::ZERO,
        );

        assert_eq!(checks(Some(&captured), &review_pages(&pages)), Vec::new());
        assert_eq!(
            checks(Some(&unmatched), &review_pages(&pages)),
            vec![FailedApprovalCheck::PagesNotCovered {
                pages: vec![guarded(&pages[1].0)],
            }]
        );
    }

    #[test]
    fn should_refuse_a_rule_that_matches_nothing_on_every_page_its_schema_applies_to() {
        let pages = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ];
        let mut priced = schema("h1");
        priced.price = Some(rule(".price", ExtractionKind::Text));
        let matrix = live_matrix(&[priced], &[], &pages, Duration::ZERO);

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::RuleMatchesNothing { rules }]
                    if rules.len() == 1 && rules[0].field == "price" && rules[0].page_count == 2
            ),
            "{refused:?}"
        );
    }

    const PROSE: &str = "A Georgian oak chest of drawers with original brass handles, restored in 2019 and in very good condition.";

    /// `pages` whose HTML also shows a price and a description block.
    fn with_price_and_description(
        pages: [(CrawlerReviewPage, String); 2],
    ) -> [(CrawlerReviewPage, String); 2] {
        pages.map(|(page, html)| {
            let content = format!(
                "<span class=\"price\">Price £113</span><div class=\"description\">{PROSE}</div></body>"
            );
            (page, html.replace("</body>", &content))
        })
    }

    #[test]
    fn should_name_the_pages_that_show_a_price_and_a_description_no_rule_captures() {
        let pages = with_price_and_description([
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ]);
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(
            refused,
            vec![FailedApprovalCheck::ContentRuleMissing {
                rules: vec![
                    MissingContentRule {
                        field: "price",
                        pages: pages.iter().map(|(page, _)| guarded(page)).collect(),
                    },
                    MissingContentRule {
                        field: "description",
                        pages: pages.iter().map(|(page, _)| guarded(page)).collect(),
                    },
                ],
            }]
        );
    }

    /// A `state` rule on another schema that applies to the same pages captures their
    /// availability, so the stateless schema is not refused for it.
    #[test]
    fn should_accept_a_state_rule_another_applying_schema_holds() {
        let pages = with_price_and_description([
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ])
        .map(|(page, html)| {
            (
                page,
                html.replace(
                    "<span id=\"state\">Available</span>",
                    "<span id=\"state\"><button>Enquire</button></span>",
                ),
            )
        });
        let mut stateless = schema("h1");
        stateless.state = None;
        stateless.price = Some(rule(".price", ExtractionKind::Text));
        stateless.description = Some(rule(".description", ExtractionKind::Text));
        let mut with_state = stateless.clone();
        with_state.state = Some(rule("#state", ExtractionKind::Text));
        let matrix = live_matrix(&[stateless, with_state], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(Some(&matrix), &review_pages(&pages), 3, CONFIGURATION, true);

        assert!(
            !refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::ContentRuleMissing { .. })),
            "{refused:?}"
        );
    }

    /// A page that shows an availability, such as an enquiry button, needs a `state` rule: a
    /// candidate that leaves it out leaves every listing without one.
    #[test]
    fn should_name_the_pages_that_show_an_availability_no_state_rule_captures() {
        let pages = with_price_and_description([
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ])
        .map(|(page, html)| {
            (
                page,
                html.replace(
                    "<span id=\"state\">Available</span>",
                    "<button>Enquire</button>",
                ),
            )
        });
        let mut stateless = schema("h1");
        stateless.state = None;
        stateless.price = Some(rule(".price", ExtractionKind::Text));
        stateless.description = Some(rule(".description", ExtractionKind::Text));
        let matrix = live_matrix(&[stateless], &[], &pages, Duration::ZERO);

        let refused = checks_recorded(Some(&matrix), &review_pages(&pages), 3, CONFIGURATION, true);

        assert_eq!(
            refused,
            vec![FailedApprovalCheck::ContentRuleMissing {
                rules: vec![MissingContentRule {
                    field: "state",
                    pages: pages.iter().map(|(page, _)| guarded(page)).collect(),
                }],
            }]
        );
    }

    #[test]
    fn should_pass_rules_for_what_the_pages_show_and_pages_that_show_nothing_to_capture() {
        let shown = with_price_and_description([
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ]);
        let mut captured = schema("h1");
        captured.price = Some(rule(".price", ExtractionKind::Text));
        captured.description = Some(rule(".description", ExtractionKind::Text));
        let matrix = live_matrix(&[captured], &[], &shown, Duration::ZERO);
        assert_eq!(checks(Some(&matrix), &review_pages(&shown)), Vec::new());

        // An auction-style shop shows its estimate in the price element.
        let mut estimated = schema("h1");
        estimated.price_estimate_min = Some(rule(".price", ExtractionKind::Text));
        estimated.description = Some(rule(".description", ExtractionKind::Text));
        let matrix = live_matrix(&[estimated], &[], &shown, Duration::ZERO);
        assert_eq!(checks(Some(&matrix), &review_pages(&shown)), Vec::new());

        let bare = [
            product_page("chair", "h1", "Chair"),
            product_page("table", "h1", "Table"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &bare, Duration::ZERO);
        assert_eq!(checks(Some(&matrix), &review_pages(&bare)), Vec::new());
    }

    /// A matrix stored before the page signals cannot show what the pages hold, so it is outdated
    /// rather than passing the content check unseen.
    #[test]
    fn should_treat_a_live_matrix_without_page_signals_as_outdated() {
        let pages = [product_page("chair", "h1", "Chair")];
        let mut matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        matrix.page_signals.clear();

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::LiveMatrixOutdated { .. }]
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn should_treat_a_live_matrix_without_a_captured_identity_sample_as_outdated() {
        let pages = [product_page("chair", "h1", "Chair")];
        let mut matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        matrix
            .live_evaluation
            .as_mut()
            .unwrap()
            .captured_identity_sample = None;

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(
            matches!(
                refused.as_slice(),
                [FailedApprovalCheck::LiveMatrixOutdated { reason }] if reason.contains("captured product URLs")
            ),
            "{refused:?}"
        );
    }

    /// A repair for the review's page that no longer extracts a captured page the live schemas
    /// extract would stop updating that listing and open the next review: the guard refuses it.
    #[test]
    fn should_refuse_a_candidate_that_breaks_a_captured_page_the_live_schemas_extract() {
        let pages = [product_page("chair", "h2", "Chair")];
        let candidate = [schema("h2")];
        let (_, lamp_html) = product_page("lamp", "h1", "Lamp");
        let matrix = with_captured_sample(
            live_matrix(&candidate, &[], &pages, Duration::ZERO),
            &candidate,
            &[schema("h1")],
            &[("lamp", "lamp", Some(lamp_html))],
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(
            refused,
            vec![FailedApprovalCheck::CapturedPagesBroken {
                sample_total: 1,
                pages: vec![BrokenCapturedPage {
                    url: "https://shop.example/products/lamp".to_owned(),
                    lost: "page",
                }],
            }]
        );
        assert!(
            refused[0]
                .to_string()
                .contains("products/lamp loses its page")
        );
    }

    /// A repair may rightly drop a rule that read the wrong element, so lost images block
    /// nothing; the live evaluation shows it to the reviewer instead.
    #[test]
    fn should_not_refuse_a_candidate_that_only_drops_images_the_live_schemas_extract() {
        let pages = [product_page("chair", "h1", "Chair")];
        let mut without_images = schema("h1");
        without_images.images = None;
        let candidate = [without_images];
        let (_, lamp_html) = product_page("lamp", "h1", "Lamp");
        let matrix = with_captured_sample(
            live_matrix(&candidate, &[], &pages, Duration::ZERO),
            &candidate,
            &[schema("h1")],
            &[("lamp", "lamp", Some(lamp_html))],
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(
            !refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::CapturedPagesBroken { .. })),
            "{refused:?}"
        );
    }

    /// The review's own pages were never captured, so only the sample of the ListingSource's
    /// captured URLs shows that the candidate's identity rule contradicts the captured listings.
    #[test]
    fn should_refuse_an_identity_that_differs_from_a_captured_url_outside_the_review_pages() {
        let pages = [product_page("chair", "h1", "Chair")];
        let schemas = [schema("h1")];
        let (_, lamp_html) = product_page("lamp-0815", "h1", "Lamp");
        let (_, vase_html) = product_page("vase", "h1", "Vase");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[
                ("lamp-0815", "SKU-0815", Some(lamp_html)),
                ("vase", "vase", Some(vase_html)),
            ],
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(
            refused,
            vec![FailedApprovalCheck::CapturedIdentityDiffers {
                sample_total: 2,
                pages: vec![CapturedIdentityPage {
                    url: "https://shop.example/products/lamp-0815".to_owned(),
                    captured_identity: "SKU-0815".to_owned(),
                    captured_under_url_hash: false,
                    outcome: CapturedIdentityOutcome::Differs {
                        identities: vec!["lamp-0815".to_owned()],
                    },
                    live_title: None,
                    candidate_title: Some("Lamp".to_owned()),
                    live_fields: None,
                    candidate_fields: Some(CapturedFields {
                        title: true,
                        price: false,
                        state: true,
                        images: true,
                    }),
                    candidate_removes: false,
                }],
            }]
        );
        assert!(refused[0].to_string().contains(
            "https://shop.example/products/lamp-0815 captured as 'SKU-0815', derives 'lamp-0815'"
        ));
    }

    /// A listing captured under its URL hash while its page showed no identity, whose page the
    /// candidate now reads an identity from, contradicts no rule: the guard lets it pass and the
    /// listing keeps its captured hash (#3222).
    #[test]
    fn should_pass_an_identity_read_from_a_captured_url_whose_listing_holds_its_url_hash() {
        let pages = [product_page("chair", "h1", "Chair")];
        let schemas = [schema("h1")];
        let (_, sessel_html) = product_page("sessel-11067", "h1", "Sessel");
        let url_hash = url_hash_identity("https://shop.example/products/sessel-11067");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[("sessel-11067", &url_hash, Some(sessel_html))],
        );

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
        let sample = matrix
            .live_evaluation
            .as_ref()
            .and_then(|evaluation| evaluation.captured_identity_sample.as_ref())
            .unwrap();
        assert_eq!(
            sample
                .url_hash_listings()
                .map(|(page, identity)| (page.url.as_str(), identity))
                .collect::<Vec<_>>(),
            vec![("https://shop.example/products/sessel-11067", "sessel-11067")]
        );
    }

    fn url_hash_identity(url: &str) -> String {
        crate::scraper::raw_input::capture_source_listing_id("", url)
            .unwrap()
            .to_string()
    }

    #[test]
    fn should_pass_a_candidate_that_keeps_the_identities_of_the_sampled_captured_urls() {
        let pages = [product_page("chair", "h1", "Chair")];
        let schemas = [schema("h1")];
        let (_, vase_html) = product_page("vase", "h1", "Vase");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[("vase", "vase", Some(vase_html)), ("gone", "gone", None)],
        );

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
    }

    #[test]
    fn should_refuse_a_captured_identity_sample_whose_urls_could_not_be_fetched() {
        let pages = [product_page("chair", "h1", "Chair")];
        let schemas = [schema("h1")];
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[("vase", "vase", None), ("lamp", "lamp", None)],
        );

        assert_eq!(
            checks(Some(&matrix), &review_pages(&pages)),
            vec![FailedApprovalCheck::CapturedIdentitySampleNotFetched { sample_total: 2 }]
        );
    }

    /// The live matrix swept the listing pages of the review's rows and found one identity on
    /// rows that show different items.
    #[test]
    fn should_refuse_an_identity_rows_of_different_items_share() {
        let pages = [product_page("chair", "h1", "Chair")];
        let schemas = [schema("h1")];
        let mut matrix = live_matrix(&schemas, &[], &pages, Duration::ZERO);
        let shared = SharedRowIdentity {
            identity: "99b73cf".to_owned(),
            rows: vec![
                SweptRow {
                    url: "https://shop.example/silber/?aura-row=99b73cf".to_owned(),
                    title: Some("Teedose".to_owned()),
                },
                SweptRow {
                    url: "https://shop.example/uhren/?aura-row=99b73cf".to_owned(),
                    title: Some("Stockuhr".to_owned()),
                },
            ],
        };
        matrix
            .live_evaluation
            .as_mut()
            .expect("live evaluation")
            .shared_row_identities = vec![shared.clone()];

        assert_eq!(
            checks(Some(&matrix), &review_pages(&pages)),
            vec![FailedApprovalCheck::RowIdentityShared {
                identities: vec![shared]
            }]
        );
    }

    /// A product page whose identity element holds the page's own URL, as a rule on the
    /// canonical link or `og:url` reads it.
    fn url_identity_page(slug: &str, title: &str) -> (CrawlerReviewPage, String) {
        let (page, html) = product_page(slug, "h1", title);
        let html = html.replace(
            &format!("id=\"product-id\">{slug}<"),
            &format!("id=\"product-id\">{}<", page.url),
        );
        (page, html)
    }

    /// Whether `refused` holds an implausible extraction on every one of `page_count` review
    /// pages whose only blocking finding is an identity that is a URL.
    fn refuses_url_identities(refused: &[FailedApprovalCheck], page_count: usize) -> bool {
        refused.iter().any(|check| match check {
            FailedApprovalCheck::ImplausibleExtraction { pages } => {
                pages.len() == page_count
                    && pages.iter().all(|page| {
                        let findings = page.plausibility_findings.as_slice();
                        !findings.is_empty()
                            && findings
                                .iter()
                                .all(|finding| finding.is_link_or_path_identity())
                    })
            }
            _ => false,
        })
    }

    /// A source with no captured listings must not start capturing under the page URL.
    #[test]
    fn should_refuse_a_url_identity_on_a_source_without_captured_listings() {
        let pages = [
            url_identity_page("chair", "Chair"),
            url_identity_page("table", "Table"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refuses_url_identities(&refused, 2), "{refused:?}");
    }

    /// The listings were captured under their page URLs and cannot move to another identity,
    /// so a candidate that keeps deriving those URLs stays approvable.
    #[test]
    fn should_pass_a_url_identity_the_listings_were_captured_under() {
        let pages = [
            url_identity_page("chair", "Chair"),
            url_identity_page("table", "Table"),
        ];
        let schemas = [schema("h1")];
        let (vase, vase_html) = url_identity_page("vase", "Vase");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[("vase", vase.url.as_str(), Some(vase_html))],
        );

        assert_eq!(checks(Some(&matrix), &review_pages(&pages)), Vec::new());
    }

    /// Listings captured under a product code keep refusing a switch to URL identities: the
    /// sample shows the switch, and the URL identity stays implausible.
    #[test]
    fn should_refuse_a_url_identity_where_the_listings_were_captured_under_a_code() {
        let pages = [
            url_identity_page("chair", "Chair"),
            url_identity_page("table", "Table"),
        ];
        let schemas = [schema("h1")];
        let (_, vase_html) = url_identity_page("vase", "Vase");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[("vase", "SKU-0815", Some(vase_html))],
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert!(refuses_url_identities(&refused, 2), "{refused:?}");
        assert!(
            refused
                .iter()
                .any(|check| matches!(check, FailedApprovalCheck::CapturedIdentityDiffers { .. })),
            "{refused:?}"
        );
    }

    /// The exemption covers an identity that links to a page of the shop, not any link: an
    /// image `src` a schema reads as the identity stays refused even where the sampled
    /// listings were captured under the same kind of value.
    #[test]
    fn should_refuse_an_image_url_identity_where_the_listings_were_captured_under_one() {
        let image_identity_page = |slug: &str, title: &str| {
            let (page, html) = product_page(slug, "h1", title);
            let html = html.replace(
                &format!("id=\"product-id\">{slug}<"),
                &format!("id=\"product-id\">https://shop.example/images/{slug}.jpg<"),
            );
            (page, html)
        };
        let pages = [
            image_identity_page("chair", "Chair"),
            image_identity_page("table", "Table"),
        ];
        let schemas = [schema("h1")];
        let (_, vase_html) = image_identity_page("vase", "Vase");
        let matrix = with_captured_sample(
            live_matrix(&schemas, &[], &pages, Duration::ZERO),
            &schemas,
            &[],
            &[(
                "vase",
                "https://shop.example/images/vase.jpg",
                Some(vase_html),
            )],
        );

        let refused = checks(Some(&matrix), &review_pages(&pages));

        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refuses_url_identities(&refused, 2), "{refused:?}");
    }

    /// A page whose `state` element holds `state`.
    fn page_in_state(slug: &str, state: &str) -> (CrawlerReviewPage, String) {
        let (page, html) = product_page(slug, "h1", slug);
        (page, html.replace("Available", state))
    }

    /// A `state` its schema reads the same on every covered page, such as a presence label whose
    /// marker the page chrome carries, tells no sold page from one for sale: it does not pass the
    /// sold-page check, and a sold one is refused on its own, a record that the shop shows no
    /// sold page included, since approving it would mark every listing sold. The same label on
    /// one page among others passes.
    #[test]
    fn should_refuse_a_sold_state_its_schema_reads_on_every_page_even_with_a_record() {
        let everywhere = [
            page_in_state("chair", "Sold"),
            page_in_state("table", "Sold"),
        ];
        let one_of_two = [
            page_in_state("chair", "Sold"),
            page_in_state("table", "In stock"),
        ];
        let checks = |pages: &[(CrawlerReviewPage, String)], recorded: bool| {
            let matrix = live_matrix(&[schema("h1")], &[], pages, Duration::ZERO);
            checks_recorded(
                Some(&matrix),
                &review_pages(pages),
                3,
                CONFIGURATION,
                recorded,
            )
        };
        let sold_everywhere = FailedApprovalCheck::SoldStateOnEveryPage {
            schemas: vec![SoldStateOnEveryPage {
                schema_index: 0,
                state: "Sold".to_owned(),
            }],
        };

        let refused = checks(&everywhere, false);
        assert!(
            matches!(
                refused.as_slice(),
                [first, FailedApprovalCheck::NoSoldPageTested { states_seen }]
                    if *first == sold_everywhere
                        && states_seen.iter().all(|seen| seen.on_every_page && seen.resolves_to == Some("SOLD_OUT"))
            ),
            "{refused:?}"
        );
        assert_eq!(checks(&everywhere, true), vec![sold_everywhere]);
        assert_eq!(checks(&one_of_two, false), Vec::new());
    }

    /// A `state` that names no availability on any review page, such as a contact form's submit
    /// button, gives no listing an availability: it is refused even with the author's record that
    /// the shop shows no sold page. One page whose `state` names one, or an enquiry action the
    /// normalization does not resolve yet, passes.
    #[test]
    fn should_refuse_a_state_that_names_no_availability_on_any_page_even_with_a_record() {
        let checks = |states: &[&str]| {
            let pages: Vec<_> = states
                .iter()
                .map(|state| page_in_state(&state.to_lowercase().replace(' ', "-"), state))
                .collect();
            let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
            checks_recorded(Some(&matrix), &review_pages(&pages), 3, CONFIGURATION, true)
        };
        let refusal = |states: &[&str]| {
            vec![FailedApprovalCheck::StateNamesNoAvailability {
                schemas: vec![StateWithoutAvailability {
                    schema_index: 0,
                    states: states.iter().map(|state| (*state).to_owned()).collect(),
                }],
            }]
        };

        assert_eq!(
            checks(&["Nachricht senden", "Send request"]),
            refusal(&["Nachricht senden", "Send request"])
        );
        assert_eq!(
            checks(&["Senden", "Envoyer", "Absenden", "Submit"]),
            refusal(&["Senden", "Envoyer", "Absenden"]),
            "the refusal names at most three states"
        );
        assert_eq!(checks(&["Nachricht senden", "Add to cart"]), Vec::new());
        assert_eq!(
            checks(&["Buy this piece", "Enquire or Make an Offer"]),
            Vec::new()
        );
        assert_eq!(
            checks(&["Make an inquiry", "Add to enquiry basket"]),
            Vec::new()
        );
        assert_eq!(
            checks(&["Send enquiry", "Enquiry"]),
            refusal(&["Send enquiry", "Enquiry"]),
            "an enquiry form's submit button is no enquiry action"
        );
    }

    /// A schema for the shop's sold-item template applies only to the sold pages and reads
    /// "Sold" on each of them: it tells the pages apart, so it passes the sold-page check.
    #[test]
    fn should_count_the_sold_state_of_a_schema_for_the_sold_template_alone() {
        let sold = |slug: &str| {
            let (page, html) = product_page(slug, "h2", slug);
            (page, html.replace("Available", "Sold"))
        };
        let pages = [
            product_page("chair", "h1", "Chair"),
            sold("table"),
            sold("lamp"),
        ];
        let matrix = live_matrix(&[schema("h1"), schema("h2")], &[], &pages, Duration::ZERO);

        assert_eq!(
            checks_recorded(
                Some(&matrix),
                &review_pages(&pages),
                3,
                CONFIGURATION,
                false
            ),
            Vec::new()
        );
    }

    /// An approval needs a review page that shows a sold or unavailable product, or the author's
    /// record that it found none.
    #[test]
    fn should_refuse_a_candidate_tested_on_no_sold_page_unless_the_author_recorded_none() {
        let pages = [
            page_in_state("chair", "In stock"),
            page_in_state("table", "Add to cart"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        let current = review_pages(&pages);

        assert_eq!(
            checks_recorded(Some(&matrix), &current, 3, CONFIGURATION, false),
            vec![FailedApprovalCheck::NoSoldPageTested {
                states_seen: vec![
                    SeenState {
                        url: "https://shop.example/products/chair".to_owned(),
                        state: "In stock".to_owned(),
                        resolves_to: Some("IN_STOCK"),
                        mentions: None,
                        on_every_page: false,
                    },
                    SeenState {
                        url: "https://shop.example/products/table".to_owned(),
                        state: "Add to cart".to_owned(),
                        resolves_to: Some("AVAILABLE"),
                        mentions: None,
                        on_every_page: false,
                    },
                ],
            }]
        );
        assert_eq!(
            checks_recorded(Some(&matrix), &current, 3, CONFIGURATION, true),
            Vec::new()
        );
    }

    /// The refusal names each state seen with what the normalization makes of it.
    #[test]
    fn should_name_the_states_seen_in_the_no_sold_page_message() {
        let pages = [
            page_in_state("chair", "Send a message to Simon Wharton Antiques"),
            page_in_state("table", "In stock"),
        ];
        let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);
        let current = review_pages(&pages);

        let message = checks_recorded(Some(&matrix), &current, 3, CONFIGURATION, false)
            .iter()
            .map(ToString::to_string)
            .collect::<String>();

        assert!(
            message.contains("'Send a message to Simon Wharton Antiques' → unresolved on https://shop.example/products/chair"),
            "{message}"
        );
        assert!(
            message.contains("'In stock' → IN_STOCK on https://shop.example/products/table"),
            "{message}"
        );
    }

    /// A sold notice written as a sentence counts as a sold page when it mentions the status; a
    /// sentence that names none, or an available label, does not.
    #[test]
    fn should_count_a_state_sentence_that_mentions_a_sold_status() {
        for (state, counts) in [
            (
                "This item has been sold, though you can still email the seller if you wish",
                true,
            ),
            ("Deze kaart is reeds verkocht.", true),
            ("Send a message to Simon Wharton Antiques", false),
            ("In stock", false),
        ] {
            let pages = [page_in_state("chair", state)];
            let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

            let refused = checks_recorded(
                Some(&matrix),
                &review_pages(&pages),
                3,
                CONFIGURATION,
                false,
            );

            assert_eq!(refused.is_empty(), counts, "{state}: {refused:?}");
        }
    }

    /// The labels the normalization resolves to sold or unavailable count, whichever language or
    /// schema.org spelling the shop uses; a cart action or an available label does not.
    #[test]
    fn should_accept_a_page_whose_state_resolves_to_sold_or_unavailable() {
        for state in [
            "Sold",
            "Verkocht",
            "https://schema.org/SoldOut",
            "Out of stock",
        ] {
            let pages = [
                page_in_state("chair", "Available"),
                page_in_state("table", state),
            ];
            let matrix = live_matrix(&[schema("h1")], &[], &pages, Duration::ZERO);

            assert_eq!(
                checks_recorded(
                    Some(&matrix),
                    &review_pages(&pages),
                    3,
                    CONFIGURATION,
                    false
                ),
                Vec::new(),
                "{state}"
            );
        }
    }

    /// A page the candidate's removed-page template captures as removed is a sold page too.
    #[test]
    fn should_accept_a_page_a_removed_page_template_captures() {
        let pages = [product_page("chair", "h1", "Chair"), notice_page("sold")];
        let template = RemovedPageSchema {
            selector: ".notice".into(),
            text: Some("no longer available".to_owned()),
            regex: None,
        };
        let matrix = live_matrix(&[schema("h1")], &[template], &pages, Duration::ZERO);

        assert_eq!(
            checks_recorded(
                Some(&matrix),
                &review_pages(&pages),
                3,
                CONFIGURATION,
                false
            ),
            Vec::new()
        );
    }

    fn pattern(value: &str) -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: value.to_owned(),
            exclude: None,
            matching: UrlPatternMatching::FullUrlSearch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: None,
        }
    }

    fn excluding(value: &str, exclude: &str) -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: value.to_owned(),
            exclude: Some(exclude.to_owned()),
            matching: UrlPatternMatching::FullUrlSearch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: None,
        }
    }

    /// A sample of a shop with product URLs under `/item/` and other pages besides.
    const SAMPLE: [&str; 5] = [
        "https://antique-shop.example/item/oak-chair",
        "https://antique-shop.example/item/brass-lamp/",
        "https://antique-shop.example/item-category/chairs",
        "https://antique-shop.example/shop/",
        "https://antique-shop.example/impressum",
    ];

    /// The checks of `decision` on `sample`, every sample URL fetched without a redirect.
    fn sample_checks(decision: UrlPatternDecision, sample: &[&str]) -> Vec<FailedApprovalCheck> {
        let redirects: Vec<SampleRedirect> = sample
            .iter()
            .filter(|url| Url::parse(url).is_ok())
            .map(|url| fetched(url, url))
            .collect();
        redirect_checks(decision, sample, &redirects)
    }

    /// A sample of a site-builder shop whose only product links are `goto` links (#2986): each
    /// redirects to the category page that shows the product, at the anchor of its block.
    const GOTO_SAMPLE: [&str; 4] = [
        "https://antique-shop.example//app/module/webproduct/goto/m/mffce6a9906fdb201",
        "https://antique-shop.example//app/module/webproduct/goto/m/m0a1b2c3d4e5f6a7b",
        "https://antique-shop.example/vasen/satsuma/",
        "https://antique-shop.example/impressum/",
    ];

    /// biechele's shape: the live pattern takes Wix gallery pages next to the product pages.
    const CAPTURED: [&str; 2] = [
        "https://antique-shop.example/product-page/oak-chair",
        "https://antique-shop.example/product-page/brass-lamp",
    ];

    fn dropped(decision: UrlPatternDecision) -> Option<FailedApprovalCheck> {
        let captured: Vec<String> = CAPTURED.iter().map(|url| (*url).to_owned()).collect();
        captured_product_url_check(
            &UrlPatternReviewCandidate::new(decision, None),
            &captured,
            UrlClassifier::PatternOnly,
        )
    }

    #[test]
    fn should_pass_an_exclusion_that_leaves_every_captured_product_url_a_product() {
        assert_eq!(
            dropped(excluding("/product-page/|/products/", "/products/")),
            None
        );
    }

    #[test]
    fn should_refuse_a_decision_that_drops_a_captured_product_url() {
        let check = dropped(excluding("/product-page/|/products/", "oak"));

        assert_eq!(
            check,
            Some(FailedApprovalCheck::CapturedProductUrlsDropped {
                dropped_total: 1,
                urls: vec![CAPTURED[0].to_owned()],
            })
        );
        assert!(
            check.is_some_and(|check| check.to_string().contains(CAPTURED[0])),
            "the refusal names the URL"
        );
    }

    /// An agent that adds a listing-row rule to a pattern that captured its listing pages as
    /// products would leave those listings published for good; a rule a human added, which the
    /// candidate keeps, and a candidate without one pass.
    #[test]
    fn should_refuse_an_added_listing_row_rule_over_listing_pages_captured_as_products() {
        let captured: Vec<String> = [
            "https://antique-shop.example/product-page/oak-chair",
            "https://antique-shop.example/product-page/oak-chair?aura-row=cc-m-product-1",
        ]
        .map(str::to_owned)
        .to_vec();
        let with_rows = |rows: Option<ListingRows>| {
            UrlPatternReviewCandidate::new(
                UrlPatternDecision::Pattern {
                    value: "/product-page/.+".to_owned(),
                    exclude: None,
                    matching: UrlPatternMatching::PathAndQueryFullMatch,
                    requires_product_markup: false,
                    listing_rows: rows.map(Box::new),
                    product_page_selector: None,
                },
                None,
            )
        };
        let check = |candidate: &UrlPatternReviewCandidate, live: Option<&ListingRows>| {
            captured_listing_page_check(candidate, live, &captured, UrlClassifier::PatternOnly)
        };

        assert_eq!(
            check(&with_rows(Some(jimdo_rows())), None),
            Some(FailedApprovalCheck::CapturedListingPages {
                captured_total: 1,
                urls: vec![captured[0].clone()],
            })
        );
        assert_eq!(
            check(&with_rows(Some(jimdo_rows())), Some(&jimdo_rows())),
            None
        );
        assert_eq!(check(&with_rows(None), None), None);
    }

    #[test]
    fn should_leave_an_undecided_or_no_pattern_candidate_to_its_own_refusals() {
        assert_eq!(dropped(UrlPatternDecision::Undecided), None);
        assert_eq!(dropped(UrlPatternDecision::NoPattern), None);
    }

    fn goto_pattern() -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: "/{1,2}app/module/webproduct/goto/m/[^/?#]+/?".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: None,
        }
    }

    fn fetched(url: &str, final_url: &str) -> SampleRedirect {
        SampleRedirect {
            url: Url::parse(url).expect("sample URL"),
            final_url: Url::parse(final_url).expect("final URL"),
            final_url_stored_as_non_product: false,
            describes_one_product: false,
            rows: None,
            selector_match: None,
        }
    }

    /// A sample of a WooCommerce shop such as labrocanteamienoise.fr, whose products, categories
    /// and pages all live at one root-level slug.
    const ROOT_SLUG_SAMPLE: [&str; 4] = [
        "https://antique-shop.example/huile-sur-toile-signee/",
        "https://antique-shop.example/boite-sac-a-main/",
        "https://antique-shop.example/decoration/",
        "https://antique-shop.example/boutique/",
    ];

    fn root_slug_pattern(requires_product_markup: bool) -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: "/[^/?#]+/?".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup,
            listing_rows: None,
            product_page_selector: None,
        }
    }

    /// Each [`ROOT_SLUG_SAMPLE`] URL fetched without a redirect, the first `products` of them
    /// product pages by their markup.
    fn root_slug_fetches(products: usize) -> Vec<SampleRedirect> {
        ROOT_SLUG_SAMPLE
            .iter()
            .enumerate()
            .map(|(index, url)| SampleRedirect {
                describes_one_product: index < products,
                ..fetched(url, url)
            })
            .collect()
    }

    #[test]
    fn should_pass_a_shape_only_pattern_that_requires_product_markup_the_fetched_pages_show() {
        assert_eq!(
            redirect_checks(
                root_slug_pattern(true),
                &ROOT_SLUG_SAMPLE,
                &root_slug_fetches(2)
            ),
            Vec::new()
        );
    }

    #[test]
    fn should_refuse_the_shape_only_pattern_without_the_requirement() {
        let checks = redirect_checks(
            root_slug_pattern(false),
            &ROOT_SLUG_SAMPLE,
            &root_slug_fetches(2),
        );

        assert!(
            checks.contains(&FailedApprovalCheck::PatternMatchesEverySampleUrl { sample_total: 4 })
                && checks.iter().any(|check| matches!(
                    check,
                    FailedApprovalCheck::PatternTakesProbePaths { .. }
                )),
            "{checks:?}"
        );
    }

    #[test]
    fn should_refuse_a_markup_requirement_no_fetched_page_shows() {
        assert_eq!(
            redirect_checks(
                root_slug_pattern(true),
                &ROOT_SLUG_SAMPLE,
                &root_slug_fetches(0)
            ),
            vec![FailedApprovalCheck::ProductMarkupNotShown { fetched: 4 }]
        );
    }

    /// A root-slug shop's sample in URL order: its routes and categories sort before its products.
    #[test]
    fn should_spread_the_markup_probes_over_the_sample_rather_than_take_its_first_urls() {
        let sample: Vec<String> = [
            "a-propos",
            "actualites",
            "blog",
            "boutique",
            "categorie-art",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain((1..=20).map(|n| format!("commode-louis-{n}")))
        .map(|slug| format!("https://antique-shop.example/{slug}/"))
        .collect();
        let probes = |requires_product_markup| {
            redirect_probe_urls(
                &UrlPatternReviewCandidate::new(root_slug_pattern(requires_product_markup), None),
                "antique-shop.example",
                &sample,
            )
        };

        let routes = |probes: &[Url]| {
            probes
                .iter()
                .filter(|url| !url.path().starts_with("/commode-louis-"))
                .count()
        };
        assert_eq!(routes(&probes(false)), 5, "in sample order");
        let markup_probes = probes(true);
        assert_eq!(markup_probes.len(), MAX_MARKUP_PROBES);
        assert!(
            routes(&markup_probes) < markup_probes.len(),
            "{markup_probes:?}"
        );
    }

    #[test]
    fn should_refuse_a_markup_pattern_that_takes_the_homepage_or_a_query_variant() {
        let decision = UrlPatternDecision::Pattern {
            value: ".".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::FullUrlSearch,
            requires_product_markup: true,
            listing_rows: None,
            product_page_selector: None,
        };

        assert!(
            redirect_checks(decision, &ROOT_SLUG_SAMPLE, &root_slug_fetches(2)).contains(
                &FailedApprovalCheck::PatternTakesProbePaths {
                    paths: MARKUP_PROBE_PATHS.to_vec()
                }
            )
        );
    }

    fn post_selector() -> ProductPageSelector {
        ProductPageSelector::new("body.single-post").expect("valid selector")
    }

    fn root_slug_selector_pattern() -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: "/[^/?#]+/?".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: Some(post_selector()),
        }
    }

    /// [`ROOT_SLUG_SAMPLE`] and its homepage, each fetched without a redirect and read under
    /// [`post_selector`]: the first `products` slugs match it, and the homepage does when
    /// `homepage_matches`.
    fn root_slug_selector_fetches(products: usize, homepage_matches: bool) -> Vec<SampleRedirect> {
        let read = |url: &str, matched| SampleRedirect {
            selector_match: Some(SelectorMatch {
                selector: post_selector(),
                elements: usize::from(matched),
            }),
            ..fetched(url, url)
        };
        ROOT_SLUG_SAMPLE
            .iter()
            .enumerate()
            .map(|(index, url)| read(url, index < products))
            .chain([read(ROOT_SLUG_HOMEPAGE, homepage_matches)])
            .collect()
    }

    const ROOT_SLUG_HOMEPAGE: &str = "https://antique-shop.example/";

    fn root_slug_sample_with_homepage() -> Vec<&'static str> {
        ROOT_SLUG_SAMPLE
            .into_iter()
            .chain([ROOT_SLUG_HOMEPAGE])
            .collect()
    }

    #[test]
    fn should_pass_a_shape_only_pattern_whose_product_page_selector_the_fetched_pages_show() {
        assert_eq!(
            redirect_checks(
                root_slug_selector_pattern(),
                &root_slug_sample_with_homepage(),
                &root_slug_selector_fetches(2, false)
            ),
            Vec::new()
        );
    }

    #[test]
    fn should_refuse_a_product_page_selector_that_matches_the_homepage_or_no_probe_page() {
        let sample = root_slug_sample_with_homepage();

        assert_eq!(
            redirect_checks(
                root_slug_selector_pattern(),
                &sample,
                &root_slug_selector_fetches(2, true)
            ),
            vec![FailedApprovalCheck::ProductPageSelectorMatchesHomepage {
                homepage: ROOT_SLUG_HOMEPAGE.to_owned()
            }]
        );
        assert_eq!(
            redirect_checks(
                root_slug_selector_pattern(),
                &sample,
                &root_slug_selector_fetches(0, false)
            ),
            vec![FailedApprovalCheck::ProductPageSelectorNotShown {
                shown: 0,
                required: 2,
                read: 4,
                probe_urls: 4
            }]
        );
    }

    #[test]
    fn should_refuse_a_product_page_selector_on_a_sample_without_a_homepage() {
        assert_eq!(
            redirect_checks(
                root_slug_selector_pattern(),
                &ROOT_SLUG_SAMPLE,
                &root_slug_selector_fetches(2, false)
            ),
            vec![FailedApprovalCheck::ProductPageSelectorWithoutHomepage]
        );
    }

    #[test]
    fn should_refuse_a_product_page_selector_pattern_that_takes_the_homepage_or_a_query_variant() {
        let decision = UrlPatternDecision::Pattern {
            value: ".".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::FullUrlSearch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: Some(post_selector()),
        };

        assert!(
            redirect_checks(
                decision,
                &root_slug_sample_with_homepage(),
                &root_slug_selector_fetches(2, false)
            )
            .contains(&FailedApprovalCheck::PatternTakesProbePaths {
                paths: MARKUP_PROBE_PATHS.to_vec()
            })
        );
    }

    #[test]
    fn should_probe_the_samples_homepage_besides_the_spread_urls_under_a_product_page_selector() {
        let sample: Vec<String> = (1..=20)
            .map(|n| format!("https://antique-shop.example/commode-louis-{n}/"))
            .chain([ROOT_SLUG_HOMEPAGE.to_owned()])
            .collect();

        let probes = redirect_probe_urls(
            &UrlPatternReviewCandidate::new(root_slug_selector_pattern(), None),
            "antique-shop.example",
            &sample,
        );

        assert_eq!(probes.len(), MAX_MARKUP_PROBES + 1);
        assert_eq!(
            probes.last().map(Url::as_str),
            Some(ROOT_SLUG_HOMEPAGE),
            "{probes:?}"
        );
    }

    /// The console reads a selector on the sample's information pages before its homepage, so a
    /// homepage read means they were tried, and fetches a page the pattern takes once.
    #[test]
    fn should_probe_the_samples_information_pages_before_its_homepage_under_a_product_page_selector()
     {
        let sample: Vec<String> = (1..=3)
            .map(|n| format!("https://antique-shop.example/commode-louis-{n}/"))
            .chain([
                "https://antique-shop.example/mentions-legales/".to_owned(),
                "https://antique-shop.example/category/contact/".to_owned(),
                ROOT_SLUG_HOMEPAGE.to_owned(),
            ])
            .collect();

        let probes = redirect_probe_urls(
            &UrlPatternReviewCandidate::new(root_slug_selector_pattern(), None),
            "antique-shop.example",
            &sample,
        );

        let probes: Vec<&str> = probes.iter().map(Url::as_str).collect();
        assert_eq!(probes.len(), 6, "{probes:?}");
        assert_eq!(
            probes[4..],
            [
                "https://antique-shop.example/category/contact/",
                ROOT_SLUG_HOMEPAGE
            ],
            "{probes:?}"
        );
        assert!(probes[..4].contains(&"https://antique-shop.example/mentions-legales/"));
    }

    fn jimdo_rows() -> crate::spider::classification::listing_rows::ListingRows {
        crate::spider::classification::listing_rows::ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
    }

    /// The root-slug pattern with `rows` as its listing-row rule.
    /// A pattern for two of the [`ROOT_SLUG_SAMPLE`] pages as listing pages, with `rows` as its
    /// listing-row rule.
    fn root_slug_rows(
        rows: Option<crate::spider::classification::listing_rows::ListingRows>,
    ) -> UrlPatternDecision {
        UrlPatternDecision::Pattern {
            value: "/(huile-sur-toile-signee|boite-sac-a-main)/?".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: false,
            listing_rows: rows.map(Box::new),
            product_page_selector: None,
        }
    }

    /// [`root_slug_fetches`] with what `rule` read on each page: two items of its own each.
    fn surveyed_fetches(
        rule: &crate::spider::classification::listing_rows::ListingRows,
    ) -> Vec<SampleRedirect> {
        root_slug_fetches(0)
            .into_iter()
            .enumerate()
            .map(|(index, fetch)| SampleRedirect {
                rows: Some(SurveyedRows {
                    rule: rule.clone(),
                    survey: crate::spider::classification::listing_rows::RowSurvey {
                        rows: 2,
                        keys: vec![
                            format!("cc-m-product-{index}1"),
                            format!("cc-m-product-{index}2"),
                        ],
                        keyed_rows: Some(2),
                        nested: false,
                        largest_row_text_percent: 20,
                        rows_with_text: 2,
                    },
                }),
                ..fetch
            })
            .collect()
    }

    fn root_slug_sample() -> Vec<String> {
        ROOT_SLUG_SAMPLE
            .iter()
            .map(|url| (*url).to_owned())
            .collect()
    }

    #[test]
    fn should_judge_an_agent_s_listing_row_rule_on_what_it_read_on_the_fetched_pages() {
        let decision = || root_slug_rows(Some(jimdo_rows()));

        assert_eq!(
            redirect_checks(decision(), &ROOT_SLUG_SAMPLE, &root_slug_fetches(0)),
            vec![FailedApprovalCheck::ListingRowsNotSurveyed { probe_urls: 2 }],
            "a page fetched without reading the rule shows nothing about it"
        );
        assert_eq!(
            redirect_checks(
                decision(),
                &ROOT_SLUG_SAMPLE,
                &surveyed_fetches(&jimdo_rows())
            ),
            Vec::new()
        );
    }

    #[test]
    fn should_judge_a_new_pattern_that_keeps_the_live_rule_like_any_other() {
        let candidate = UrlPatternReviewCandidate::new(root_slug_rows(Some(jimdo_rows())), None);

        assert_eq!(
            url_pattern_approval_checks(
                &candidate,
                Some(&jimdo_rows()),
                "antique-shop.example",
                &root_slug_sample(),
                &surveyed_fetches(&jimdo_rows()),
                &[]
            ),
            Vec::new()
        );
    }

    /// The items captured under the live rule are named by its keys.
    #[rstest::rstest]
    #[case::dropped(None)]
    #[case::changed(Some(crate::spider::classification::listing_rows::ListingRows {
        row: "div.j-product".to_owned(),
        ..jimdo_rows()
    }))]
    fn should_leave_a_change_of_the_live_listing_row_rule_to_a_human(
        #[case] rows: Option<crate::spider::classification::listing_rows::ListingRows>,
    ) {
        let surveyed = surveyed_fetches(rows.as_ref().unwrap_or(&jimdo_rows()));
        // The candidate says the source has no rule: the guard reads the live one.
        let candidate = UrlPatternReviewCandidate::new(root_slug_rows(rows), None);

        assert_eq!(
            url_pattern_approval_checks(
                &candidate,
                Some(&jimdo_rows()),
                "antique-shop.example",
                &root_slug_sample(),
                &surveyed,
                &[]
            ),
            vec![FailedApprovalCheck::ListingRowsNeedHuman]
        );
    }

    /// A candidate that keeps no live rule changes it: one with another rule, one with no
    /// pattern, and one whose pattern does not compile, which keeps no rule it could be read for.
    #[rstest::rstest]
    #[case::kept(root_slug_rows(Some(jimdo_rows())), false)]
    #[case::changed(root_slug_rows(Some(crate::spider::classification::listing_rows::ListingRows {
        row: "div.j-product".to_owned(),
        ..jimdo_rows()
    })), true)]
    #[case::dropped(root_slug_rows(None), true)]
    #[case::no_pattern(UrlPatternDecision::NoPattern, true)]
    #[case::invalid(UrlPatternDecision::Pattern {
        value: "/(unclosed".to_owned(),
        exclude: None,
        matching: UrlPatternMatching::PathAndQueryFullMatch,
        requires_product_markup: false,
        listing_rows: Some(Box::new(jimdo_rows())),
        product_page_selector: None,
    }, true)]
    #[case::undecided(UrlPatternDecision::Undecided, false)]
    fn should_tell_whether_a_candidate_changes_the_live_listing_row_rule(
        #[case] decision: UrlPatternDecision,
        #[case] changes: bool,
    ) {
        let candidate = UrlPatternReviewCandidate::new(decision, None);

        assert_eq!(
            changes_live_listing_rows(&candidate, Some(&jimdo_rows())),
            changes
        );
        assert!(!changes_live_listing_rows(&candidate, None));
    }

    #[test]
    fn should_still_refuse_a_markup_pattern_that_takes_no_sample_url() {
        let decision = UrlPatternDecision::Pattern {
            value: "/produit/[^/?#]+/?".to_owned(),
            exclude: None,
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: true,
            listing_rows: None,
            product_page_selector: None,
        };

        assert_eq!(
            redirect_checks(decision, &ROOT_SLUG_SAMPLE, &root_slug_fetches(2)),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 4 }]
        );
    }

    fn redirect_checks(
        decision: UrlPatternDecision,
        sample: &[&str],
        redirects: &[SampleRedirect],
    ) -> Vec<FailedApprovalCheck> {
        let sample: Vec<String> = sample.iter().map(|url| (*url).to_owned()).collect();
        url_pattern_approval_checks(
            &UrlPatternReviewCandidate::new(decision, None),
            None,
            "antique-shop.example",
            &sample,
            redirects,
            &[],
        )
    }

    #[test]
    fn should_refuse_a_pattern_whose_urls_redirect_to_a_listing_page_with_a_product_fragment() {
        let redirects = [
            fetched(
                GOTO_SAMPLE[0],
                "https://antique-shop.example/vasen/satsuma/#cc-m-product-12101782174",
            ),
            fetched(
                GOTO_SAMPLE[1],
                "https://antique-shop.example/vasen/imari/#cc-m-product-12101782175",
            ),
        ];

        let checks = redirect_checks(goto_pattern(), &GOTO_SAMPLE, &redirects);

        assert_eq!(
            checks,
            vec![FailedApprovalCheck::SampleUrlsRedirectToNonProductPages {
                fetched: 2,
                redirects: vec![
                    SampleRedirectFinding {
                        url: GOTO_SAMPLE[0].to_owned(),
                        redirect_target:
                            "https://antique-shop.example/vasen/satsuma/#cc-m-product-12101782174"
                                .to_owned(),
                    },
                    SampleRedirectFinding {
                        url: GOTO_SAMPLE[1].to_owned(),
                        redirect_target:
                            "https://antique-shop.example/vasen/imari/#cc-m-product-12101782175"
                                .to_owned(),
                    },
                ],
            }]
        );
        assert!(
            checks[0]
                .to_string()
                .contains("/vasen/satsuma/#cc-m-product-12101782174"),
            "the finding names the redirect targets: {}",
            checks[0]
        );
    }

    #[test]
    fn should_refuse_a_pattern_whose_urls_redirect_to_a_page_stored_as_no_product_url() {
        let stored_non_product = SampleRedirect {
            final_url_stored_as_non_product: true,
            describes_one_product: false,
            ..fetched(
                "https://antique-shop.example/item/oak-chair",
                "https://antique-shop.example/item/sold-out",
            )
        };

        let checks = redirect_checks(pattern("/item/"), &SAMPLE, &[stored_non_product]);

        assert!(
            matches!(
                checks.as_slice(),
                [FailedApprovalCheck::SampleUrlsRedirectToNonProductPages { fetched: 1, redirects }]
                    if redirects[0].redirect_target == "https://antique-shop.example/item/sold-out"
            ),
            "{checks:?}"
        );
    }

    /// A shop that sends a removed product to its category page, product URLs that redirect to
    /// another product URL or only add the trailing slash, and probe URLs the console has not
    /// fetched, show no pattern of links that never reach a product page.
    #[test]
    fn should_pass_product_urls_that_mostly_reach_a_product_page() {
        let redirects = [
            fetched(
                SAMPLE[0],
                "https://antique-shop.example/item-category/chairs",
            ),
            fetched(SAMPLE[1], "https://antique-shop.example/item/brass-lamp"),
            fetched(
                "https://antique-shop.example/item/clock",
                "https://antique-shop.example/item/wall-clock",
            ),
        ];
        let sample = [
            SAMPLE[0],
            SAMPLE[1],
            "https://antique-shop.example/item/clock",
            SAMPLE[2],
        ];

        assert_eq!(
            redirect_checks(pattern("/item/"), &sample, &redirects),
            vec![]
        );
        assert_eq!(
            redirect_checks(goto_pattern(), &GOTO_SAMPLE, &redirects[..1]),
            vec![FailedApprovalCheck::SampleRedirectsNotFetched { probe_urls: 2 }],
            "a recorded fetch of a URL the pattern does not take is no evidence of its URLs"
        );
    }

    /// Where the pattern's URLs lead is unknown until the console fetched one of them, as on a
    /// shop whose crawl delay keeps the fetches queued past the approval request.
    #[test]
    fn should_refuse_a_pattern_none_of_whose_probe_urls_was_fetched() {
        assert_eq!(
            redirect_checks(goto_pattern(), &GOTO_SAMPLE, &[]),
            vec![FailedApprovalCheck::SampleRedirectsNotFetched { probe_urls: 2 }]
        );
        assert_eq!(
            redirect_checks(pattern("/produkt/"), &SAMPLE, &[]),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 5 }],
            "a pattern that takes no sample URL has nothing to fetch"
        );
    }

    /// Under a listing-row rule the stored sample holds the item URLs the scraper stored beside
    /// their listing pages; a probe fetches the listing page each names, once, since an item URL
    /// is served as its row alone and would read as one row covering its page.
    #[test]
    fn should_probe_the_listing_pages_of_item_urls_under_a_listing_row_rule() {
        let sample: Vec<String> = [
            "https://antique-shop.example/store/?aura-row=cc-m-product-1",
            "https://antique-shop.example/store/?aura-row=cc-m-product-2",
            "https://antique-shop.example/store/",
            "https://antique-shop.example/store2/?aura-row=cc-m-product-3",
        ]
        .map(str::to_owned)
        .to_vec();
        let candidate = UrlPatternReviewCandidate::new(
            UrlPatternDecision::Pattern {
                value: "/store2?/".to_owned(),
                exclude: None,
                matching: UrlPatternMatching::PathAndQueryFullMatch,
                requires_product_markup: false,
                listing_rows: Some(Box::new(jimdo_rows())),
                product_page_selector: None,
            },
            None,
        );

        let probes = redirect_probe_urls(&candidate, "antique-shop.example", &sample);

        assert_eq!(
            probes.iter().map(Url::as_str).collect::<Vec<_>>(),
            [
                "https://antique-shop.example/store/",
                "https://antique-shop.example/store2/"
            ]
        );
    }

    #[test]
    fn should_probe_the_first_sample_urls_on_the_crawl_host_the_pattern_takes() {
        let sample: Vec<String> = std::iter::once("https://elsewhere.example/item/0".to_owned())
            .chain((1..=7).map(|index| format!("https://antique-shop.example/item/{index}")))
            .chain(std::iter::once(
                "https://antique-shop.example/shop/".to_owned(),
            ))
            .collect();
        let candidate = UrlPatternReviewCandidate::new(pattern("/item/"), None);

        let probes = redirect_probe_urls(&candidate, "antique-shop.example", &sample);

        assert_eq!(
            probes.iter().map(Url::as_str).collect::<Vec<_>>(),
            (1..=MAX_REDIRECT_PROBES)
                .map(|index| format!("https://antique-shop.example/item/{index}"))
                .collect::<Vec<_>>()
        );
        assert!(
            redirect_probe_urls(
                &UrlPatternReviewCandidate::new(UrlPatternDecision::NoPattern, None),
                "antique-shop.example",
                &sample,
            )
            .is_empty()
        );
    }

    /// A pattern that takes some of the sample's URLs and leaves others passes without a single
    /// sample label: induction is label-blind, and the guard reads none. A trailing slash the
    /// spider stored does not keep the pattern from taking a URL.
    #[test]
    fn should_pass_a_pattern_that_takes_some_but_not_all_sample_urls_without_labels() {
        assert_eq!(sample_checks(pattern("/item/[^/]+$"), &SAMPLE), Vec::new());
    }

    #[test]
    fn should_refuse_an_undecided_url_pattern() {
        assert_eq!(
            sample_checks(UrlPatternDecision::Undecided, &SAMPLE),
            vec![FailedApprovalCheck::CandidateUndecided]
        );
    }

    /// A pattern that takes no sample URL describes no product URL the crawl found, and an empty
    /// sample shows nothing, so it is refused too.
    #[test]
    fn should_refuse_a_pattern_that_takes_no_sample_url() {
        assert_eq!(
            sample_checks(pattern("/produkt/[^/]+$"), &SAMPLE),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 5 }]
        );
        assert_eq!(
            sample_checks(pattern("/item/[^/]+$"), &[]),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 0 }]
        );
    }

    /// A pattern that takes every URL of a sample of two or more tells no product page apart; on
    /// a sample of one URL, taking it is no evidence of that.
    #[test]
    fn should_refuse_a_pattern_that_takes_every_url_of_a_sample_of_at_least_two() {
        assert_eq!(
            sample_checks(pattern("/[a-z]"), &SAMPLE)[0],
            FailedApprovalCheck::PatternMatchesEverySampleUrl { sample_total: 5 }
        );
        assert_eq!(
            sample_checks(pattern("/item/[^/]+$"), &SAMPLE[..1]),
            Vec::new()
        );
    }

    /// The decision applies to the review's crawl host alone, `www.` or not, so a sample URL on
    /// another host, such as another domain of the same shop, neither counts as taken nor makes
    /// the sample larger.
    #[test]
    fn should_count_only_sample_urls_on_the_review_crawl_host() {
        let elsewhere = SAMPLE.map(|url| url.replace("antique-shop.example", "antique-shop.de"));
        let elsewhere: Vec<&str> = elsewhere.iter().map(String::as_str).collect();
        let www_item = "https://www.antique-shop.example/item/pine-table";

        assert_eq!(
            sample_checks(pattern("/item/[^/]+$"), &elsewhere),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 0 }]
        );
        assert_eq!(
            sample_checks(
                pattern("/item/[^/]+$"),
                &[SAMPLE[0], www_item, elsewhere[2], elsewhere[3]]
            ),
            vec![FailedApprovalCheck::PatternMatchesEverySampleUrl { sample_total: 2 }]
        );
    }

    /// A URL the exclusion takes is no URL the decision takes, in either trailing-slash spelling:
    /// an exclusion of every URL the pattern takes leaves it taking none.
    #[test]
    fn should_count_only_urls_the_pattern_takes_and_the_exclusion_does_not() {
        assert_eq!(
            sample_checks(excluding("/item/[^/]+$", "oak-chair|brass-lamp/$"), &SAMPLE),
            vec![FailedApprovalCheck::PatternMatchesNoSampleUrl { sample_total: 5 }]
        );
        assert_eq!(
            sample_checks(excluding("/item|/shop/", "/shop/$"), &SAMPLE),
            Vec::new()
        );
    }

    /// A decision that constrains no more than a URL's shape takes made-up paths, the root among
    /// them, whatever the sample: these pass the sample checks once the sample holds one URL they
    /// leave out. A decision anchored on what product URLs share takes none.
    #[test]
    fn should_refuse_a_pattern_that_takes_made_up_paths() {
        let path_and_query = |value: &str, exclude: Option<&str>| UrlPatternDecision::Pattern {
            value: value.to_owned(),
            exclude: exclude.map(str::to_owned),
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: None,
        };
        let probes = |decision| {
            sample_checks(decision, &SAMPLE)
                .into_iter()
                .filter(|check| matches!(check, FailedApprovalCheck::PatternTakesProbePaths { .. }))
                .collect::<Vec<_>>()
        };

        assert_eq!(
            probes(path_and_query("/.+", None)),
            vec![FailedApprovalCheck::PatternTakesProbePaths {
                paths: PROBE_PATHS[1..].to_vec(),
            }]
        );
        assert_eq!(
            sample_checks(path_and_query(".*", Some("^/$|impressum")), &SAMPLE),
            vec![FailedApprovalCheck::PatternTakesProbePaths {
                paths: PROBE_PATHS[1..].to_vec(),
            }]
        );
        assert_eq!(
            probes(path_and_query("/[^/?#]+/?", None)),
            vec![FailedApprovalCheck::PatternTakesProbePaths {
                paths: vec!["/aurahistoriaprobe", "/aura-historia-probe"],
            }]
        );
        assert_eq!(
            probes(pattern(".")),
            vec![FailedApprovalCheck::PatternTakesProbePaths {
                paths: PROBE_PATHS.to_vec(),
            }]
        );
        for anchored in [
            r"/item/[^/?#]+/?",
            r"/[^/?#]+-a\d+/?",
            r"/us/[^/?#]+/[^/?#]*\d[^/?#]*\.html(?:\?.*)?",
            r"/p\?id=\d+",
        ] {
            assert_eq!(
                probes(path_and_query(anchored, None)),
                Vec::new(),
                "{anchored}"
            );
        }
    }

    /// A decision that constrains no more than a URL's depth takes a made-up path of that depth,
    /// whatever separator or exclusion it adds where no product's slug needs one (modernera.ch's
    /// reviewer asked for the first, #3221), and a three-segment shape is no exception.
    #[test]
    fn should_refuse_a_pattern_of_any_depth_when_it_constrains_only_the_shape() {
        for (value, exclude) in [
            (r"/[^/?#]+/[^/?#]+(?:/[^/?#]+)*", None),
            (r"/[^/?#]+/[^/?#]+/?", Some(r"^/(?:cart|account|search)/")),
            (r"/[^/?#]+/[^/?#]+/[^/?#]+/?", None),
            (r"/[^/?#]*-[^/?#]*/[^/?#]+", None),
            (r"/[^/?#]*-[^/?#]*/?", None),
        ] {
            let decision = UrlPatternDecision::Pattern {
                value: value.to_owned(),
                exclude: exclude.map(str::to_owned),
                matching: UrlPatternMatching::PathAndQueryFullMatch,
                requires_product_markup: false,
                listing_rows: None,
                product_page_selector: None,
            };
            assert!(
                sample_checks(decision, &SAMPLE)
                    .iter()
                    .any(|check| matches!(
                        check,
                        FailedApprovalCheck::PatternTakesProbePaths { .. }
                    )),
                "{value}"
            );
        }
    }

    /// A shop whose product URLs are `/<category>/<slug>` with digit-free categories, such as
    /// modernera.ch and zeitflair.de (#3221), shows its products by a slug of several words: a
    /// decision that takes any category but requires such a slug takes no made-up path, so it
    /// takes a category the shop adds later without listing today's.
    #[test]
    fn should_pass_a_pattern_that_generalises_the_category_when_the_slug_needs_a_separator() {
        const ZEITFLAIR: [&str; 6] = [
            "https://antique-shop.example/",
            "https://antique-shop.example/impressum/",
            "https://antique-shop.example/en/cookie-directive-eu/",
            "https://antique-shop.example/category/alle-objekte/",
            "https://antique-shop.example/stuehle-sessel/bauhaus-stahlrohr-hocker/",
            "https://antique-shop.example/en/nachttische/two-bauhaus-bedside-tables-from-kovona/",
        ];
        let decision = UrlPatternDecision::Pattern {
            value: r"(?:/en)?/[^/?#]+/[^/?#]*-[^/?#]*/".to_owned(),
            exclude: Some(r"^/(?:en/)?category/|^/en/[^/?#]+/$".to_owned()),
            matching: UrlPatternMatching::PathAndQueryFullMatch,
            requires_product_markup: false,
            listing_rows: None,
            product_page_selector: None,
        };

        assert_eq!(sample_checks(decision, &ZEITFLAIR), Vec::new());
    }

    /// Nothing in a review shows that a shop has no product URLs, so an agent never approves
    /// `NO_PATTERN`, whatever the sample.
    #[test]
    fn should_refuse_no_pattern_as_a_human_decision() {
        assert_eq!(
            sample_checks(UrlPatternDecision::NoPattern, &SAMPLE),
            vec![FailedApprovalCheck::NoPatternNeedsHuman]
        );
    }

    /// The refusal names each failed check by a machine-readable code next to what it lists.
    #[test]
    fn should_name_each_failed_check_by_its_code() {
        let page = GuardedPage {
            review_page_id: CrawlerReviewPageId::new(),
            url: "https://antiques.example/products/chair".to_owned(),
        };

        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::PagesNotCovered {
                pages: vec![page.clone()],
            })
            .ok(),
            Some(serde_json::json!({
                "check": "PAGES_NOT_COVERED",
                "pages": [{ "review_page_id": page.review_page_id, "url": page.url }],
            }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::NoSoldPageTested {
                states_seen: vec![SeenState {
                    url: "https://antiques.example/products/chair".to_owned(),
                    state: "Sold".to_owned(),
                    resolves_to: None,
                    mentions: Some("SOLD_OUT"),
                    on_every_page: false,
                }],
            })
            .ok(),
            Some(serde_json::json!({
                "check": "NO_SOLD_PAGE_TESTED",
                "states_seen": [{
                    "url": "https://antiques.example/products/chair",
                    "state": "Sold",
                    "resolves_to": null,
                    "mentions": "SOLD_OUT",
                }],
            }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::LiveMatrixMissing).ok(),
            Some(serde_json::json!({ "check": "LIVE_MATRIX_MISSING" }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::ApproverIsAuthor).ok(),
            Some(serde_json::json!({ "check": "APPROVER_IS_AUTHOR" }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::PatternMatchesNoSampleUrl {
                sample_total: 20,
            })
            .ok(),
            Some(serde_json::json!({
                "check": "PATTERN_MATCHES_NO_SAMPLE_URL",
                "sample_total": 20,
            }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::PatternMatchesEverySampleUrl {
                sample_total: 20,
            })
            .ok(),
            Some(serde_json::json!({
                "check": "PATTERN_MATCHES_EVERY_SAMPLE_URL",
                "sample_total": 20,
            }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::PatternTakesProbePaths { paths: vec!["/"] })
                .ok(),
            Some(serde_json::json!({
                "check": "PATTERN_TAKES_PROBE_PATHS",
                "paths": ["/"],
            }))
        );
        assert_eq!(
            serde_json::to_value(FailedApprovalCheck::NoPatternNeedsHuman).ok(),
            Some(serde_json::json!({ "check": "NO_PATTERN_NEEDS_HUMAN" }))
        );
    }
}
