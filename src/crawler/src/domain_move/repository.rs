//! Persists domain moves in `listing_source_domain_moves`.

use super::{
    CarryOver, DetectedDomainMove, moved_pattern_and_exclude, moved_url,
    moved_url_pattern_candidate,
};
use crate::crawl_root::CrawlRoot;
use crate::review::model::SITEMAP_SECTIONS_KEY;
use crate::review::model::url_pattern_candidate::UrlPatternReviewCandidate;
use crate::spider::classification::product_url_pattern::UrlPatternMatching;
use crate::spider::utils::url::CrawledUrl;
use listing_source_core::ListingSourceId;
use sqlx::{Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
use url::Url;

/// SQL matching a stored URL `$column` on the former host `$2`, bare or `www.`, on https or http.
macro_rules! on_former_host {
    ($column:literal) => {
        concat!(
            "(starts_with(",
            $column,
            ", 'https://' || $2 || '/')",
            " OR starts_with(",
            $column,
            ", 'https://www.' || $2 || '/')",
            " OR starts_with(",
            $column,
            ", 'http://' || $2 || '/')",
            " OR starts_with(",
            $column,
            ", 'http://www.' || $2 || '/'))"
        )
    };
}

fn parsed_url(raw: &str) -> Result<Url, sqlx::Error> {
    Url::parse(raw).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

/// How many distinct product pages of a source must have redirected to the same pages on one
/// other host before [`record_evidence`] makes the move a candidate.
pub const EVIDENCE_URLS: i32 = 3;

/// How long, in days, the evidence of a suspected move counts from its first page: a page that
/// redirects later starts the evidence again.
pub const EVIDENCE_WINDOW_DAYS: i32 = 14;

/// Records `detected` as the candidate move of `listing_source_id` for an operator to apply by
/// pointing the presentation URL at the new host; `true` when the candidate stands, `false` when
/// the source is no longer on the move's former host. A move between the same hosts, suspected or
/// candidate, keeps its detection time; any other move of the source, applied or to another host,
/// is replaced.
pub async fn record_candidate<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
    detected: &DetectedDomainMove,
) -> Result<bool, sqlx::Error> {
    let recorded = sqlx::query(
        "INSERT INTO listing_source_domain_moves AS m
             (listing_source_id, from_host, to_host, state, detected_at, updated)
         SELECT listing_source_id, $2, $3, 'CANDIDATE', NOW(), NOW()
         FROM listing_sources
         WHERE listing_source_id = $1 AND crawl_host = $2
         FOR SHARE
         ON CONFLICT (listing_source_id) DO UPDATE SET
             from_host = EXCLUDED.from_host,
             to_host = EXCLUDED.to_host,
             state = 'CANDIDATE',
             evidence_urls = CASE
                 WHEN m.state IN ('SUSPECTED', 'CANDIDATE')
                      AND (m.from_host, m.to_host) = (EXCLUDED.from_host, EXCLUDED.to_host)
                 THEN m.evidence_urls
                 ELSE '{}'
             END,
             detected_at = CASE
                 WHEN m.state IN ('SUSPECTED', 'CANDIDATE')
                      AND (m.from_host, m.to_host) = (EXCLUDED.from_host, EXCLUDED.to_host)
                 THEN m.detected_at
                 ELSE EXCLUDED.detected_at
             END,
             applied_at = NULL,
             updated = NOW()",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(detected.from_host())
    .bind(detected.to_host())
    .execute(executor)
    .await?;
    Ok(recorded.rows_affected() == 1)
}

/// Clears the suspected or candidate move of `listing_source_id` away from `from_host`, the host
/// that served the source's pages again; `true` when a move was cleared. An applied move, or one
/// from another host, stays.
pub async fn clear_undecided<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
    from_host: &str,
) -> Result<bool, sqlx::Error> {
    let cleared = sqlx::query(
        "DELETE FROM listing_source_domain_moves
         WHERE listing_source_id = $1
           AND from_host = $2
           AND state IN ('SUSPECTED', 'CANDIDATE')",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(from_host)
    .execute(executor)
    .await?;
    Ok(cleared.rows_affected() == 1)
}

/// Records that the product page `url` of `listing_source_id` redirected as `detected` describes,
/// when the scrape circuit did not open on it, so a moved shop whose pages come due one at a time
/// is detected too; `true` when this page makes the move a candidate, because
/// [`EVIDENCE_URLS`] distinct pages, whatever their trailing slash, redirected to the same host
/// within [`EVIDENCE_WINDOW_DAYS`] of the first of them.
/// A candidate from the source's crawl host stands as it is, to the same host or another: one page
/// does not overrule the run of pages that made it. Nothing is recorded once the source left the
/// former host.
pub async fn record_evidence<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
    detected: &DetectedDomainMove,
    url: &Url,
) -> Result<bool, sqlx::Error> {
    let state: Option<String> = sqlx::query_scalar(
        "INSERT INTO listing_source_domain_moves AS m
             (listing_source_id, from_host, to_host, state, evidence_urls, detected_at, updated)
         SELECT listing_source_id, $2, $3,
'SUSPECTED', ARRAY[$4::text], NOW(), NOW()
         FROM listing_sources
         WHERE listing_source_id = $1 AND crawl_host = $2
         FOR SHARE
         ON CONFLICT (listing_source_id) DO UPDATE SET
             from_host = EXCLUDED.from_host,
             to_host = EXCLUDED.to_host,
             state = CASE
                 WHEN m.state = 'SUSPECTED'
                      AND (m.from_host, m.to_host) = (EXCLUDED.from_host, EXCLUDED.to_host)
                      AND m.detected_at > NOW() - make_interval(days => $6)
                      AND cardinality(array(
                          SELECT DISTINCT e FROM unnest(m.evidence_urls || $4::text) AS e
                      )) >= $5
                 THEN 'CANDIDATE'
                 ELSE EXCLUDED.state
             END,
             evidence_urls = CASE
                 WHEN m.state = 'SUSPECTED'
                      AND (m.from_host, m.to_host) = (EXCLUDED.from_host, EXCLUDED.to_host)
                      AND m.detected_at > NOW() - make_interval(days => $6)
                 THEN array(SELECT DISTINCT e FROM unnest(m.evidence_urls || $4::text) AS e ORDER BY e)
                 ELSE EXCLUDED.evidence_urls
             END,
             detected_at = CASE
                 WHEN m.state = 'SUSPECTED'
                      AND (m.from_host, m.to_host) = (EXCLUDED.from_host, EXCLUDED.to_host)
                      AND m.detected_at > NOW() - make_interval(days => $6)
                 THEN m.detected_at
                 ELSE EXCLUDED.detected_at
             END,
             applied_at = NULL,
             updated = NOW()
         WHERE NOT (m.state = 'CANDIDATE' AND m.from_host = EXCLUDED.from_host)
         RETURNING m.state",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(detected.from_host())
    .bind(detected.to_host())
    .bind(CrawledUrl::new(url.clone()).page_spelling().as_str())
    .bind(EVIDENCE_URLS)
    .bind(EVIDENCE_WINDOW_DAYS)
    .fetch_optional(executor)
    .await?;
    Ok(state.as_deref() == Some("CANDIDATE"))
}

/// A domain move [`apply_moves`] applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedDomainMove {
    pub listing_source_id: uuid::Uuid,
    pub from_host: String,
    pub to_host: String,
    pub urls: u64,
    /// URLs left on the former host because their page on the new host is stored already.
    pub urls_left: u64,
    /// Whether the qualification stands: `false` when the `FULL_URL_SEARCH` URL pattern cannot be
    /// carried over ([`moved_pattern_and_exclude`]), so the source is qualified again as on any
    /// other root move.
    pub pattern_moved: bool,
    /// Pending URL pattern reviews the move superseded, because their proposed pattern cannot be
    /// carried over.
    pub reviews_superseded: u64,
}

/// Applies the candidate moves of the sources whose crawl root the scope now moves from the
/// move's former host onto its new one, because an operator pointed the presentation URL there. A
/// move still suspected from fewer pages is not applied: its URLs move one by one by their
/// redirects, as on any root move (`scope`
/// pairs each source with the crawl root the scope gives it). Runs in the scope refresh's
/// transaction, before the move releases the old root. Each source's stored URLs on the former
/// host are carried over to the new root's origin with their captured identity, and their URL
/// failures are cleared; a URL whose page on the new host is stored already, in either
/// trailing-slash spelling, stays and settles by its redirect when next scraped
/// (`docs/crawler/networking.md#destination-policy`). Its review pages and review sample URLs are
/// carried over too, so pages a review rejected stay rejected. A `FULL_URL_SEARCH` URL pattern or
/// exclusion naming the former host names the new one, in the live configuration and in the
/// source's pending URL pattern reviews.
pub async fn apply_moves(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &[(uuid::Uuid, Option<CrawlRoot>)],
) -> Result<Vec<AppliedDomainMove>, sqlx::Error> {
    let roots: HashMap<uuid::Uuid, &Url> = scope
        .iter()
        .filter_map(|(id, root)| root.as_ref().map(|root| (*id, root.url())))
        .collect();
    let (ids, hosts): (Vec<uuid::Uuid>, Vec<Option<String>>) = scope
        .iter()
        .map(|(id, root)| (*id, root.as_ref().map(|root| root.host().to_owned())))
        .unzip();
    let rows = sqlx::query(
        "SELECT m.listing_source_id, m.from_host, m.to_host,
                s.url_pattern, s.url_pattern_exclude, s.url_pattern_matching
         FROM listing_source_domain_moves m
         JOIN listing_sources s USING (listing_source_id)
         JOIN UNNEST($1::uuid[], $2::text[]) AS scope(listing_source_id, crawl_host)
              USING (listing_source_id)
         WHERE m.state = 'CANDIDATE'
           AND s.crawl_host = m.from_host
           AND scope.crawl_host = m.to_host
         FOR UPDATE OF m, s",
    )
    .bind(&ids)
    .bind(&hosts)
    .fetch_all(&mut **transaction)
    .await?;

    let mut applied = Vec::with_capacity(rows.len());
    for row in rows {
        let listing_source_id: uuid::Uuid = row.try_get("listing_source_id")?;
        let from_host: String = row.try_get("from_host")?;
        let to_host: String = row.try_get("to_host")?;
        let Some(new_root) = roots.get(&listing_source_id).copied() else {
            continue;
        };
        let carried = carry_over_urls(transaction, listing_source_id, &from_host, new_root).await?;
        carry_over_review_urls(transaction, listing_source_id, &from_host, new_root).await?;
        let carry_over = CarryOver {
            from_host: &from_host,
            new_root,
            carried: &carried.urls,
        };
        let pattern_moved =
            carry_over_url_pattern(transaction, &row, listing_source_id, &carry_over).await?;
        let reviews_superseded =
            carry_over_url_pattern_reviews(transaction, listing_source_id, &carry_over).await?;
        let (urls, urls_left) = (carried.moved, carried.left);
        sqlx::query(
            "UPDATE listing_source_domain_moves
             SET state = 'APPLIED', applied_at = NOW(), updated = NOW()
             WHERE listing_source_id = $1",
        )
        .bind(listing_source_id)
        .execute(&mut **transaction)
        .await?;
        applied.push(AppliedDomainMove {
            listing_source_id,
            from_host,
            to_host,
            urls,
            urls_left,
            pattern_moved,
            reviews_superseded,
        });
    }
    Ok(applied)
}

/// The stored URLs a domain move carried over.
struct CarriedUrls {
    /// Every stored URL on the former host with the URL on the new root it names, carried or left.
    urls: Vec<(Url, Url)>,
    moved: u64,
    left: u64,
}

async fn carry_over_urls(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: uuid::Uuid,
    from_host: &str,
    new_root: &Url,
) -> Result<CarriedUrls, sqlx::Error> {
    // A captured row first, so of two spellings that land on one page the captured one moves.
    let stored: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT url FROM listing_source_urls WHERE listing_source_id = $1 AND ",
        on_former_host!("url"),
        " ORDER BY last_captured_raw_input_sha256 IS NULL, last_scraped DESC NULLS LAST, url"
    ))
    .bind(listing_source_id)
    .bind(from_host)
    .fetch_all(&mut **transaction)
    .await?;

    let mut pairs = Vec::with_capacity(stored.len());
    let mut spellings = Vec::new();
    let mut urls = Vec::with_capacity(stored.len());
    for old_url in &stored {
        let parsed = parsed_url(old_url)?;
        let Some(new_url) = moved_url(&parsed, from_host, new_root) else {
            continue;
        };
        urls.push((parsed, new_url.clone()));
        let page_spellings = CrawledUrl::new(new_url.clone()).page_spellings();
        spellings.extend(page_spellings.iter().map(|spelling| spelling.to_string()));
        pairs.push((old_url.clone(), new_url, page_spellings));
    }
    let existing: HashSet<String> =
        sqlx::query_scalar("SELECT url FROM listing_source_urls WHERE url = ANY($1::text[])")
            .bind(&spellings)
            .fetch_all(&mut **transaction)
            .await?
            .into_iter()
            .collect();

    let mut taken = HashSet::new();
    let (mut old_urls, mut new_urls) = (Vec::new(), Vec::new());
    for (old_url, new_url, page_spellings) in pairs {
        let page = page_spellings
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if page
            .iter()
            .any(|spelling| existing.contains(spelling) || taken.contains(spelling))
        {
            continue;
        }
        taken.extend(page);
        old_urls.push(old_url);
        new_urls.push(new_url.to_string());
    }
    let carried = sqlx::query(
        "UPDATE listing_source_urls u
         SET url = moved.new_url,
             failure_count = 0,
             last_error_kind = NULL,
             last_error_message = NULL,
             last_status_code = NULL,
             next_retry_at = NULL,
             page_error_streak = 0,
             page_directive_refusal_streak = 0,
             page_directive_refused_since = NULL,
             last_scraped_hash = NULL,
             last_scraped_schema_fingerprint = NULL,
             unsettled_redirect_target = NULL,
             unsettled_redirect_streak = 0,
             schema_review_waited_on = NULL,
             schema_review_wait_streak = 0,
             updated = NOW()
         FROM UNNEST($2::text[], $3::text[]) AS moved(old_url, new_url)
         WHERE u.listing_source_id = $1 AND u.url = moved.old_url",
    )
    .bind(listing_source_id)
    .bind(&old_urls)
    .bind(&new_urls)
    .execute(&mut **transaction)
    .await?
    .rows_affected();
    for repointed in [
        "UPDATE listing_source_urls u SET duplicate_of_url = moved.new_url
         FROM UNNEST($2::text[], $3::text[]) AS moved(old_url, new_url)
         WHERE u.listing_source_id = $1 AND u.duplicate_of_url = moved.old_url",
        "UPDATE listing_source_urls u SET removed_by_redirect_target = moved.new_url
         FROM UNNEST($2::text[], $3::text[]) AS moved(old_url, new_url)
         WHERE u.listing_source_id = $1 AND u.removed_by_redirect_target = moved.old_url",
    ] {
        sqlx::query(repointed)
            .bind(listing_source_id)
            .bind(&old_urls)
            .bind(&new_urls)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(CarriedUrls {
        urls,
        moved: carried,
        left: stored.len() as u64 - carried,
    })
}

/// Carries the URLs of the source's review pages and review URL samples on the former host over
/// to the new root's origin. Rejected pages are recognised by host, so a page an operator rejected
/// as no product page stays rejected after the move.
async fn carry_over_review_urls(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: uuid::Uuid,
    from_host: &str,
    new_root: &Url,
) -> Result<(), sqlx::Error> {
    for (select, update) in [
        (
            concat!(
                "SELECT t.review_page_id, t.url FROM crawler_review_pages t
                 JOIN crawler_reviews r USING (review_id) WHERE r.listing_source_id = $1 AND ",
                on_former_host!("t.url")
            ),
            "UPDATE crawler_review_pages t SET url = moved.new_url
             FROM UNNEST($1::uuid[], $2::text[]) AS moved(row_key, new_url)
             WHERE t.review_page_id = moved.row_key",
        ),
        (
            concat!(
                "SELECT t.review_url_id, t.url FROM crawler_review_urls t
                 JOIN crawler_reviews r USING (review_id) WHERE r.listing_source_id = $1 AND ",
                on_former_host!("t.url")
            ),
            // The redirect the console recorded for the former URL, or its failed fetch, says
            // nothing about the new one, so the console fetches the new URL again.
            "UPDATE crawler_review_urls t
             SET url = moved.new_url, redirect_target = NULL, redirect_checked = NULL,
                 redirect_probe_failed = NULL
             FROM UNNEST($1::uuid[], $2::text[]) AS moved(row_key, new_url)
             WHERE t.review_url_id = moved.row_key",
        ),
    ] {
        let stored: Vec<(uuid::Uuid, String)> = sqlx::query_as(select)
            .bind(listing_source_id)
            .bind(from_host)
            .fetch_all(&mut **transaction)
            .await?;
        let (mut keys, mut new_urls) = (Vec::new(), Vec::new());
        for (row_key, url) in stored {
            if let Some(new_url) = moved_url(&parsed_url(&url)?, from_host, new_root) {
                keys.push(row_key);
                new_urls.push(new_url.to_string());
            }
        }
        sqlx::query(update)
            .bind(&keys)
            .bind(&new_urls)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

/// Carries a `FULL_URL_SEARCH` URL pattern and exclusion over to the new root's host; `false` when
/// they cannot be carried over ([`moved_pattern_and_exclude`]), which leaves both as they were.
async fn carry_over_url_pattern(
    transaction: &mut Transaction<'_, Postgres>,
    row: &sqlx::postgres::PgRow,
    listing_source_id: uuid::Uuid,
    carry_over: &CarryOver<'_>,
) -> Result<bool, sqlx::Error> {
    let pattern: Option<String> = row.try_get("url_pattern")?;
    let exclude: Option<String> = row.try_get("url_pattern_exclude")?;
    let matching = UrlPatternMatching::from_persisted_column(row.try_get("url_pattern_matching")?)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let Some(matching) = matching else {
        return Ok(true);
    };
    let Some((moved_pattern, moved_exclude)) =
        moved_pattern_and_exclude(pattern.as_deref(), exclude.as_deref(), matching, carry_over)
    else {
        return Ok(false);
    };
    if (&moved_pattern, &moved_exclude) == (&pattern, &exclude) {
        return Ok(true);
    }
    sqlx::query(
        "UPDATE listing_sources
         SET url_pattern = $2, url_pattern_exclude = $3, updated = NOW()
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id)
    .bind(moved_pattern)
    .bind(moved_exclude)
    .execute(&mut **transaction)
    .await?;
    Ok(true)
}

/// Carries the candidates of the source's pending URL pattern reviews over to the new root, so a
/// pattern the author proposed for the former host is reviewed for the new one; the number of
/// reviews it superseded instead, because their decision cannot be carried over
/// ([`moved_pattern_and_exclude`]). A candidate that cannot be read stays as it is, which no
/// approval accepts, and is logged.
async fn carry_over_url_pattern_reviews(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: uuid::Uuid,
    carry_over: &CarryOver<'_>,
) -> Result<u64, sqlx::Error> {
    let pending: Vec<(uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT review_id, candidate_payload FROM crawler_reviews
         WHERE listing_source_id = $1 AND artifact_type = 'URL_PATTERN'
           AND status = 'PENDING_REVIEW'
         FOR UPDATE",
    )
    .bind(listing_source_id)
    .fetch_all(&mut **transaction)
    .await?;
    let mut superseded = Vec::new();
    for (review_id, payload) in pending {
        let candidate = match serde_json::from_value::<UrlPatternReviewCandidate>(payload.clone()) {
            Ok(candidate) => candidate,
            Err(error) => {
                tracing::warn!(
                    event = "crawler.domain_move_review_unreadable",
                    listing_source_id = %listing_source_id,
                    review_id = %review_id,
                    error = %error,
                    "left a pending URL pattern review whose candidate cannot be read as it was on a domain move"
                );
                continue;
            }
        };
        let Some(moved) = moved_url_pattern_candidate(&candidate, carry_over) else {
            superseded.push(review_id);
            continue;
        };
        let moved =
            serde_json::to_value(&moved).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        if moved == payload {
            continue;
        }
        sqlx::query(
            "UPDATE crawler_reviews SET candidate_payload = $2, updated = NOW()
             WHERE review_id = $1",
        )
        .bind(review_id)
        .bind(moved)
        .execute(&mut **transaction)
        .await?;
    }
    // The sitemap sections name the former host's sitemaps; the next crawl of the new host records
    // its own (`docs/crawler/extraction-and-review.md#url-pattern-sample-evidence`).
    sqlx::query(
        "UPDATE crawler_reviews SET validation_summary = validation_summary - $2
         WHERE listing_source_id = $1 AND artifact_type = 'URL_PATTERN'
           AND status = 'PENDING_REVIEW' AND jsonb_typeof(validation_summary) = 'object'",
    )
    .bind(listing_source_id)
    .bind(SITEMAP_SECTIONS_KEY)
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "UPDATE crawler_reviews
         SET status = 'SUPERSEDED', reviewer_notes = $2, reviewed = NOW(), updated = NOW()
         WHERE review_id = ANY($1) AND status = 'PENDING_REVIEW'",
    )
    .bind(&superseded)
    .bind(SUPERSEDED_BY_DOMAIN_MOVE)
    .execute(&mut **transaction)
    .await?;
    Ok(superseded.len() as u64)
}

/// Why a domain move superseded a pending URL pattern review.
const SUPERSEDED_BY_DOMAIN_MOVE: &str = "Superseded by the domain move of the ListingSource: the proposed pattern cannot be carried over to the new host so that it takes the moved URLs as it took them before.";
