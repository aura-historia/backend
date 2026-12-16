//! The console's routes for the terms check of a ListingSource (`docs/crawler/README.md#terms-check`):
//! the agents' queue of the sources whose terms wait for a decision, the robots.txt check that
//! comes first, the pages of a queued source as a live job, a decision and the recheck of the
//! decisions that are due; a human decides or clears any source's terms on the source's own route.
//! The contract is in `docs/crawler/operations.md` (review service).

use super::query_params::named;
use super::{
    ReviewServer, internal_error, live_jobs_busy, live_url_fetch_error,
    parse_listing_source_id_with_suffix, review_error, verdict_answer,
};
use crate::network::policy::NetworkErrorKind;
use crate::review::http::{HttpResponse, ParsedRequest};
use crate::review::model::{
    MAX_SOURCE_LABEL_NOTE_CHARS, ReviewActor, SourceLabelNote, TermsDecision, TermsRecheck,
    TermsRecheckOutcome, normalized_terms_text, page_quotes_clause, terms_fingerprint,
};
use crate::review::page_projection::{PageView, ProjectedHtml, SourcePageProjection, page_links};
use crate::review::readers::TermsQueue;
use crate::review::repository::ReviewRepositoryError;
use crate::scraper::css_selector::product_schema_service::html_to_whole_page_markdown;
use crate::scraper::scraper_service::html_fetcher::FetchError;
use listing_source_core::ListingSourceId;
use serde::Serialize;
use serde_json::json;
use url::Url;

const SOURCE_TERMS: &str = "/api/source-terms";
/// Rechecks the next `ALLOWED` decision whose recheck interval passed.
const RECHECK: &str = "/api/source-terms/recheck";
const TERMS_SUFFIX: &str = "/terms";
const PAGE_SUFFIX: &str = "/page";
const ROBOTS_SUFFIX: &str = "/robots";

/// `GET /api/source-terms`: the queue and the decisions the review agents have left this hour.
#[derive(Serialize)]
struct QueueAnswer<'a> {
    #[serde(flatten)]
    queue: &'a TermsQueue,
    agent_decisions_left: u32,
}

/// What robots.txt says of a source's crawl root, as `POST /api/source-terms/{id}/robots`
/// answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum RobotsAnswer {
    /// The crawler may fetch the crawl root: its terms are read next.
    Allowed,
    /// robots.txt refuses the crawler: the source is labelled `ROBOTS_DISALLOWED`, unless a human
    /// labelled it, and its terms are not read.
    Disallowed,
}

/// A terms page the console could not read for a decision or a recheck.
struct TermsUnreadable {
    url: Url,
    error: FetchError,
}

/// Why the console read no terms text.
enum TermsReadFailure {
    /// The shop did not serve one of the pages, which the decision or recheck answers for.
    Unreadable(Box<TermsUnreadable>),
    /// The console could not read them now, such as with every live job busy: its response.
    Console(Box<HttpResponse>),
}

impl ReviewServer {
    /// Answers the terms routes, or `None` for any other request: `GET /api/source-terms`,
    /// `POST /api/source-terms/recheck`, `POST /api/source-terms/{id}/robots`,
    /// `GET /api/source-terms/{id}/page`, `POST /api/source-terms/{id}` and `PUT` and `DELETE`
    /// `/api/listing-sources/{id}/terms`.
    pub(super) async fn route_source_terms(
        &self,
        request: &ParsedRequest<'_>,
        actor: ReviewActor,
    ) -> Option<HttpResponse> {
        let method = request.method.as_str();
        if method == "GET" && request.path == SOURCE_TERMS {
            return Some(self.terms_queue_answer().await);
        }
        if method == "POST" && request.path == RECHECK {
            return Some(self.recheck_next_terms(actor).await);
        }
        if let Some(rest) = request
            .path
            .strip_prefix(SOURCE_TERMS)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            let source = |id: &str| id.parse::<ListingSourceId>().ok();
            return Some(
                match (
                    method,
                    rest.strip_suffix(PAGE_SUFFIX),
                    rest.strip_suffix(ROBOTS_SUFFIX),
                ) {
                    ("GET", Some(id), _) => match source(id) {
                        Some(listing_source_id) => self
                            .project_terms_page(listing_source_id, request)
                            .await
                            .unwrap_or_else(|response| response),
                        None => invalid_listing_source_id(),
                    },
                    ("POST", _, Some(id)) => match source(id) {
                        Some(listing_source_id) => {
                            self.check_robots(listing_source_id, actor).await
                        }
                        None => invalid_listing_source_id(),
                    },
                    ("POST", None, None) => match source(rest) {
                        Some(listing_source_id) => {
                            self.decide_terms(listing_source_id, actor, request.body)
                                .await
                        }
                        None => invalid_listing_source_id(),
                    },
                    _ => return None,
                },
            );
        }
        if request.path.starts_with("/api/listing-sources/")
            && request.path.ends_with(TERMS_SUFFIX)
            && matches!(method, "PUT" | "DELETE")
        {
            let Some(listing_source_id) =
                parse_listing_source_id_with_suffix(request.path, TERMS_SUFFIX)
            else {
                return Some(invalid_listing_source_id());
            };
            return Some(if method == "PUT" {
                self.decide_terms(listing_source_id, actor, request.body)
                    .await
            } else {
                verdict_answer(self.repository.clear_terms(&listing_source_id, actor).await)
            });
        }
        None
    }

    /// The terms queue with how many decisions the review agents have left this hour, so the
    /// runner starts no more terms agents than can decide.
    async fn terms_queue_answer(&self) -> HttpResponse {
        let queue = match self.terms_queue.read().await {
            Ok(queue) => queue,
            Err(error) => return internal_error(error),
        };
        match self.repository.agent_decisions_left().await {
            Ok(agent_decisions_left) => HttpResponse::json(
                200,
                &QueueAnswer {
                    queue: &queue,
                    agent_decisions_left,
                },
            ),
            Err(error) => review_error(error),
        }
    }

    /// Fetches the source's crawl root as a live job, which asks its robots.txt first. A refusal,
    /// or a `Crawl-delay` longer than the crawler honours, labels the source `ROBOTS_DISALLOWED`
    /// with the refusing rule as the note; any other failure answers the live fetch's `502`, so
    /// the runner tells a shop that did not answer from one the agent reads.
    async fn check_robots(
        &self,
        listing_source_id: ListingSourceId,
        actor: ReviewActor,
    ) -> HttpResponse {
        if !actor.may_change_candidates() {
            return review_error(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        let crawl_root = match self.crawl_root_url(listing_source_id).await {
            Ok(crawl_root) => crawl_root,
            Err(response) => return response,
        };
        let _live_job = match self.live_jobs.try_start() {
            Ok(live_job) => live_job,
            Err(busy) => return live_jobs_busy(busy),
        };
        let error = match self.fetch_live(&crawl_root).await {
            Ok(_) => return HttpResponse::json(200, &json!({ "robots": RobotsAnswer::Allowed })),
            Err(error) => error,
        };
        if !matches!(
            error.kind(),
            NetworkErrorKind::RobotsDisallowed | NetworkErrorKind::RobotsCrawlDelayTooLong
        ) {
            return live_url_fetch_error(crawl_root.as_str(), &error);
        }
        let note = match SourceLabelNote::try_from(robots_note(&error)) {
            Ok(note) => note,
            Err(error) => return internal_error(error),
        };
        match self
            .repository
            .label_robots_disallowed(&listing_source_id, actor, note)
            .await
        {
            Ok(label) => HttpResponse::json(
                200,
                &json!({ "robots": RobotsAnswer::Disallowed, "label": label }),
            ),
            Err(error) => review_error(error),
        }
    }

    /// Decides the source's terms as `actor`. A verdict that
    /// [reads the terms](crate::review::model::TermsVerdict::reads_terms) is fingerprinted from
    /// its terms pages as the console read them lately, fetching a page it did not read; a
    /// `DISALLOWED` one must quote a clause its page shows. A page the console cannot read answers
    /// `502` with `reason` `TERMS_UNREADABLE`, a clause the page does not show `422` with `reason`
    /// `CLAUSE_NOT_FOUND`.
    async fn decide_terms(
        &self,
        listing_source_id: ListingSourceId,
        actor: ReviewActor,
        body: &str,
    ) -> HttpResponse {
        if !actor.may_change_candidates() {
            return review_error(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        let decision: TermsDecision = match serde_json::from_str(body) {
            Ok(decision) => decision,
            Err(error) => return HttpResponse::json(400, &json!({ "error": error.to_string() })),
        };
        let mut pages = Vec::with_capacity(decision.terms_urls().len());
        for page in decision.terms_urls() {
            match self
                .repository
                .listing_source_url(&listing_source_id, page.as_str())
                .await
            {
                Ok(page) => pages.push(page),
                Err(error) => return review_error(error),
            }
        }
        let decision = match decision.with_pages(pages) {
            Ok(decision) => decision,
            Err(error) => return HttpResponse::json(400, &json!({ "error": error.to_string() })),
        };
        let fingerprint = if decision.verdict().reads_terms() {
            let texts = match self
                .terms_texts(listing_source_id, decision.terms_urls())
                .await
            {
                Ok(texts) => texts,
                Err(response) => return response,
            };
            if let Some(refusing) = decision.refusing_clause()
                && !decision
                    .terms_urls()
                    .iter()
                    .zip(&texts)
                    .any(|(page, text)| {
                        page == refusing.page() && page_quotes_clause(text, refusing.clause())
                    })
            {
                return HttpResponse::json(
                    422,
                    &json!({
                        "error": format!(
                            "{} does not show the clause word for word; quote it as the page shows it",
                            refusing.page()
                        ),
                        "reason": "CLAUSE_NOT_FOUND",
                    }),
                );
            }
            Some(terms_fingerprint(
                decision
                    .terms_urls()
                    .iter()
                    .zip(texts.iter().map(String::as_str)),
            ))
        } else {
            None
        };
        match self
            .repository
            .decide_terms(&listing_source_id, actor, &decision, fingerprint.as_deref())
            .await
        {
            Ok(outcome) => HttpResponse::json(200, &outcome),
            Err(error) => review_error(error),
        }
    }

    /// Rechecks the next `ALLOWED` decision whose recheck interval passed: reads its terms pages
    /// live and compares their fingerprint with the decided one. Answers the recheck, or `null`
    /// when none is due; `due` says whether more wait.
    async fn recheck_next_terms(&self, actor: ReviewActor) -> HttpResponse {
        if !actor.may_change_candidates() {
            return review_error(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        let mut due = match self.repository.terms_due_for_recheck(2).await {
            Ok(due) => due,
            Err(error) => return review_error(error),
        };
        let more_due = due.len() > 1;
        let Some(next) = due.drain(..).next() else {
            return HttpResponse::json(200, &json!({ "rechecked": null, "due": false }));
        };
        let outcome = match self
            .fetch_terms_texts(next.listing_source_id, &next.terms_urls)
            .await
        {
            Ok(texts) => {
                let fingerprint =
                    terms_fingerprint(next.terms_urls.iter().zip(texts.iter().map(String::as_str)));
                if fingerprint == next.fingerprint {
                    TermsRecheckOutcome::Unchanged
                } else {
                    TermsRecheckOutcome::Changed
                }
            }
            Err(TermsReadFailure::Unreadable(unreadable)) => {
                tracing::info!(
                    listing_source_id = %next.listing_source_id,
                    url = %unreadable.url,
                    error_kind = ?unreadable.error.kind(),
                    "Terms recheck could not read a terms page"
                );
                TermsRecheckOutcome::Unreadable
            }
            Err(TermsReadFailure::Console(response)) => return *response,
        };
        match self.repository.record_terms_recheck(&next, outcome).await {
            Ok(recorded) => HttpResponse::json(
                200,
                &json!({
                    "rechecked": recorded.then(|| TermsRecheck {
                        listing_source_id: next.listing_source_id,
                        listing_source_name: next.listing_source_name.clone(),
                        outcome,
                    }),
                    "due": more_due,
                }),
            ),
            Err(error) => review_error(error),
        }
    }

    /// The normalised text of each of `pages` of the source, in their order: recalled where the
    /// terms check read the page lately, fetched live otherwise.
    async fn terms_texts(
        &self,
        listing_source_id: ListingSourceId,
        pages: &[Url],
    ) -> Result<Vec<String>, HttpResponse> {
        let recalled: Vec<Option<String>> = pages
            .iter()
            .map(|page| self.terms_reads.recall(listing_source_id, page))
            .collect();
        let missing: Vec<Url> = pages
            .iter()
            .zip(&recalled)
            .filter(|(_, text)| text.is_none())
            .map(|(page, _)| page.clone())
            .collect();
        let mut fetched = if missing.is_empty() {
            Vec::new()
        } else {
            self.fetch_terms_texts(listing_source_id, &missing)
                .await
                .map_err(|failure| match failure {
                    TermsReadFailure::Unreadable(unreadable) => terms_unreadable(*unreadable),
                    TermsReadFailure::Console(response) => *response,
                })?
        }
        .into_iter();
        Ok(recalled
            .into_iter()
            .map(|text| text.or_else(|| fetched.next()).unwrap_or_default())
            .collect())
    }

    /// Fetches `pages` of the source live and at once, as one live job, and answers the
    /// normalised text of each in their order, remembering each read. The first page it could
    /// not read fails it as unreadable; a busy console or a failed parse with the console's
    /// response.
    async fn fetch_terms_texts(
        &self,
        listing_source_id: ListingSourceId,
        pages: &[Url],
    ) -> Result<Vec<String>, TermsReadFailure> {
        let live_job = self
            .live_jobs
            .try_start()
            .map_err(|busy| TermsReadFailure::Console(Box::new(live_jobs_busy(busy))))?;
        let fetched =
            futures::future::join_all(pages.iter().map(|page| self.fetch_live(page))).await;
        let mut htmls = Vec::with_capacity(pages.len());
        for (page, fetched) in pages.iter().zip(fetched) {
            match fetched {
                Ok(fetched) => htmls.push((page.clone(), fetched.html, fetched.final_url)),
                Err(error) => {
                    return Err(TermsReadFailure::Unreadable(Box::new(TermsUnreadable {
                        url: page.clone(),
                        error,
                    })));
                }
            }
        }
        let texts = tokio::task::spawn_blocking(move || {
            let _live_job = live_job;
            htmls
                .into_iter()
                .map(|(page, html, _)| (page, terms_text(&html)))
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| TermsReadFailure::Console(Box::new(internal_error(error))))?;
        Ok(texts
            .into_iter()
            .map(|(page, text)| {
                self.terms_reads
                    .remember(listing_source_id, &page, text.clone());
                text
            })
            .collect())
    }

    /// Fetches the URL of the ListingSource that `request`'s `url` query names, its crawl root
    /// when it names none, and answers its projection in the `view` it names, the markdown by
    /// default, with the page's links from `links_offset` on, as a live job, remembering the
    /// page's text for a decision. The fetch obeys robots.txt like every crawler fetch: a page
    /// robots.txt refuses answers `502` with `reason` `ROBOTS_DISALLOWED` and the refusing rule.
    async fn project_terms_page(
        &self,
        listing_source_id: ListingSourceId,
        request: &ParsedRequest<'_>,
    ) -> Result<HttpResponse, HttpResponse> {
        let view = named::<PageView>(&request.query, "view")
            .map_err(|error| HttpResponse::json(400, &json!({ "error": error })))?
            .unwrap_or(PageView::Markdown);
        let links_offset = match request.query.get("links_offset") {
            None => 0,
            Some(offset) => offset.trim().parse::<usize>().map_err(|_| {
                HttpResponse::json(
                    400,
                    &json!({ "error": "links_offset must be a whole number" }),
                )
            })?,
        };
        let crawl_root = self.crawl_root_url(listing_source_id).await?;
        // A path names a page of the crawl root's host.
        let raw_url = match request.query.get("url").map(|url| url.trim()) {
            None | Some("") => crawl_root.to_string(),
            Some(path) if path.starts_with('/') && !path.starts_with("//") => crawl_root
                .join(path)
                .map(|url| url.to_string())
                .unwrap_or_else(|_| path.to_owned()),
            Some(url) => url.to_owned(),
        };
        let url = self
            .repository
            .listing_source_url(&listing_source_id, &raw_url)
            .await
            .map_err(review_error)?;
        let live_job = self.live_jobs.try_start().map_err(live_jobs_busy)?;
        let fetched = self
            .fetch_live(&url)
            .await
            .map_err(|error| live_url_fetch_error(url.as_str(), &error))?;
        let html = fetched.html;
        let final_url = fetched.final_url.clone();
        let (projected, markdown, links) = tokio::task::spawn_blocking(move || {
            let _live_job = live_job;
            let whole = html_to_whole_page_markdown(&html);
            let mut projected = ProjectedHtml::of(&html, &final_url, view);
            if view == PageView::Markdown {
                // The whole page, which the terms role reads in windows: a terms page's last
                // clause must not fall behind the markdown view's size limit.
                projected.projection = whole.clone();
            }
            (
                projected,
                normalized_terms_text(&whole),
                page_links(&html, &final_url, links_offset),
            )
        })
        .await
        .map_err(internal_error)?;
        self.terms_reads.remember(listing_source_id, &url, markdown);
        Ok(HttpResponse::json(
            200,
            &SourcePageProjection {
                listing_source_id,
                url: url.to_string(),
                final_url: fetched.final_url.to_string(),
                view: projected.view,
                projection: projected.projection,
                describes_one_product: projected.describes_one_product,
                links: links.links,
                links_offset,
                links_total: links.total,
                other_hosts: links.other_hosts,
            },
        ))
    }

    /// The crawl root of the source, or the answer that it has none.
    async fn crawl_root_url(
        &self,
        listing_source_id: ListingSourceId,
    ) -> Result<Url, HttpResponse> {
        let crawl_root = self
            .repository
            .listing_source_crawl_root(&listing_source_id)
            .await
            .map_err(review_error)?
            .ok_or_else(|| {
                HttpResponse::json(
                    409,
                    &json!({ "error": "the ListingSource has no crawl root", "reason": "NOT_IN_CRAWL_SCOPE" }),
                )
            })?;
        Url::parse(&crawl_root).map_err(internal_error)
    }
}

/// The note of the `ROBOTS_DISALLOWED` label a refusing robots.txt sets: the fetcher's account of
/// the refusal, which quotes the refusing rule, cut to a label note's length.
fn robots_note(error: &FetchError) -> String {
    let note = format!("robots.txt refuses the crawler the crawl root: {error}");
    note.chars().take(MAX_SOURCE_LABEL_NOTE_CHARS).collect()
}

/// The normalised text of the terms page `html`: its whole markdown, the content a browser shows
/// without navigation, header and footer, whatever its length.
fn terms_text(html: &str) -> String {
    normalized_terms_text(&html_to_whole_page_markdown(html))
}

/// The `502` of a terms page the console could not read: the agent reads it again or decides
/// `UNDECIDED`.
fn terms_unreadable(unreadable: TermsUnreadable) -> HttpResponse {
    HttpResponse::json(
        502,
        &json!({
            "error": format!(
                "could not read the terms page {}; read it with the page route and decide again, or decide UNDECIDED",
                unreadable.url
            ),
            "reason": "TERMS_UNREADABLE",
            "url": unreadable.url.to_string(),
            "details": unreadable.error.to_string(),
        }),
    )
}

fn invalid_listing_source_id() -> HttpResponse {
    HttpResponse::json(400, &json!({ "error": "invalid ListingSource id" }))
}
