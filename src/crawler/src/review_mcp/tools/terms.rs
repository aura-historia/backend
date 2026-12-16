//! The terms role's tools: reading a queued ListingSource's own pages and deciding whether its
//! terms allow the crawler (`docs/crawler/README.md#terms-check`).

use super::shared::encoded;
use super::{Effect, ToolContext, ToolDefinition, ToolSchemaError};
use crate::review::page_projection::PageView;
use crate::review_mcp::errors::ToolError;
use crate::review_mcp::views::{SourcePage, SourcePageAnswer, TermsDecided};
use listing_source_core::ListingSourceId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

const READ_SOURCE_PAGE: &str = "Read a page of the ListingSource whose terms you check, fetched now from the shop through the crawler's network: with its user agent AuraHistoriaBot, obeying the shop's robots.txt and paced at its crawl delay. Leave url out to read the crawl root, the start page; any other url must lie on the source's crawl host (a path such as /agb is resolved against it), otherwise the call is refused. view MARKDOWN (the default) shows the page's readable text, OUTLINE its elements one per line in CSS notation; both leave out scripts, styles, navigation, header and footer. links lists up to 80 shop pages the page links, with their texts, the page's own content first and its navigation, header and footer after: the terms, legal notice and imprint pages are usually linked from the footer, so read their URLs from there instead of guessing; when links_total is higher than links_offset plus the links listed, read the same page again with links_offset set to the next position. An answer holds at most 24,000 characters of the view: projection_truncated and a marker line show where it stops, and offset reads on, fetching the page again; read a terms page to its end before you decide. A page robots.txt refuses the crawler answers an error with reason ROBOTS_DISALLOWED, whose details quote the refusing rule; a bot challenge answers reason BOT_CHALLENGE; a shop that does not answer reason HOST_UNREACHABLE. Every page you read is remembered for your decision for about an hour. Each call fetches the shop once; a process has a budget of 12 calls that answer a page (INSPECT_LIMIT_REACHED when spent). Reads only.";

const DECIDE_SOURCE_TERMS: &str = "Decide whether the ListingSource's own terms allow the crawler to read its pages automatically, with a note of 1 to 500 characters naming your evidence. terms_urls are the pages that hold its terms (AGB, terms and conditions, terms of use, legal notice), at most 4, each on the source's crawl host and read with read_source_page. ALLOWED: you read its terms and no clause refuses automated access; ordinary sales terms, a general copyright notice and a ban on reusing images or texts do not refuse it; terms_urls required. DISALLOWED: a clause refuses it: an explicit ban on automated access, scraping, crawlers, robots or bots, a ban on systematic or automated extraction of the catalogue or its data, or a reservation of text and data mining rights (TDM, § 44b UrhG, Art. 4 of Directive 2019/790), also one against AI training; clause quotes it word for word as the page shows it (10 to 300 characters, without the quotation marks), the refusing words themselves: in a list of prohibited uses the item that names crawling, scraping, bots or data mining, never only the list's lead-in, clause_url names the page it is on, one of terms_urls. The console reads the pages again and refuses a clause the page does not show (CLAUSE_NOT_FOUND). It labels the source TERMS_DISALLOWED for good, which only a human clears. NO_TERMS: the site has no terms at all: none linked from the start page, its footer or its legal pages, and none at the usual paths; no terms_urls. UNDECIDED: you cannot tell, such as terms that would not load, a clause whose meaning is unclear, or terms on another host; name what you saw in the note. The console fingerprints the terms pages, from your reads where it remembers them, and refuses with reason TERMS_UNREADABLE when it cannot read one: read it again or decide UNDECIDED. Refused with CONFLICT and reason ALREADY_DECIDED when the source's terms stand decided, HUMAN_LABEL when a human's label stands, TERMS_LABEL when its TERMS_DISALLOWED label stands, NOT_IN_CRAWL_SCOPE when the scope does not admit it. After it, report.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadSourcePageArguments {
    /// The ListingSource's id, such as `ls_01...`, as your task names it.
    #[schemars(with = "String")]
    listing_source_id: ListingSourceId,
    /// A URL or path on the source's crawl host; the crawl root when left out.
    #[serde(default)]
    url: Option<String>,
    /// MARKDOWN when left out.
    #[serde(default)]
    view: Option<PageView>,
    /// The character of the view to start the answer at, for the part after an earlier answer's;
    /// 0 when left out.
    #[serde(default)]
    offset: Option<usize>,
    /// The position of the first link to list, for the links after an earlier answer's; 0 when
    /// left out.
    #[serde(default)]
    links_offset: Option<usize>,
}

/// The verdicts a review agent records; a partner's written consent only a human records.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum AgentTermsVerdict {
    Allowed,
    NoTerms,
    Disallowed,
    Undecided,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DecideSourceTermsArguments {
    /// The ListingSource's id, such as `ls_01...`, as your task names it.
    #[schemars(with = "String")]
    listing_source_id: ListingSourceId,
    verdict: AgentTermsVerdict,
    /// The pages that hold the source's terms, which you read; none for NO_TERMS.
    #[serde(default)]
    terms_urls: Vec<String>,
    /// For DISALLOWED only: the refusing clause word for word as the page shows it.
    #[serde(default)]
    clause: Option<String>,
    /// For DISALLOWED only: the page the clause is on, one of terms_urls.
    #[serde(default)]
    clause_url: Option<String>,
    /// Your evidence: what you read and why, naming the pages.
    note: String,
}

pub(super) fn tools() -> Result<Vec<ToolDefinition>, ToolSchemaError> {
    Ok(vec![
        ToolDefinition::new(
            "read_source_page",
            READ_SOURCE_PAGE,
            Effect::Reads,
            read_source_page,
        )?,
        ToolDefinition::new(
            "decide_source_terms",
            DECIDE_SOURCE_TERMS,
            Effect::Decides,
            decide_source_terms,
        )?,
    ])
}

fn terms_path(listing_source_id: ListingSourceId, suffix: &str) -> String {
    format!("/api/source-terms/{listing_source_id}{suffix}")
}

async fn read_source_page(
    arguments: ReadSourcePageArguments,
    context: Arc<ToolContext>,
) -> Result<SourcePage, ToolError> {
    let mut query = format!(
        "/page?view={}",
        arguments.view.unwrap_or(PageView::Markdown).query_name()
    );
    if let Some(url) = arguments
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        query.push_str(&format!("&url={}", encoded(url)));
    }
    if let Some(offset) = arguments.links_offset.filter(|offset| *offset > 0) {
        query.push_str(&format!("&links_offset={offset}"));
    }
    context.inspections.take()?;
    match context
        .console
        .get(&terms_path(arguments.listing_source_id, &query))
        .await
    {
        Ok(answer) => Ok(SourcePage::of(
            answer.decode::<SourcePageAnswer>()?,
            arguments.offset.unwrap_or(0),
        )),
        Err(error) => {
            context.inspections.refund();
            Err(error.into())
        }
    }
}

async fn decide_source_terms(
    arguments: DecideSourceTermsArguments,
    context: Arc<ToolContext>,
) -> Result<TermsDecided, ToolError> {
    Ok(context
        .console
        .post(
            &terms_path(arguments.listing_source_id, ""),
            &json!({
                "verdict": arguments.verdict,
                "terms_urls": arguments.terms_urls,
                "clause": arguments.clause,
                "clause_url": arguments.clause_url,
                "note": arguments.note,
            }),
        )
        .await?
        .decode()?)
}
