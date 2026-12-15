//! `GET /api/listing_sources`: the operator's ListingSource overview, one window at a time. The
//! contract is in `docs/crawler/operations.md` (review service). Every filter, the search, the
//! order and the count run in SQL over all ListingSources. The first page's numbers are
//! [aggregated](super::source_metrics) from the same rows.

use super::source_blockers::{blocker_columns, evidence_columns, phase_column};
use crate::review::model::{
    AppliedQualification, AppliedSourceLabel, CrawlStateOverview, ListPage, ListWindow,
    ListingSourceOverview, Qualification, ReviewActor, SearchTerm, SortDirection, SourceActivity,
    SourceBlocker, SourceLabel, SourcePhaseFilter, SourceSort, SourceStatus, UrlErrorKindCount,
};
use crate::review::repository::{crawler_review_id_from_uuid, listing_source_id_from_uuid};
use crate::scraper::removal_guard::MASS_REMOVAL_HELD_ERROR_KIND;
use crate::spider::candidate_service::NEEDS_OPERATOR_CRAWL_OUTCOME;
use crate::spider::local_lock::{LocalLockManager, RunningWork, WorkLockScope};
use listing_source_core::ListingSourceId;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use time::OffsetDateTime;

/// Which window of the ListingSource overview to read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListingSourceQuery {
    /// ListingSources whose name or crawl host contains this text.
    pub search: Option<SearchTerm>,
    pub activity: Option<SourceActivity>,
    pub status: Option<SourceStatus>,
    /// ListingSources that carry this label.
    pub label: Option<SourceLabel>,
    /// ListingSources blocked in this phase, or the live ones.
    pub phase: Option<SourcePhaseFilter>,
    /// ListingSources this blocker holds for, as their primary blocker or a secondary one.
    pub blocker: Option<SourceBlocker>,
    /// ListingSources whose primary blocker this is.
    pub primary_blocker: Option<SourceBlocker>,
    pub sort: SourceSort,
    pub direction: SortDirection,
    pub window: ListWindow,
}

/// The crawl-enabled ListingSources whose product URLs are in an identity conflict
/// (`SourceListingIdConflict`), the most conflicted first, and how many there are in all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityConflicts {
    pub sources_total: i64,
    pub urls_total: i64,
    pub sources: Vec<IdentityConflictedSource>,
}

/// One ListingSource with product URLs in an identity conflict.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IdentityConflictedSource {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: Option<String>,
    pub crawl_host: Option<String>,
    pub urls: i64,
    /// The conflicted URLs whose page showed an identity another URL carries, which they record;
    /// the rest are redirects, page identity changes and conflicts recorded before the identity was
    /// kept.
    pub identified_urls: i64,
    /// How many different identities those `identified_urls` showed. The copies of one product in
    /// a shop's other languages share its identity, so a shop in N languages shows at most N − 1
    /// identified URLs per identity; many more is an identity rule that reads a value many
    /// products share, such as a year, and leaves those products uncaptured.
    pub identities: i64,
    /// The earliest start of a current URL's run of identity conflicts.
    #[serde(with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
}

/// The ListingSources with everything the overview shows, computed in SQL for every ListingSource
/// the query may list, up to the filter of an [`OverviewScope`], which ends the `overview` CTE.
/// Binds `$1`, the one ListingSource to read or null for all, `$2`, the crawl outcome that waits
/// for an operator, and `$3`, the error kind of a held removal. A URL's identity conflict run is
/// read only while `SourceListingIdConflict` is its last error kind.
/// `failing_page_urls` counts the product URLs whose last scrape failed, except those a held
/// removal, an identity conflict or a pending review keeps, which are counted on their own, and
/// `tried_page_urls` those scraped or failing, so a page whose first scrape failed is in both.
pub(super) const OVERVIEW_CTES: &str = "WITH first_schema_waits AS NOT MATERIALIZED (
    -- The first product-schema review of a ListingSource without a product schema: the
    -- ListingSource scrapes none of its URLs while it is pending. Not materialized, so the
    -- read of one ListingSource reads only its reviews.
    SELECT pr.listing_source_id, pr.review_id, pr.created
    FROM crawler_reviews pr
    WHERE pr.artifact_type = 'PRODUCT_SCHEMA'
      AND pr.status = 'PENDING_REVIEW'
      AND NOT EXISTS (
          SELECT 1
          FROM listing_source_product_schemas ps
          WHERE ps.listing_source_id = pr.listing_source_id
            AND (jsonb_typeof(ps.product_schema) <> 'array'
                 OR jsonb_array_length(ps.product_schema) > 0)
      )
), url_waits AS NOT MATERIALIZED (
    -- The product URLs that recorded a wait on a review that is still pending, read from
    -- the partial index of waiting URLs instead of from every URL.
    SELECT su.listing_source_id, cr.review_id, cr.created
    FROM listing_source_urls su
    JOIN crawler_reviews cr ON cr.review_id = su.schema_review_waited_on
                           AND cr.status = 'PENDING_REVIEW'
    WHERE su.last_error_kind = 'PendingSchemaReview'
      AND su.url_class = 'product'
      AND su.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
), blocking AS (
    -- The oldest pending review a ListingSource's blocked URLs wait on: a review a
    -- URL recorded as its wait, or the first product-schema review of a ListingSource
    -- without a product schema.
    SELECT DISTINCT ON (listing_source_id) listing_source_id, review_id
    FROM (
        SELECT listing_source_id, review_id, created FROM url_waits
        UNION ALL
        SELECT listing_source_id, review_id, created FROM first_schema_waits
    ) waited_on
    ORDER BY listing_source_id, created, review_id
), overview AS (
    SELECT
        s.listing_source_id,
        s.listing_source_name,
        s.crawl_host,
        s.crawl_enabled,
        s.source_label,
        s.source_label_note,
        s.source_labelled_at,
        s.source_labelled_by,
        s.source_label_retry_at,
        s.qualification_retry_at,
        s.in_crawl_scope,
        s.qualification,
        s.qualification_note,
        s.qualified_at,
        s.qualified_by,
        s.created AS source_created,
        s.updated,
        s.crawl_root_url,
        s.url_pattern_state,
        s.url_pattern_matching,
        s.last_crawled AS last_successful_crawl,
        s.last_complete_crawl_at AS last_complete_crawl,
        EXISTS (
            SELECT 1 FROM listing_source_product_schemas ps
            WHERE ps.listing_source_id = s.listing_source_id
              AND (jsonb_typeof(ps.product_schema) <> 'array'
                   OR jsonb_array_length(ps.product_schema) > 0)
        ) AS has_product_schemas,
        s.last_crawl_outcome IN ('HARD_TIMEOUT_TRUNCATED', 'PAGE_BUDGET_REACHED')
            AS last_run_truncated,
        s.last_crawl_outcome,
        s.last_crawl_outcome IS NOT DISTINCT FROM 'FAILED' AS crawl_failed,
        s.last_crawl_error_kind,
        s.crawl_failure_count,
        s.crawl_truncation_count,
        s.crawl_unproductive_truncation_count,
        s.next_crawl_at,
        s.scrape_failure_streak,
        s.last_scrape_status_code,
        s.last_scrape_error_kind,
        s.scrape_failing_since,
        s.next_scrape_at AS scrape_paused_until,
        s.crawl_rate_limited_until,
        s.last_crawl_run_at,
        u.last_successful_scrape,
        GREATEST(u.last_successful_scrape, s.last_crawl_run_at) AS idle_since,
        COALESCE(u.scraped_1h, 0) AS scraped_1h,
        COALESCE(u.found_24h, 0) AS found_24h,
        COALESCE(u.never_scraped, 0) AS never_scraped,
        COALESCE(u.not_scraped_for_a_day, 0) AS not_scraped_for_a_day,
        COALESCE(u.overdue_pages, 0) AS overdue_pages,
        COALESCE(r.pending_reviews, 0) AS pending_reviews,
        COALESCE(r.pending_url_pattern_reviews, 0) AS pending_url_pattern_reviews,
        COALESCE(u.product_urls, 0) AS product_urls,
        b.blocked_urls,
        CASE WHEN b.blocked_urls > 0 THEN LEAST(w.since, fs.created) END AS blocked_since,
        CASE WHEN b.blocked_urls > 0 THEN bl.review_id END AS blocking_review_id,
        COALESCE(u.held_removal_urls, 0) AS held_removal_urls,
        u.held_since,
        COALESCE(u.identity_conflict_urls, 0) AS identity_conflict_urls,
        COALESCE(u.failing_page_urls, 0) AS failing_page_urls,
        COALESCE(u.tried_page_urls, 0) AS tried_page_urls,
        u.identity_conflict_since,
        COALESCE(u.page_identity_changed_urls, 0) AS page_identity_changed_urls,
        CASE WHEN s.mass_removal_confirmed_until > NOW() THEN s.mass_removal_confirmed_until END
            AS mass_removal_confirmed_until,
        CASE WHEN s.mass_removal_confirmed_until > NOW() THEN s.mass_removal_confirmed_by END
            AS mass_removal_confirmed_by,
        dm.to_host AS domain_move_to_host,
        dm.detected_at AS domain_move_detected_at,
        s.last_crawl_outcome IS NOT DISTINCT FROM $2 AS needs_operator
    FROM listing_sources s
    LEFT JOIN (
        SELECT listing_source_id, COUNT(*) AS pending_reviews,
               COUNT(*) FILTER (WHERE artifact_type = 'URL_PATTERN') AS pending_url_pattern_reviews
        FROM crawler_reviews
        WHERE status = 'PENDING_REVIEW'
        GROUP BY listing_source_id
    ) r ON r.listing_source_id = s.listing_source_id
    LEFT JOIN (
        -- The only pass over every URL: the overview reads each other count of URLs from an
        -- index or from these totals. A time bound is a scalar subquery, which is evaluated
        -- once per read; written inline, `NOW() - INTERVAL` is evaluated for every URL.
        SELECT listing_source_id,
               COUNT(*) AS product_urls,
               COUNT(*) FILTER (WHERE last_error_kind = $3) AS held_removal_urls,
               MAX(last_scraped) FILTER (WHERE last_error_kind IS DISTINCT FROM $3)
                   AS last_successful_scrape,
               MIN(last_scraped) FILTER (WHERE last_error_kind = $3) AS held_since,
               COUNT(*) FILTER (WHERE last_error_kind = 'SourceListingIdConflict')
                   AS identity_conflict_urls,
               MIN(identity_conflict_since) FILTER (
                   WHERE last_error_kind = 'SourceListingIdConflict') AS identity_conflict_since,
               COUNT(*) FILTER (WHERE last_error_kind NOT IN (
                   $3, 'SourceListingIdConflict', 'PendingSchemaReview')) AS failing_page_urls,
               COUNT(*) FILTER (WHERE last_scraped IS NOT NULL OR last_error_kind NOT IN (
                   $3, 'SourceListingIdConflict', 'PendingSchemaReview')) AS tried_page_urls,
               COUNT(*) FILTER (WHERE page_identity_changed_at > (SELECT NOW() - INTERVAL '7 days'))
                   AS page_identity_changed_urls,
               COUNT(*) FILTER (WHERE last_scraped > (SELECT NOW() - INTERVAL '1 hour'))
                   AS scraped_1h,
               COUNT(*) FILTER (WHERE created > (SELECT NOW() - INTERVAL '24 hours'))
                   AS found_24h,
               COUNT(*) FILTER (WHERE last_scraped IS NULL) AS never_scraped,
               COUNT(*) FILTER (WHERE last_scraped <= (SELECT NOW() - INTERVAL '1 day'))
                   AS not_scraped_for_a_day,
               COUNT(*) FILTER (WHERE last_scraped <= (SELECT NOW() - INTERVAL '3 days'))
                   AS overdue_pages
        FROM listing_source_urls
        WHERE url_class = 'product'
          AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
        GROUP BY listing_source_id
    ) u ON u.listing_source_id = s.listing_source_id
    LEFT JOIN (
        SELECT listing_source_id, COUNT(*) AS urls, MIN(created) AS since
        FROM url_waits
        GROUP BY listing_source_id
    ) w ON w.listing_source_id = s.listing_source_id
    LEFT JOIN (
        SELECT listing_source_id, MIN(created) AS created
        FROM first_schema_waits
        GROUP BY listing_source_id
    ) fs ON fs.listing_source_id = s.listing_source_id
    CROSS JOIN LATERAL (
        -- Every product URL of a ListingSource waiting on its first product schema is
        -- blocked, otherwise the product URLs that recorded a wait.
        SELECT CASE WHEN fs.listing_source_id IS NULL THEN COALESCE(w.urls, 0)
                    ELSE COALESCE(u.product_urls, 0)
               END AS blocked_urls
    ) b
    LEFT JOIN blocking bl ON bl.listing_source_id = s.listing_source_id
    LEFT JOIN listing_source_domain_moves dm
        ON dm.listing_source_id = s.listing_source_id
       AND dm.state = 'CANDIDATE' AND dm.from_host = s.crawl_host
";

/// Which ListingSources the [overview rows](OVERVIEW_CTES) cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OverviewScope {
    AllSources,
    OneSource(ListingSourceId),
}

impl OverviewScope {
    /// `$1` of [`Self::ctes`]: the one ListingSource, or null for all.
    pub(super) fn listing_source_id(self) -> Option<uuid::Uuid> {
        match self {
            Self::AllSources => None,
            Self::OneSource(listing_source_id) => Some(*listing_source_id.as_uuid()),
        }
    }

    /// [`OVERVIEW_CTES`] restricted to this scope, with the `overview` CTE left open. One
    /// ListingSource is a plain equality, which Postgres carries into every per-source aggregate,
    /// so its read takes only that source's URLs and reviews. Written as `$1 IS NULL OR …`, as
    /// both scopes once shared it, the filter could not reach the aggregates under the generic
    /// plan Postgres caches for a prepared statement, and a source's page aggregated every URL
    /// (#3378).
    pub(super) fn ctes(self) -> String {
        let filter = match self {
            Self::AllSources => "$1::uuid IS NULL",
            Self::OneSource(_) => "s.listing_source_id = $1",
        };
        format!("{OVERVIEW_CTES}    WHERE {filter}\n")
    }
}

/// Reads the ListingSource overview of the console.
#[derive(Clone)]
pub struct ListingSourceOverviewReader {
    pool: PgPool,
    work_locks: Arc<LocalLockManager>,
}

impl ListingSourceOverviewReader {
    /// A reader that reports no running work, as a console without a crawler in its process has.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            work_locks: Arc::new(LocalLockManager::new()),
        }
    }

    /// This reader reporting the crawler's running work from `work_locks`, the lock manager the
    /// spider and scraper of this process hold their work locks in.
    pub fn with_work_locks(self, work_locks: Arc<LocalLockManager>) -> Self {
        Self { work_locks, ..self }
    }

    pub(super) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// How many ListingSources this process holds a `scope` work lock on right now.
    pub(super) fn running_count(&self, scope: WorkLockScope) -> i64 {
        let running = self
            .work_locks
            .running_work()
            .iter()
            .filter(|work| work.scope == scope)
            .count();
        i64::try_from(running).unwrap_or(i64::MAX)
    }

    /// The window of ListingSources `query` asks for, with how many match it in all. The rows
    /// leave out the URL error kinds, which [`Self::find_listing_source`] adds.
    pub async fn list_listing_sources(
        &self,
        query: &ListingSourceQuery,
    ) -> Result<ListPage<ListingSourceOverview>, sqlx::Error> {
        let (rows, total) = self
            .read_overviews(query, OverviewScope::AllSources)
            .await?;
        Ok(ListPage::new(rows, total, query.window))
    }

    /// The overview of `listing_source_id` with its URL error kinds, or `None` when no such
    /// ListingSource exists.
    pub async fn find_listing_source(
        &self,
        listing_source_id: ListingSourceId,
    ) -> Result<Option<ListingSourceOverview>, sqlx::Error> {
        let (mut rows, _) = self
            .read_overviews(
                &ListingSourceQuery::default(),
                OverviewScope::OneSource(listing_source_id),
            )
            .await?;
        let Some(mut overview) = rows.pop() else {
            return Ok(None);
        };
        overview.url_error_kinds = self
            .list_url_error_kinds(&[*listing_source_id.as_uuid()])
            .await?
            .remove(listing_source_id.as_uuid())
            .unwrap_or_default();
        Ok(Some(overview))
    }

    /// The crawl-enabled ListingSources with product URLs in an identity conflict, at most
    /// `limit` of them, the most conflicted first.
    pub async fn identity_conflicts(&self, limit: i64) -> Result<IdentityConflicts, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT s.listing_source_id, s.listing_source_name, s.crawl_host,
                    COUNT(*) AS urls,
                    COUNT(su.identity_conflict_carried_identity) AS identified_urls,
                    COUNT(DISTINCT su.identity_conflict_carried_identity) AS identities,
                    MIN(su.identity_conflict_since) AS since,
                    COUNT(*) OVER () AS sources_total,
                    (SUM(COUNT(*)) OVER ())::BIGINT AS urls_total
             FROM listing_source_urls su
             JOIN listing_sources s ON s.listing_source_id = su.listing_source_id
             WHERE s.crawl_enabled
               AND su.url_class = 'product'
               AND su.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND su.last_error_kind = 'SourceListingIdConflict'
             GROUP BY s.listing_source_id, s.listing_source_name, s.crawl_host
             ORDER BY urls DESC, s.listing_source_id
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let mut conflicts = IdentityConflicts {
            sources_total: 0,
            urls_total: 0,
            sources: Vec::with_capacity(rows.len()),
        };
        for row in &rows {
            conflicts.sources_total = row.try_get("sources_total")?;
            conflicts.urls_total = row.try_get("urls_total")?;
            conflicts.sources.push(IdentityConflictedSource {
                listing_source_id: listing_source_id_from_uuid(row.try_get("listing_source_id")?)?,
                listing_source_name: row.try_get("listing_source_name")?,
                crawl_host: row.try_get("crawl_host")?,
                urls: row.try_get("urls")?,
                identified_urls: row.try_get("identified_urls")?,
                identities: row.try_get("identities")?,
                since: row.try_get("since")?,
            });
        }
        Ok(conflicts)
    }

    /// The overviews `query` asks for within `scope` and how many ListingSources match it in all.
    async fn read_overviews(
        &self,
        query: &ListingSourceQuery,
        scope: OverviewScope,
    ) -> Result<(Vec<ListingSourceOverview>, i64), sqlx::Error> {
        let running = self.work_locks.running_work();
        let running_ids = |scope| {
            running
                .iter()
                .filter(|work| work.scope == scope)
                .map(|work| uuid::Uuid::from(work.listing_source_id))
                .collect::<Vec<_>>()
        };
        let now = OffsetDateTime::now_utc();
        let rows = sqlx::query(sqlx::AssertSqlSafe(overview_page_sql(
            scope,
            query.sort,
            query.direction,
        )))
        .bind(scope.listing_source_id())
        .bind(NEEDS_OPERATOR_CRAWL_OUTCOME)
        .bind(MASS_REMOVAL_HELD_ERROR_KIND)
        .bind(running_ids(WorkLockScope::Spider))
        .bind(running_ids(WorkLockScope::Scraper))
        .bind(query.search.as_ref().map(SearchTerm::contains_pattern))
        .bind(query.activity.map(activity_name))
        .bind(query.status.map(status_name))
        .bind(i64::try_from(query.window.offset()).unwrap_or(i64::MAX))
        .bind(i64::try_from(query.window.limit()).unwrap_or(i64::MAX))
        .bind(query.label.map(SourceLabel::as_str))
        .bind(query.phase.map(phase_filter_name))
        .bind(query.blocker.map(SourceBlocker::as_str))
        .bind(query.primary_blocker.map(SourceBlocker::as_str))
        .fetch_all(&self.pool)
        .await?;

        let Some(total) = rows.first().map(|row| row.try_get("total")).transpose()? else {
            return Err(sqlx::Error::RowNotFound);
        };
        let mut listing_sources = Vec::with_capacity(rows.len());
        for row in &rows {
            if row
                .try_get::<Option<uuid::Uuid>, _>("listing_source_id")?
                .is_some()
            {
                listing_sources.push(overview_of_row(row, &running, now)?);
            }
        }
        Ok((listing_sources, total))
    }

    /// The last error kinds of the product URLs per ListingSource with their URL counts, the most
    /// frequent first.
    async fn list_url_error_kinds(
        &self,
        listing_source_ids: &[uuid::Uuid],
    ) -> Result<HashMap<uuid::Uuid, Vec<UrlErrorKindCount>>, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT listing_source_id, last_error_kind, COUNT(*) AS url_count
             FROM listing_source_urls
             WHERE listing_source_id = ANY($1)
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_error_kind IS NOT NULL
             GROUP BY listing_source_id, last_error_kind
             ORDER BY url_count DESC, last_error_kind",
        )
        .bind(listing_source_ids)
        .fetch_all(&self.pool)
        .await?;
        let mut by_listing_source: HashMap<uuid::Uuid, Vec<UrlErrorKindCount>> = HashMap::new();
        for row in rows {
            by_listing_source
                .entry(row.try_get("listing_source_id")?)
                .or_default()
                .push(UrlErrorKindCount {
                    kind: row.try_get("last_error_kind")?,
                    count: row.try_get("url_count")?,
                });
        }
        Ok(by_listing_source)
    }
}

fn activity_name(activity: SourceActivity) -> &'static str {
    match activity {
        SourceActivity::Crawling => "crawling",
        SourceActivity::Scraping => "scraping",
        SourceActivity::Idle => "idle",
    }
}

fn status_name(status: SourceStatus) -> &'static str {
    match status {
        SourceStatus::NeedsAttention => "needs_attention",
        SourceStatus::Healthy => "healthy",
        SourceStatus::Disabled => "disabled",
        SourceStatus::Labelled => "labelled",
        SourceStatus::Unqualified => "unqualified",
        SourceStatus::Qualified => "qualified",
        SourceStatus::Disqualified => "disqualified",
        SourceStatus::QualificationNeedsHuman => "qualification_needs_human",
        SourceStatus::Parked => "parked",
        SourceStatus::CrawlFailing => "crawl_failing",
        SourceStatus::CrawlNeedsOperator => "crawl_needs_operator",
        SourceStatus::Blocked => "blocked",
        SourceStatus::Failing => "failing",
        SourceStatus::Held => "held",
        SourceStatus::IdentityConflict => "identity_conflict",
        SourceStatus::Stale => "stale",
        SourceStatus::RateLimited => "rate_limited",
        SourceStatus::ScrapePaused => "scrape_paused",
        SourceStatus::Truncated => "truncated",
        SourceStatus::InScope => "in_scope",
        SourceStatus::CrawlEnabled => "crawl_enabled",
        SourceStatus::WithSchema => "with_schema",
    }
}

/// The query value of `phase`, as [`ranked_select`] names a row's phase, or `passed`.
fn phase_filter_name(filter: SourcePhaseFilter) -> &'static str {
    match filter {
        SourcePhaseFilter::BlockedIn(phase) => phase.as_str(),
        SourcePhaseFilter::Passed => "passed",
    }
}

/// The overview rows with whether each needs attention: a crawl-enabled ListingSource whose last
/// crawl failed or waits for an operator, with blocked URLs, a scrape failure streak, held
/// removals, URLs in an identity conflict or a candidate domain move; and whether it is stale
/// ([`SourceStatus::Stale`], after [`STALE_AFTER_DAYS`](crate::review::model::STALE_AFTER_DAYS)).
/// A source whose crawl waits for an operator is idle by design and needs attention for it, so
/// it is not stale. Each row carries its `blockers`, its primary `blocker` and its `phase`
/// ([`source_blockers`](super::source_blockers)), null while it is live.
pub(super) fn ranked_select() -> &'static str {
    static RANKED_SELECT: LazyLock<String> = LazyLock::new(|| {
        format!(
            "SELECT blocked.*, {phase}
         FROM (
             SELECT judged.*, {blockers}
             FROM (
                 SELECT overview.*,
                        crawl_enabled AND (crawl_failed OR needs_operator OR blocked_urls > 0
                                           OR scrape_failure_streak > 0
                                           OR held_removal_urls > 0
                                           OR identity_conflict_urls > 0
                                           OR domain_move_to_host IS NOT NULL) AS needs_attention,
                        crawl_enabled AND NOT needs_operator
                            AND COALESCE(idle_since, source_created) < NOW() - INTERVAL '3 days'
                            AS stale,
                        {evidence}
                 FROM overview
             ) judged
         ) blocked",
            phase = phase_column(),
            blockers = blocker_columns(),
            evidence = evidence_columns(),
        )
    });
    &RANKED_SELECT
}

/// The ListingSources of `scope` filtered, ranked by `sort` in `direction`, and one window of
/// them. Binds `$1` to `$3` of [`OVERVIEW_CTES`], `$4` and `$5`, the ListingSources the spider
/// and the scraper of this process work right now, `$6`, the `ILIKE` pattern of the name or host
/// or null, `$7`, the activity filter or null, `$8`, the status filter or null, `$9`, the rows to
/// skip, `$10`, the most rows to answer, `$11`, the label filter or null, `$12`, the phase filter
/// or null, `$13`, the blocker filter or null, and `$14`, the primary blocker filter or null.
/// Every row carries the total; an empty window is one row with the total and no ListingSource.
///
/// The SQL is assembled from static fragments only, chosen by `scope`, `sort` and `direction`,
/// never from request text.
fn overview_page_sql(scope: OverviewScope, sort: SourceSort, direction: SortDirection) -> String {
    format!(
        "{ctes}
         ), ranked AS ({ranked}),
         matching AS (
             SELECT * FROM ranked
             WHERE ($6::text IS NULL
                    OR listing_source_name ILIKE $6
                    OR crawl_host ILIKE $6)
               AND ($7::text IS NULL
                    OR ($7 = 'crawling' AND listing_source_id = ANY($4))
                    OR ($7 = 'scraping' AND listing_source_id = ANY($5))
                    OR ($7 = 'idle' AND NOT listing_source_id = ANY($4)
                                    AND NOT listing_source_id = ANY($5)))
               AND ($8::text IS NULL
                    OR ($8 = 'needs_attention' AND needs_attention)
                    OR ($8 = 'healthy' AND crawl_enabled AND NOT needs_attention)
                    OR ($8 = 'disabled' AND NOT crawl_enabled AND source_label IS NULL)
                    OR ($8 = 'labelled' AND source_label IS NOT NULL)
                    OR ($8 = 'unqualified' AND in_crawl_scope AND qualification IS NULL)
                    OR ($8 = 'qualified' AND qualification = 'QUALIFIED')
                    OR ($8 = 'disqualified' AND qualification = 'DISQUALIFIED')
                    OR ($8 = 'qualification_needs_human' AND qualification = 'NEEDS_HUMAN')
                    OR ($8 = 'parked' AND (source_label_retry_at IS NOT NULL
                                           OR qualification_retry_at IS NOT NULL))
                    OR ($8 = 'crawl_failing' AND crawl_enabled AND crawl_failed)
                    OR ($8 = 'crawl_needs_operator' AND crawl_enabled AND needs_operator)
                    OR ($8 = 'blocked' AND crawl_enabled AND blocked_urls > 0)
                    OR ($8 = 'failing' AND crawl_enabled AND scrape_failure_streak > 0)
                    OR ($8 = 'held' AND crawl_enabled AND held_removal_urls > 0)
                    OR ($8 = 'identity_conflict' AND crawl_enabled
                        AND identity_conflict_urls > 0)
                    OR ($8 = 'stale' AND stale)
                    OR ($8 = 'rate_limited' AND crawl_enabled
                        AND crawl_rate_limited_until > NOW())
                    OR ($8 = 'scrape_paused' AND crawl_enabled AND scrape_paused_until > NOW())
                    OR ($8 = 'truncated' AND crawl_enabled AND last_run_truncated)
                    OR ($8 = 'in_scope' AND in_crawl_scope)
                    OR ($8 = 'crawl_enabled' AND crawl_enabled)
                    OR ($8 = 'with_schema' AND crawl_enabled AND has_product_schemas))
               AND ($11::text IS NULL OR source_label = $11)
               AND ($12::text IS NULL
                    OR ($12 = 'passed' AND blocker IS NULL)
                    OR phase = $12)
               AND ($13::text IS NULL OR $13 = ANY(blockers))
               AND ($14::text IS NULL OR blocker = $14)
         ), ordered AS (
             SELECT matching.*, ROW_NUMBER() OVER (ORDER BY {order}) AS position FROM matching
         )
         SELECT t.total, p.*
         FROM (SELECT COUNT(*) AS total FROM matching) t
         LEFT JOIN (SELECT * FROM ordered WHERE position > $9 AND position <= $9 + $10) p ON TRUE
         ORDER BY p.position",
        ctes = scope.ctes(),
        ranked = ranked_select(),
        order = order_by(sort, direction),
    )
}

/// The `ORDER BY` list of `sort` in `direction`: every key in that direction, nulls last, the
/// ListingSource id last. `Attention` follows the console's grouping of the table by each source's
/// primary status, so every group is one run of rows: crawl-enabled sources first and labelled ones
/// last; among the disabled ones, those whose qualification waits for a human, then those that wait
/// for their qualification, then the others; among the crawl-enabled ones the conditions in the
/// console's order of severity (crawl waits for an operator, last crawl failed, candidate domain
/// move, scrape failure streak, blocked URLs, identity conflicts, held removals), then those never scraped before the
/// healthy ones; within a group the longest scrape failure streaks, the most pending reviews and
/// the most recently updated first.
pub(super) fn order_by(sort: SourceSort, direction: SortDirection) -> String {
    let keys: &[&str] = match sort {
        SourceSort::Attention => &[
            "crawl_enabled",
            "(source_label IS NULL)",
            "(NOT crawl_enabled AND qualification IS NOT DISTINCT FROM 'NEEDS_HUMAN')",
            "(NOT crawl_enabled AND in_crawl_scope AND qualification IS NULL)",
            "needs_operator",
            "crawl_failed",
            "(domain_move_to_host IS NOT NULL)",
            "(scrape_failure_streak > 0)",
            "(blocked_urls > 0)",
            "(identity_conflict_urls > 0)",
            "(held_removal_urls > 0)",
            "(last_successful_scrape IS NULL)",
            "scrape_failure_streak",
            "pending_reviews",
            "updated",
        ],
        SourceSort::Name => &["lower(listing_source_name)"],
        SourceSort::PendingReviews => &["pending_reviews"],
        SourceSort::LastSuccessfulScrape => &["last_successful_scrape"],
        SourceSort::NextCrawlAt => &["next_crawl_at"],
        SourceSort::IdleSince => &["COALESCE(idle_since, source_created)"],
    };
    let direction = direction.sql();
    keys.iter()
        .map(|key| format!("{key} {direction} NULLS LAST"))
        .chain(["listing_source_id".to_owned()])
        .collect::<Vec<_>>()
        .join(", ")
}

/// The overview `row` of the page query holds, with the work `running` at `now`.
fn overview_of_row(
    row: &PgRow,
    running: &[RunningWork],
    now: OffsetDateTime,
) -> Result<ListingSourceOverview, sqlx::Error> {
    let listing_source_id =
        listing_source_id_from_uuid(row.try_get::<uuid::Uuid, _>("listing_source_id")?)?;
    let blocker = row
        .try_get::<Option<String>, _>("blocker")?
        .map(|name| persisted_blocker(&name))
        .transpose()?;
    Ok(ListingSourceOverview {
        listing_source_id,
        listing_source_name: row.try_get("listing_source_name")?,
        crawl_enabled: row.try_get("crawl_enabled")?,
        source_label: applied_source_label(row)?,
        in_crawl_scope: row.try_get("in_crawl_scope")?,
        qualification: applied_qualification(row)?,
        crawl_root_url: row.try_get("crawl_root_url")?,
        last_successful_crawl: row.try_get("last_successful_crawl")?,
        last_complete_crawl: row.try_get("last_complete_crawl")?,
        last_successful_scrape: row.try_get("last_successful_scrape")?,
        idle_since: row.try_get("idle_since")?,
        pending_reviews: row.try_get("pending_reviews")?,
        product_urls: row.try_get("product_urls")?,
        blocked_urls: row.try_get("blocked_urls")?,
        blocked_since: row.try_get("blocked_since")?,
        blocking_review_id: row
            .try_get::<Option<uuid::Uuid>, _>("blocking_review_id")?
            .map(crawler_review_id_from_uuid)
            .transpose()?,
        held_removal_urls: row.try_get("held_removal_urls")?,
        held_since: row.try_get("held_since")?,
        identity_conflict_urls: row.try_get("identity_conflict_urls")?,
        identity_conflict_since: row.try_get("identity_conflict_since")?,
        page_identity_changed_urls: row.try_get("page_identity_changed_urls")?,
        mass_removal_confirmed_until: row.try_get("mass_removal_confirmed_until")?,
        mass_removal_confirmed_by: persisted_actor(
            "mass_removal_confirmed_by",
            row.try_get("mass_removal_confirmed_by")?,
        )?,
        domain_move_to_host: row.try_get("domain_move_to_host")?,
        domain_move_detected_at: row.try_get("domain_move_detected_at")?,
        url_error_kinds: Vec::new(),
        phase: blocker.map(SourceBlocker::phase),
        blocker,
        blockers: row
            .try_get::<Vec<String>, _>("blockers")?
            .iter()
            .map(|name| persisted_blocker(name))
            .collect::<Result<_, _>>()?,
        parked_blocker: row
            .try_get::<Option<String>, _>("parked_blocker")?
            .map(|name| persisted_blocker(&name))
            .transpose()?,
        crawling_since: running_since(running, WorkLockScope::Spider, listing_source_id, now),
        scraping_since: running_since(running, WorkLockScope::Scraper, listing_source_id, now),
        crawl_state: CrawlStateOverview {
            last_crawl_outcome: row.try_get("last_crawl_outcome")?,
            last_crawl_error_kind: row.try_get("last_crawl_error_kind")?,
            crawl_failure_count: row.try_get("crawl_failure_count")?,
            crawl_truncation_count: row.try_get("crawl_truncation_count")?,
            crawl_unproductive_truncation_count: row
                .try_get("crawl_unproductive_truncation_count")?,
            next_crawl_at: row.try_get("next_crawl_at")?,
            scrape_failure_streak: row.try_get("scrape_failure_streak")?,
            last_scrape_status_code: row.try_get("last_scrape_status_code")?,
            last_scrape_error_kind: row.try_get("last_scrape_error_kind")?,
            scrape_failing_since: row.try_get("scrape_failing_since")?,
            scrape_paused_until: row.try_get("scrape_paused_until")?,
        },
    })
}

/// When the `scope` component acquired its work lock on the source, as wall-clock time, or `None`
/// while it holds none.
fn running_since(
    running: &[RunningWork],
    scope: WorkLockScope,
    listing_source_id: ListingSourceId,
    now: OffsetDateTime,
) -> Option<OffsetDateTime> {
    running
        .iter()
        .find(|work| work.scope == scope && work.listing_source_id == listing_source_id)
        .map(|work| now - work.since.elapsed())
}

/// The blocker a row's SQL named; an unknown name fails, so the console never shows a blocker it
/// cannot name.
fn persisted_blocker(name: &str) -> Result<SourceBlocker, sqlx::Error> {
    SourceBlocker::from_name(name)
        .ok_or_else(|| sqlx::Error::Decode(format!("unknown source blocker `{name}`").into()))
}

/// The actor the persisted `column` names; an unknown name fails, so the console never shows a
/// decision it cannot attribute.
fn persisted_actor(column: &str, name: Option<String>) -> Result<Option<ReviewActor>, sqlx::Error> {
    name.map(|name| {
        ReviewActor::from_persisted(&name).ok_or_else(|| {
            sqlx::Error::Decode(format!("invalid persisted {column} `{name}`").into())
        })
    })
    .transpose()
}

/// The label the row's source carries; an unknown label or actor, or a label without its time
/// or actor, fails, so the console never shows a label it cannot read whole.
fn applied_source_label(row: &PgRow) -> Result<Option<AppliedSourceLabel>, sqlx::Error> {
    let Some(name) = row.try_get::<Option<String>, _>("source_label")? else {
        return Ok(None);
    };
    let label = SourceLabel::from_persisted(&name).ok_or_else(|| {
        sqlx::Error::Decode(format!("invalid persisted source_label `{name}`").into())
    })?;
    let labelled_by = persisted_actor("source_labelled_by", row.try_get("source_labelled_by")?)?
        .ok_or_else(|| sqlx::Error::Decode("source_label without source_labelled_by".into()))?;
    let labelled_at = row
        .try_get::<Option<OffsetDateTime>, _>("source_labelled_at")?
        .ok_or_else(|| sqlx::Error::Decode("source_label without source_labelled_at".into()))?;
    Ok(Some(AppliedSourceLabel {
        label,
        note: row.try_get("source_label_note")?,
        labelled_at,
        labelled_by,
        retry_at: row.try_get("source_label_retry_at")?,
    }))
}

/// The qualification the row's source carries; an unknown qualification or actor, or one without
/// its note, time or actor, fails, so the console never shows a decision it cannot read whole.
fn applied_qualification(row: &PgRow) -> Result<Option<AppliedQualification>, sqlx::Error> {
    let Some(name) = row.try_get::<Option<String>, _>("qualification")? else {
        return Ok(None);
    };
    let missing =
        |column: &str| sqlx::Error::Decode(format!("qualification without {column}").into());
    Ok(Some(AppliedQualification {
        qualification: Qualification::from_persisted(&name).ok_or_else(|| {
            sqlx::Error::Decode(format!("invalid persisted qualification `{name}`").into())
        })?,
        note: row
            .try_get::<Option<String>, _>("qualification_note")?
            .ok_or_else(|| missing("qualification_note"))?,
        qualified_at: row
            .try_get::<Option<OffsetDateTime>, _>("qualified_at")?
            .ok_or_else(|| missing("qualified_at"))?,
        qualified_by: persisted_actor("qualified_by", row.try_get("qualified_by")?)?
            .ok_or_else(|| missing("qualified_by"))?,
        retry_at: row.try_get("qualification_retry_at")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::STALE_AFTER_DAYS;
    use crate::spider::candidate_service::FAILED_CRAWL_OUTCOME;

    #[test]
    fn should_count_a_time_truncated_or_page_bounded_run_as_truncated() {
        use crate::spider::discovery::website_spider::CrawlCompletion;
        for completion in [
            CrawlCompletion::HardTimeoutTruncated,
            CrawlCompletion::PageBudgetReached,
        ] {
            assert!(
                OVERVIEW_CTES.contains(&format!("'{completion}'")),
                "{completion} is named as a truncated outcome"
            );
        }
    }

    #[test]
    fn should_select_failed_crawls_by_the_persisted_failed_outcome() {
        assert!(
            OVERVIEW_CTES.contains(&format!("IS NOT DISTINCT FROM '{FAILED_CRAWL_OUTCOME}'")),
            "the overview SQL names the failed outcome as a literal"
        );
    }

    #[test]
    fn should_count_pages_overdue_after_the_stale_days() {
        assert!(
            OVERVIEW_CTES.contains(&format!(
                "(SELECT NOW() - INTERVAL '{STALE_AFTER_DAYS} days'))\n                   AS overdue_pages"
            )),
            "the overdue condition names STALE_AFTER_DAYS as a literal"
        );
    }

    #[test]
    fn should_rank_sources_stale_after_the_stale_days() {
        assert!(
            ranked_select().contains(&format!(
                "COALESCE(idle_since, source_created) < NOW() - INTERVAL '{STALE_AFTER_DAYS} days'"
            )),
            "the stale condition names STALE_AFTER_DAYS as a literal"
        );
    }

    #[test]
    fn should_name_every_phase_as_the_list_accepts_it() {
        use crate::review::model::QueryValue;
        let ranked = ranked_select();
        for (name, filter) in SourcePhaseFilter::VALUES {
            assert_eq!(phase_filter_name(*filter), *name);
            if let SourcePhaseFilter::BlockedIn(_) = filter {
                assert!(ranked.contains(&format!("'{name}'")), "{name}");
            }
        }
    }

    #[test]
    fn should_restrict_one_source_by_equality_alone() {
        let ctes = OverviewScope::OneSource(ListingSourceId::new()).ctes();

        assert!(ctes.ends_with("WHERE s.listing_source_id = $1\n"), "{ctes}");
        assert!(!ctes.contains("IS NULL OR s.listing_source_id"));
    }

    #[test]
    fn should_refuse_a_blocker_it_does_not_know() {
        assert!(persisted_blocker("moved_away").is_err());
        assert_eq!(
            persisted_blocker("rate_limited").ok(),
            Some(SourceBlocker::RateLimited)
        );
    }
}
