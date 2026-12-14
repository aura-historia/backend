//! The tools both agents have: reading the queue, a review and a page, refreshing a review's live
//! matrix, and the needs-repair verdict.

use super::{
    Artifact, Effect, ToolContext, ToolDefinition, ToolSchemaError, candidate_of, live_url_pattern,
    review_detail, review_path, review_source_crawl_host, review_source_url, review_source_urls,
    settled,
};
use crate::review::model::PendingReviewPage;
use crate::review::page_projection::PageView;
use crate::review_mcp::errors::ToolError;
use crate::review_mcp::views::{
    MAX_PENDING_REVIEWS, MatrixAnswer, MatrixView, PageProjectionView, PendingReviews, ReviewView,
    SelectorProbeView, VerdictTaken, relative_url,
};
use crate::review_mcp::wire;
use crate::review_mcp::wire::LiveUrlPattern;
use crate::spider::classification::listing_rows::ListingRows;
use crate::spider::classification::product_url_pattern::UrlPatternMatching;
use crate::{CrawlerReviewId, CrawlerReviewPageId};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most `inspect_page` calls one `review-mcp` process, one agent process, answers with a page,
/// in either view and offset reads included: every page an agent reads stays in its context, so it
/// chooses the pages it reads. A call that answers an error holds no page and is not counted.
pub(super) const MAX_INSPECTIONS_PER_PROCESS: usize = 12;

/// The most `probe_selectors` calls one process answers: each fetches up to four pages of the
/// shop, so the cap bounds an agent's requests to the shop as the inspection cap does.
pub(super) const MAX_PROBES_PER_PROCESS: usize = 12;

/// The calls of one live-fetching tool a process has made, at most its limit.
#[derive(Debug)]
pub(super) struct CallBudget {
    made: AtomicUsize,
    limit: usize,
    exhausted: fn(usize) -> ToolError,
}

impl CallBudget {
    /// The `inspect_page` budget, at most [`MAX_INSPECTIONS_PER_PROCESS`] calls.
    pub(super) fn inspections() -> Self {
        Self {
            made: AtomicUsize::new(0),
            limit: MAX_INSPECTIONS_PER_PROCESS,
            exhausted: ToolError::InspectLimitReached,
        }
    }

    /// The `probe_selectors` budget, at most [`MAX_PROBES_PER_PROCESS`] calls.
    pub(super) fn probes() -> Self {
        Self {
            made: AtomicUsize::new(0),
            limit: MAX_PROBES_PER_PROCESS,
            exhausted: ToolError::ProbeLimitReached,
        }
    }

    /// Takes one call of the budget, or refuses when the process made them all.
    pub(super) fn take(&self) -> Result<(), ToolError> {
        self.made
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |made| {
                (made < self.limit).then_some(made + 1)
            })
            .map(|_| ())
            .map_err(|_| (self.exhausted)(self.limit))
    }

    /// Gives back a call taken with [`Self::take`] that answered no page.
    pub(super) fn refund(&self) {
        // `take` counted the call, so the count is above zero.
        self.made.fetch_sub(1, Ordering::SeqCst);
    }
}

const LIST_PENDING_REVIEWS: &str = "List the reviews you can work in the crawler's review console: the pending reviews of crawl-enabled ListingSources that do not wait for a human, oldest first, at most 50 per answer. Each entry gives the review_id the other tools take, the artifact type (PRODUCT_SCHEMA: the CSS schemas that extract products from a shop's product pages; URL_PATTERN: the regex that tells one ListingSource's product URLs apart), why the crawler opened it, its candidate_version, the needs-repair note it waits on, if any, and agent_rounds (the agents' needs-repair verdicts on it since a human last changed or judged it). total_pending counts all of them, on every page together. When more is true, or truncations names the reviews list, call the tool again with after set to the review_id of the last review listed to read on; an after that names no review answers NOT_FOUND, so start again without it. waiting_for_human counts the pending reviews that wait for a human, which are not listed: the agents' back-and-forth on them reached the cap or an agent handed them over, and every change, verdict and page fetch of yours on such a review (refresh_matrix, evaluate_candidate and inspect_page among them) is refused with HUMAN_REQUIRED until a human changes or judges it, so leave them. Start here, then read the review you work on with get_review. Reads only.";

const GET_REVIEW: &str = "Read one review: its status, its candidate (the product CSS schemas and removed-page templates, or the URL-pattern decision with its sample labels), candidate_version, the review pages a product-schema candidate is evaluated on, source_product_urls (a product-schema review only: up to 40 product URLs of the ListingSource that are not review pages, each with last_scraped, last_error_kind, captured_identity, the identity its listing was captured under, and page_identity when its page last showed another; those that scraped without an error first, most recent first; they are there for picking live, sold, price-on-application or photo-less pages to test with evaluate_candidate or to add with add_review_page, and for checking that the candidate derives the captured identities), live_identity_rules (the source_listing_id rule of each live product schema, the rules the listings were captured under), the URL sample of a URL-pattern review with how the candidate classifies each URL (candidate_pattern_match and candidate_class; the sample holds up to 1,000 of the ListingSource's URLs: at least 200 when the review opens unless the crawl completed with fewer, and, refreshed at most once a minute, ones it stored while the review waits; each URL is listed as its path and ?query without scheme and host, the string a pattern is matched against, and the sample in a fixed pseudorandom order by a hash of the URL, so the first page is a shuffle of the whole sample rather than the crawl's first URLs; the agents see only the sample's first 200 URLs in that order, the seed a pattern is induced from, and never the rest, which the approval guard still checks a pattern against; sample_urls_total is the whole sample and sample_urls_next_offset, when not null (only when a seed of long URLs passes the answer's byte bound), is the sample_offset that reads the rest of the seed; the sample can grow while the review waits, and a URL it gains can enter the seed; an answer with a sample_offset above 0 carries only that page of the sample with the review's status and candidate_version, not the candidate, pages, source URLs, matrix and events the first answer gave, which stay valid while candidate_version is the same, so read the review again without sample_offset when it changed), on a URL-pattern review sitemap_sections when a crawl recorded them (each sitemap file the latest crawl that waited on the review read, with pages, how many pages it listed that no earlier file listed, and examples, the first 10 of them, as path and ?query; evidence of how the shop groups its pages, such as a product sitemap whose examples show the product URL shape, which neither the crawler nor the approval guard reads), the schema matrix the console stored for the current candidate with not_evaluated_pages (null after any candidate change; refresh_matrix evaluates a new one), the latest 10 events of the review's trail with their actors and notes cut to 400 characters (the needs-repair request you repair comes whole as repair_request), agent_rounds (as list_pending_reviews names them) and human_required (leave a review with human_required true to a human). Each edit and approval names the candidate_version it is based on; the tools that change the candidate answer the new one, so name that and read the review again only when a call is refused with CONFLICT, which carries the current candidate_version. Changes nothing; on a URL-pattern review it fetches up to five sample URLs the pattern takes, at most about daily each, to see where they redirect.";

const INSPECT_PAGE: &str = "Fetch one page live and read its outline: one element per line in CSS notation, indented one space per level, with its text after ` | `, as in `span.price[itemprop='price'] | £120`; scripts, styles, navigation, header and footer are left out, long texts shortened. A line `… N more li.option with the same structure` counts siblings like the ones shown above it; siblings whose text holds a digit are always shown. Write selectors only from elements the outline shows. Two notations are not page content, so never put them in a selector: a srcset or data-srcset shows only its widest candidate followed by (+N more srcset candidates), so match it with a contains selector such as img[srcset*='/files/vase']; a data: URI shows only its media type, as in data:image/svg+xml,…, so select that element by its other attributes. Give review_id and either review_page_id (a page of the review) or url (an http(s) URL on the crawl host of the review's ListingSource, otherwise URL_OUTSIDE_REVIEW_SOURCE before anything is fetched). describes_one_product says whether the page's JSON-LD or microdata describes exactly one schema.org Product as the page's own: the page declares no CollectionPage or SearchResultsPage, and the product's url, or else its absolute @id, when it gives one, names no other page of the shop than the page's own addresses (fetched URL, canonicals, hreflang alternates, og:url): a hint for labelling, never proof. It reads false for a page that declares a CollectionPage or SearchResultsPage, and for a page whose one Product gives a url, or else an absolute @id, naming another page than the fetched URL, its canonical, hreflang alternates and og:url, as a category's card of its one item does; a category whose card gives neither a url nor an absolute @id still reads true. json_ld_product_ids holds the productID and sku of the page's top-level JSON-LD Product, the values a json_ld_product rule reads; look at them, and at hidden inputs and data attributes, before leaving source_listing_id null. view MARKDOWN answers the page's readable content instead, a fraction of the outline's size: headings as #, paragraphs, list items, table rows as | a | b |, the text of links and buttons, image alt text as ![alt], whole texts and no tags, attributes or URLs; elements the page hides are left out. Use it to read content: to find sold or live pages, to check whether a page shows a price or a description, to decide whether a page is no product page (mark_page_not_product), or, as reviewer, to confirm an extracted value. view FIELDS answers, per schema field (title, price, state, source_listing_id, description, images), up to five elements of the page's own content that could hold its value, each in CSS notation with its value, under `state markers` the text-less elements whose class or image file names a sold or unavailable status, such as `div.wert.verkauft`, for a label_when_present state, an image container with its image count, and the page's JSON-LD values with the json_ld_offer or json_ld_product rule that reads each, a few thousand characters: write a schema from it, and read the OUTLINE only for an element it does not show. The json_ld description and image count are references a visible rule must reach, never rules: shops shorten that description and list one image of a gallery there. Write selectors only from the views OUTLINE and FIELDS, never from MARKDOWN. Either view counts as inspecting the page, for record_no_sold_page too. One agent process gets at most 12 inspect_page calls that answer a page, in either view and offset reads included; a call that answers an error, such as RATE_LIMITED, a BOT_CHALLENGE or URL_OUTSIDE_REVIEW_SOURCE, is not counted; later calls answer INSPECT_LIMIT_REACHED without fetching, so choose the pages you read and work with what you have read. An answer holds at most 24,000 characters of the view: projection_truncated and a marker line show where it stops, and offset with the same view reads on, fetching the page again. On a URL-pattern review, read a page only to write or check a listing-row rule: a listing page the sample's URLs show whose items have no page of their own (see update_candidate); the pattern itself you find in the sample's URLs. Every answer stays in your context, so read on only when the part you need is not shown yet, and prefer probe_selectors, refresh_matrix or evaluate_candidate to check what a selector extracts. The fetch is paced at the shop's crawl delay. Refused with CONFLICT and reason HUMAN_REQUIRED on a review with human_required true; RATE_LIMITED with reason LIVE_JOBS_BUSY means retry after retry_after_secs; CONSOLE_FAILED with status 502 and reason BOT_CHALLENGE means the shop did not serve the page, which says nothing about the candidate: retry later. Reads only.";

const PROBE_SELECTORS: &str = "Fetch up to 4 pages live and answer, for each of up to 8 CSS selectors, only what it matches on each page: matches (elements with a value), empty (matched elements without visible text, still matches: such as a status marker whose word CSS draws, which a label_when_present rule reads), the first 3 values, each cut to 300 characters, and error for a selector that does not parse. Give review_id, pages (each either review_page_id, a page of the review, or url, an http(s) URL on the crawl host of the review's ListingSource, otherwise URL_OUTSIDE_REVIEW_SOURCE before anything is fetched) and selectors (each a selector, with attribute to read that attribute, or the element's text where the element has none; without attribute the text). A value is what a rule on that selector extracts at runtime, every matched element in document order, so the first values show whether the selector names the product's own element and not a related item's. Use it instead of reading another outline: read one page's outline with inspect_page, write the selectors from it, and probe them on the other pages; or check a doubtful value, or find which of a few candidate selectors holds a sold label or an ID on a sold page; on a URL-pattern review, try a listing-row rule's row selector and its key (the attribute, or a selector inside the row) on the listing pages before you stage it. A selector you write must still come from markup you have seen, in an outline or a probe answer. A probed page counts as inspected, for record_no_sold_page too. A page the probe could not fetch has error and reason instead of results: BOT_CHALLENGE (retry later) or TIMEOUT (the shop's pacing used up the probe's time: probe fewer pages at once). One agent process gets at most 12 probe_selectors calls; a call that answers an error is not counted; later calls answer PROBE_LIMIT_REACHED without fetching. Refused with CONFLICT and reason HUMAN_REQUIRED on a review with human_required true; RATE_LIMITED with reason LIVE_JOBS_BUSY means retry after retry_after_secs. Reads only.";

const REFRESH_MATRIX: &str = "Evaluate a product-schema review's current candidate live: the console fetches every review page at the shop's crawl delay, evaluates on them what approving the candidate would make live, stores this matrix for the review and returns it. Per schema and page: applies (the schema extracts a plausible product from the page), the extracted values (state_availability is what the normalization resolves the extracted state to, the only thing that counts for availability at runtime and for the sold-page check, null when it resolves to nothing), how each field's selectors matched (every field is optional and may miss on some pages, but a rule that matches nothing on any page is wrong; a title rule whose selectors find no element fails the page, and a schema applies only where it extracts a state, a price or a description), the plausibility findings (an `images` value that repeats blocks no approval: the crawler stores each image URL once, and a gallery may list its featured image twice), notices that block no approval (a price in another currency than the fallback currency), and which pages the removed-page templates match. not_evaluated_pages lists review pages the matrix did not evaluate. An approval of product schemas rests on the stored matrix of the candidate version it approves, fetched recently, so refresh after the last change. The tool waits while the console fetches, minutes for a slow shop, and answers STILL_RUNNING after 15 minutes; call it again to keep waiting. Only this tool fetches the pages: get_review shows the stored matrix and fetches nothing. A refresh is one of the console's live jobs, its matrix refreshes, candidate evaluations and page projections of all reviews together, of which it runs only a few at once: RATE_LIMITED with reason LIVE_JOBS_BUSY means retry after retry_after_secs. On a review with human_required true it is refused with CONFLICT and reason HUMAN_REQUIRED, also when the review comes to wait for a human while the pages are fetched. NOT_FOUND with reason NO_MATRIX means the matrix was dropped after it was stored, because the candidate or the review pages changed: read the review and call refresh_matrix again. A URL-pattern review has no matrix (INVALID_REQUEST). When the shop answers a page with a bot challenge instead of the page, the call fails with CONSOLE_FAILED, status 502 and reason BOT_CHALLENGE, and its error names the page: the page was not served, so it says nothing about the candidate; retry later and leave the candidate as it is. Changes no candidate.";

const CHECK_APPROVAL: &str = "Run the console's approval guard on a review's current candidate without approving it: failed_checks lists every check an agent approval would fail now, by its code (such as PATTERN_MATCHES_NO_SAMPLE_URL, PATTERN_MATCHES_EVERY_SAMPLE_URL, PATTERN_TAKES_PROBE_PATHS, SAMPLE_URLS_REDIRECT_TO_NON_PRODUCT_PAGES, SAMPLE_REDIRECTS_NOT_FETCHED, PRODUCT_MARKUP_NOT_SHOWN, LISTING_ROWS_TOO_FEW, LISTING_ROW_KEYS_REPEATED, NO_PATTERN_NEEDS_HUMAN or LISTING_ROWS_NEED_HUMAN on a URL-pattern review, PAGES_NOT_COVERED, CONTENT_RULE_MISSING, NO_SOLD_PAGE_TESTED, SOLD_STATE_ON_EVERY_PAGE or STATE_NAMES_NO_AVAILABILITY on a product-schema review) with what it names, the same answer an approval would get; an empty list means the guard would pass. A product-schema review is judged on its stored matrix, so refresh_matrix first: LIVE_MATRIX_MISSING, LIVE_MATRIX_OUTDATED and LIVE_MATRIX_EXPIRED say that the matrix is absent, for another candidate or too old, and are the only checks then worth reading. The four-eyes rule and the hourly cap of agent approvals are not part of the answer. Reads only; fetches nothing from the shop.";

const CHECK_URL_PATTERN: &str = "Run the console's approval guard on a URL pattern you only propose for a URL_PATTERN review, without staging it, so you know before you stage or ask for it whether an agent could approve it. Give review_id, value (a regex matched by full match against a URL's path and ?query, as update_candidate takes it) and, optionally, exclude (a regex searched anywhere in them) and requires_product_markup, as update_candidate takes it and, left out, keeps it. failed_checks lists every check an agent approval of that pattern would fail on the review's whole stored sample, as check_approval names them (such as PATTERN_TAKES_PROBE_PATHS for a pattern that constrains no more than a URL's shape, which a slug that must hold a separator or a digit avoids, PATTERN_MATCHES_EVERY_SAMPLE_URL or CAPTURED_PRODUCT_URLS_DROPPED); empty means it would pass them. Where the pattern's URLs redirect, and whether their pages describe one product, is checked only once it is staged: check_approval reads it then. sample_total counts the sample URLs on the shop's crawl host, taken_total those the pattern takes, and changed lists, as path and ?query, up to 50 of the changed_total sample URLs the pattern decides otherwise than the review's candidate, each with taken true when the pattern takes it and the candidate does not. listing_rows proposes a listing-row rule as update_candidate's pattern gives it; left out, the check judges the ListingSource's live rule, as update_candidate keeps it. Whether a rule reads the listing pages' rows is checked only once it is staged. Changes nothing and fetches nothing from the shop.";

const MARK_NEEDS_REPAIR: &str = "Give the review the needs-repair verdict: it stays pending, and your notes become its repair request, which tells the author agent or a human what to fix. Use it when the candidate is wrong but can be fixed. notes are required and must be concrete: name the page URL, the schema index or field, and what is wrong with it. Each needs-repair verdict of an agent is one round of the agents' back-and-forth on the review: the verdict that reaches the cap is taken, and from then on the review waits for a human (human_required true), so this and every other change or verdict of yours on it is refused with CONFLICT and reason HUMAN_REQUIRED. The reviewer agent gives one verdict per candidate: once it asked for a repair, its further verdict waits for a change of the author or a human and until then is refused with CONFLICT and reason REVIEWER_ALREADY_JUDGED. Changes no candidate; refused for a review that is no longer pending.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListArguments {
    /// The review_id of the last review a previous answer listed, to list the reviews after it.
    /// Leave it out to start with the oldest.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    after: Option<CrawlerReviewId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    pub(super) review_id: CrawlerReviewId,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GetReviewArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    review_id: CrawlerReviewId,
    /// The position in the URL sample of a URL-pattern review to start the sample page at: 0 for
    /// the first page, which carries the whole review, then the `sample_urls_next_offset` of the
    /// answer before, which carries only that page of the sample.
    #[serde(default)]
    sample_offset: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct InspectPageArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    review_id: CrawlerReviewId,
    /// A page of the review, as get_review names it. Give this or `url`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    review_page_id: Option<CrawlerReviewPageId>,
    /// An http(s) URL on the crawl host of the review's ListingSource. Give this or `review_page_id`.
    #[serde(default)]
    url: Option<String>,
    /// The character of the projection to start at, to read on where a truncated answer stopped,
    /// in the same view.
    #[serde(default)]
    offset: usize,
    /// `OUTLINE` (the default): the elements in CSS notation, to write selectors from;
    /// `MARKDOWN`: the readable content only, to read what the page shows; `FIELDS`: per schema
    /// field the elements that could hold its value, a fraction of the outline.
    #[serde(default)]
    view: PageView,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProbeSelectorsArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    review_id: CrawlerReviewId,
    /// The pages to probe, 1 to 4.
    pages: Vec<ProbedPageArgument>,
    /// The selectors to apply to each page, 1 to 8.
    selectors: Vec<ProbedSelectorArgument>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProbedPageArgument {
    /// A page of the review, as get_review names it. Give this or `url`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    review_page_id: Option<CrawlerReviewPageId>,
    /// An http(s) URL on the crawl host of the review's ListingSource. Give this or
    /// `review_page_id`.
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProbedSelectorArgument {
    /// A CSS selector, such as `span.price` or `input[name=product-id]`.
    selector: String,
    /// The attribute to read, such as `value` or `content`; the element's text where it has none.
    /// Leave it out to read the text.
    #[serde(default)]
    attribute: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckUrlPatternArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    review_id: CrawlerReviewId,
    /// The proposed regex, matched by full match against a URL's path and ?query.
    value: String,
    /// The proposed exclusion, searched anywhere in the path and ?query; left out, none.
    #[serde(default)]
    exclude: Option<String>,
    /// Whether the proposal requires product markup, as update_candidate's pattern says it;
    /// left out, as the ListingSource's live pattern has it, as update_candidate keeps it.
    #[serde(default)]
    requires_product_markup: Option<bool>,
    /// The proposed listing-row rule, as update_candidate's pattern gives it; left out, the
    /// ListingSource's live rule, as update_candidate keeps it.
    #[serde(default)]
    listing_rows: Option<ListingRows>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NotesArguments {
    /// The review's id, such as `cr_01...`, as list_pending_reviews names it.
    #[schemars(with = "String")]
    review_id: CrawlerReviewId,
    /// What is wrong and where: the page URL, the schema index or field, and why.
    notes: String,
}

pub(super) fn tools() -> Result<Vec<ToolDefinition>, ToolSchemaError> {
    Ok(vec![
        ToolDefinition::new(
            "list_pending_reviews",
            LIST_PENDING_REVIEWS,
            Effect::Reads,
            list_pending_reviews,
        )?,
        ToolDefinition::new("get_review", GET_REVIEW, Effect::Reads, get_review)?,
        ToolDefinition::new("inspect_page", INSPECT_PAGE, Effect::Reads, inspect_page)?,
        ToolDefinition::new(
            "probe_selectors",
            PROBE_SELECTORS,
            Effect::Reads,
            probe_selectors,
        )?,
        ToolDefinition::new(
            "refresh_matrix",
            REFRESH_MATRIX,
            Effect::ChangesIdempotently,
            refresh_matrix,
        )?
        .only_for(Artifact::ProductSchema),
        ToolDefinition::new(
            "check_approval",
            CHECK_APPROVAL,
            Effect::Reads,
            check_approval,
        )?,
        ToolDefinition::new(
            "check_url_pattern",
            CHECK_URL_PATTERN,
            Effect::Reads,
            check_url_pattern,
        )?
        .only_for(Artifact::UrlPattern),
        ToolDefinition::new(
            "mark_needs_repair",
            MARK_NEEDS_REPAIR,
            Effect::Changes,
            mark_needs_repair,
        )?,
    ])
}

async fn list_pending_reviews(
    arguments: ListArguments,
    context: Arc<ToolContext>,
) -> Result<PendingReviews, ToolError> {
    let mut path = format!("/api/pending-reviews?human_required=false&limit={MAX_PENDING_REVIEWS}");
    if let Some(after) = arguments.after {
        path.push_str(&format!("&after={after}"));
    }
    let page: PendingReviewPage = context.console.get(&path).await?.decode()?;
    Ok(PendingReviews::of(page))
}

async fn get_review(
    arguments: GetReviewArguments,
    context: Arc<ToolContext>,
) -> Result<ReviewView, ToolError> {
    let detail = review_detail(&context, arguments.review_id).await?;
    let candidate = candidate_of(&detail)?;
    Ok(ReviewView::of(detail, candidate, arguments.sample_offset))
}

async fn inspect_page(
    arguments: InspectPageArguments,
    context: Arc<ToolContext>,
) -> Result<PageProjectionView, ToolError> {
    if arguments.review_page_id.is_some() == arguments.url.is_some() {
        return Err(ToolError::InvalidArguments(
            "give either review_page_id or url".to_owned(),
        ));
    }
    // Taken before anything reaches the console, the crawl host's lookup included, so calls in
    // flight never pass the budget; one that answers no page gives it back.
    context.inspections.take()?;
    let projection = page_projection(arguments, &context).await;
    if projection.is_err() {
        context.inspections.refund();
    }
    projection
}

/// Asks the console for the projection `arguments` name.
async fn page_projection(
    arguments: InspectPageArguments,
    context: &ToolContext,
) -> Result<PageProjectionView, ToolError> {
    let review_id = arguments.review_id;
    let query = match (arguments.review_page_id, arguments.url) {
        (Some(page_id), None) => format!("page={page_id}"),
        (None, Some(url)) => {
            let crawl_host = review_source_crawl_host(context, review_id).await?;
            let url = review_source_url(&url, crawl_host.as_deref())?;
            format!("url={}", encoded(url.as_str()))
        }
        _ => {
            return Err(ToolError::InvalidArguments(
                "give either review_page_id or url".to_owned(),
            ));
        }
    };
    let projection: wire::PageProjection = context
        .console
        .get(&review_path(
            review_id,
            &format!(
                "/page-projection?{query}&view={}",
                arguments.view.query_name()
            ),
        ))
        .await?
        .decode()?;
    Ok(PageProjectionView::of(projection, arguments.offset))
}

async fn probe_selectors(
    arguments: ProbeSelectorsArguments,
    context: Arc<ToolContext>,
) -> Result<SelectorProbeView, ToolError> {
    // Taken before anything reaches the console, as an inspection's; one that answers no probe
    // gives it back.
    context.probes.take()?;
    let probe = selector_probe(arguments, &context).await;
    if probe.is_err() {
        context.probes.refund();
    }
    probe
}

/// Checks the probed URLs against the review's ListingSource and asks the console for the probe.
async fn selector_probe(
    arguments: ProbeSelectorsArguments,
    context: &ToolContext,
) -> Result<SelectorProbeView, ToolError> {
    let review_id = arguments.review_id;
    let raw_urls: Vec<&str> = arguments
        .pages
        .iter()
        .filter_map(|page| page.url.as_deref())
        .collect();
    let mut urls = review_source_urls(context, review_id, &raw_urls)
        .await?
        .into_iter();
    let mut pages = Vec::with_capacity(arguments.pages.len());
    for page in &arguments.pages {
        pages.push(match (page.review_page_id, &page.url) {
            (Some(page_id), None) => json!({ "page": page_id }),
            (None, Some(_)) => json!({ "url": urls.next().map(|url| url.to_string()) }),
            _ => {
                return Err(ToolError::InvalidArguments(
                    "give each page either review_page_id or url".to_owned(),
                ));
            }
        });
    }
    let selectors: Vec<serde_json::Value> = arguments
        .selectors
        .iter()
        .map(|probe| json!({ "selector": probe.selector, "attribute": probe.attribute }))
        .collect();
    Ok(context
        .console
        .post(
            &review_path(review_id, "/selector-probe"),
            &json!({ "pages": pages, "selectors": selectors }),
        )
        .await?
        .decode()?)
}

/// The approval guard's dry run of a review's current candidate.
#[derive(Debug, serde::Serialize, Deserialize, JsonSchema)]
pub(super) struct ApprovalChecks {
    /// Every check an agent approval would fail now, each with its `check` code and what it names;
    /// empty when the guard would pass.
    failed_checks: Option<Vec<serde_json::Value>>,
}

async fn check_approval(
    arguments: ReviewArguments,
    context: Arc<ToolContext>,
) -> Result<ApprovalChecks, ToolError> {
    approval_checks(&context, arguments.review_id).await
}

/// The approval guard's dry run of the review's current candidate on its stored matrix.
pub(super) async fn approval_checks(
    context: &ToolContext,
    review_id: CrawlerReviewId,
) -> Result<ApprovalChecks, ToolError> {
    Ok(context
        .console
        .get(&review_path(review_id, "/approval-checks"))
        .await?
        .decode()?)
}

/// The approval guard's dry run of a proposed URL pattern, as the console answers it.
#[derive(Debug, serde::Serialize, Deserialize, JsonSchema)]
pub(super) struct UrlPatternCheck {
    /// Every check an agent approval of the pattern would fail, each with its `check` code and
    /// what it names; empty when it would pass them.
    failed_checks: Vec<serde_json::Value>,
    sample_total: usize,
    taken_total: usize,
    changed_total: usize,
    changed: Vec<ChangedSampleUrl>,
}

#[derive(Debug, serde::Serialize, Deserialize, JsonSchema)]
pub(super) struct ChangedSampleUrl {
    /// The sample URL as path and ?query when it is on the shop's crawl host.
    url: String,
    /// Whether the proposed pattern takes it; the candidate does the opposite.
    taken: bool,
}

/// The decision check_url_pattern proposes: `arguments`' pattern, with their product-markup flag
/// and listing-row rule or, each left out, those of `live`, the ListingSource's live pattern, as
/// update_candidate stages it.
fn proposed_decision(
    arguments: &CheckUrlPatternArguments,
    live: Option<&LiveUrlPattern>,
) -> serde_json::Value {
    let mut decision = json!({
        "type": "PATTERN",
        "value": arguments.value,
        "matching": UrlPatternMatching::PathAndQueryFullMatch,
        "requires_product_markup": arguments
            .requires_product_markup
            .unwrap_or(live.is_some_and(|live| live.requires_product_markup)),
    });
    if let Some(exclude) = &arguments.exclude {
        decision["exclude"] = json!(exclude);
    }
    if let Some(listing_rows) = arguments
        .listing_rows
        .as_ref()
        .or(live.and_then(|live| live.listing_rows.as_ref()))
    {
        decision["listing_rows"] = json!(listing_rows);
    }
    decision
}

async fn check_url_pattern(
    arguments: CheckUrlPatternArguments,
    context: Arc<ToolContext>,
) -> Result<UrlPatternCheck, ToolError> {
    let detail = review_detail(&context, arguments.review_id).await?;
    let live = if arguments.requires_product_markup.is_none() || arguments.listing_rows.is_none() {
        live_url_pattern(&context, detail.review.listing_source_id).await?
    } else {
        None
    };
    let decision = proposed_decision(&arguments, live.as_ref());
    let crawl_host = detail.review.listing_source_crawl_host;
    let mut check: UrlPatternCheck = context
        .console
        .post(
            &review_path(arguments.review_id, "/url-pattern-check"),
            &json!({ "decision": decision }),
        )
        .await?
        .decode()?;
    for changed in &mut check.changed {
        changed.url = relative_url(&changed.url, crawl_host.as_deref());
    }
    Ok(check)
}

async fn refresh_matrix(
    arguments: ReviewArguments,
    context: Arc<ToolContext>,
) -> Result<MatrixAnswer, ToolError> {
    Ok(MatrixAnswer {
        matrix: refreshed_matrix(&context, arguments.review_id).await?,
        truncations: Vec::new(),
    })
}

/// The review's matrix refreshed live, once the console's background refresh settled.
pub(super) async fn refreshed_matrix(
    context: &ToolContext,
    review_id: CrawlerReviewId,
) -> Result<MatrixView, ToolError> {
    let answer = context
        .console
        .get(&review_path(review_id, "/matrix?refresh=true"))
        .await?;
    let answer = settled(
        context,
        answer,
        &review_path(review_id, "/matrix"),
        "matrix refresh",
    )
    .await?;
    Ok(MatrixView::of(answer.decode()?))
}

async fn mark_needs_repair(
    arguments: NotesArguments,
    context: Arc<ToolContext>,
) -> Result<VerdictTaken, ToolError> {
    context
        .console
        .post(
            &review_path(arguments.review_id, "/needs-repair"),
            &json!({ "notes": arguments.notes }),
        )
        .await?;
    Ok(VerdictTaken {
        review_id: arguments.review_id.to_string(),
        verdict: "NEEDS_REPAIR".to_owned(),
    })
}

pub(super) fn encoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_on_after_a_review_id_and_refuse_any_other_argument() {
        let after = CrawlerReviewId::new();

        let decoded: Result<ListArguments, _> =
            serde_json::from_value(json!({ "after": after.to_string() }));
        assert_eq!(
            decoded.ok().and_then(|arguments| arguments.after),
            Some(after)
        );
        assert!(
            serde_json::from_value::<ListArguments>(json!({}))
                .is_ok_and(|arguments| arguments.after.is_none())
        );
        for arguments in [
            json!({ "after": after.as_uuid().to_string() }),
            json!({ "offset": 50 }),
        ] {
            assert!(
                serde_json::from_value::<ListArguments>(arguments.clone()).is_err(),
                "{arguments}"
            );
        }
    }

    /// A dry run judges what update_candidate would stage: the live product-markup flag and
    /// listing-row rule when the proposal leaves them out, and the proposal's own when it gives
    /// them.
    #[test]
    fn should_propose_the_live_listing_row_rule_unless_the_check_gives_one() {
        let rows = |row: &str| ListingRows {
            row: row.to_owned(),
            key: crate::spider::classification::listing_rows::RowKey::Attribute {
                name: "id".to_owned(),
            },
        };
        let arguments = |listing_rows: Option<ListingRows>| CheckUrlPatternArguments {
            review_id: CrawlerReviewId::new(),
            value: "/store/".to_owned(),
            exclude: None,
            requires_product_markup: None,
            listing_rows,
        };
        let live = LiveUrlPattern {
            requires_product_markup: false,
            listing_rows: Some(rows("div.live")),
        };
        let markup_live = LiveUrlPattern {
            requires_product_markup: true,
            listing_rows: None,
        };

        assert_eq!(
            proposed_decision(&arguments(None), Some(&live))["listing_rows"],
            json!(rows("div.live"))
        );
        assert_eq!(
            proposed_decision(&arguments(Some(rows("div.proposed"))), Some(&live))["listing_rows"],
            json!(rows("div.proposed"))
        );
        assert_eq!(
            proposed_decision(&arguments(None), Some(&markup_live))["requires_product_markup"],
            json!(true)
        );
        assert_eq!(
            proposed_decision(
                &CheckUrlPatternArguments {
                    requires_product_markup: Some(false),
                    ..arguments(None)
                },
                Some(&markup_live)
            )["requires_product_markup"],
            json!(false)
        );
        assert!(
            proposed_decision(&arguments(None), None)
                .get("listing_rows")
                .is_none()
        );
    }

    #[test]
    fn should_decode_review_ids_through_their_type_and_refuse_unknown_arguments() {
        let review_id = CrawlerReviewId::new();

        let decoded: Result<ReviewArguments, _> =
            serde_json::from_value(json!({ "review_id": review_id.to_string() }));
        assert_eq!(
            decoded.ok().map(|arguments| arguments.review_id),
            Some(review_id)
        );

        for arguments in [
            json!({}),
            json!({ "review_id": review_id.as_uuid().to_string() }),
            json!({ "review_id": CrawlerReviewPageId::new().to_string() }),
            json!({ "review_id": review_id.to_string(), "token": "x" }),
        ] {
            assert!(
                serde_json::from_value::<ReviewArguments>(arguments.clone()).is_err(),
                "{arguments}"
            );
        }
    }

    #[test]
    fn should_take_a_refunded_inspection_again() {
        let budget = CallBudget::inspections();
        for _ in 0..MAX_INSPECTIONS_PER_PROCESS {
            assert!(budget.take().is_ok());
        }

        budget.refund();

        assert!(budget.take().is_ok());
        assert!(matches!(
            budget.take(),
            Err(ToolError::InspectLimitReached(MAX_INSPECTIONS_PER_PROCESS))
        ));
    }

    #[test]
    fn should_take_twelve_inspections_per_process_and_refuse_the_thirteenth() {
        let budget = CallBudget::inspections();

        for call in 0..MAX_INSPECTIONS_PER_PROCESS {
            assert!(budget.take().is_ok(), "call {call}");
        }

        for _ in 0..2 {
            assert!(matches!(
                budget.take(),
                Err(ToolError::InspectLimitReached(MAX_INSPECTIONS_PER_PROCESS))
            ));
        }
    }

    /// A call the console does not answer with a page leaves the budget whole, and a process that
    /// made its twelve calls answers the thirteenth without a request: the console here would
    /// refuse every request as unreachable.
    #[tokio::test]
    async fn should_refuse_an_inspection_past_the_budget_without_contacting_the_console() {
        use crate::review_mcp::console::ConsoleClient;
        use crate::review_mcp::settings::AgentRole;
        use crate::review_mcp::token_file::RoleTokenFile;
        use crate::review_mcp::token_file::tests::TokenDirectory;

        let directory = TokenDirectory::new();
        directory.write_tokens("author", "reviewer");
        let unreachable = url::Url::parse("http://127.0.0.1:9").unwrap_or_else(|e| panic!("{e}"));
        let console = ConsoleClient::new(
            &unreachable,
            RoleTokenFile::new(directory.path(), AgentRole::Author),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let context = Arc::new(super::super::ToolContext::new(
            console,
            super::super::Polling::default(),
        ));
        let arguments = || {
            serde_json::from_value::<InspectPageArguments>(json!({
                "review_id": CrawlerReviewId::new().to_string(),
                "review_page_id": CrawlerReviewPageId::new().to_string(),
                "view": "MARKDOWN",
            }))
            .unwrap_or_else(|error| panic!("{error}"))
        };

        let reached = inspect_page(arguments(), context.clone()).await;
        assert!(matches!(reached, Err(ToolError::Console(_))), "{reached:?}");
        for _ in 0..MAX_INSPECTIONS_PER_PROCESS {
            context
                .inspections
                .take()
                .unwrap_or_else(|error| panic!("{error}"));
        }
        let refused = inspect_page(arguments(), context.clone()).await;
        let neither = serde_json::from_value::<InspectPageArguments>(json!({
            "review_id": CrawlerReviewId::new().to_string(),
        }))
        .unwrap_or_else(|error| panic!("{error}"));

        assert!(
            matches!(
                refused,
                Err(ToolError::InspectLimitReached(MAX_INSPECTIONS_PER_PROCESS))
            ),
            "{refused:?}"
        );
        assert!(matches!(
            inspect_page(neither, context).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }

    #[test]
    fn should_inspect_the_outline_unless_the_markdown_view_is_named() {
        let review_id = CrawlerReviewId::new().to_string();
        let view = |arguments: serde_json::Value| {
            serde_json::from_value::<InspectPageArguments>(arguments)
                .map(|arguments| arguments.view)
                .ok()
        };

        assert_eq!(
            view(json!({ "review_id": review_id, "url": "https://antiques.example/a" })),
            Some(PageView::Outline)
        );
        assert_eq!(
            view(
                json!({ "review_id": review_id, "url": "https://antiques.example/a", "view": "OUTLINE" })
            ),
            Some(PageView::Outline)
        );
        assert_eq!(
            view(
                json!({ "review_id": review_id, "url": "https://antiques.example/a", "view": "MARKDOWN", "offset": 24000 })
            ),
            Some(PageView::Markdown)
        );
        for refused in ["markdown", "TEXT", ""] {
            assert_eq!(
                view(
                    json!({ "review_id": review_id, "url": "https://antiques.example/a", "view": refused })
                ),
                None,
                "{refused}"
            );
        }
    }
}
