//! `GET /api/listing-sources/{id}`: one ListingSource with the live URL pattern, product schemas
//! and removed-page templates it crawls and scrapes by. The contract is in
//! `docs/crawler/operations.md` (review service).

use super::ListingSourceOverviewReader;
use crate::review::model::{
    AppliedTerms, FAILING_URL_EXAMPLES, FAILING_URL_MESSAGE_CHARS, FailingUrl, ListingSourceDetail,
    NonProductLoopHold, ReviewActor, SourceLabel, SourceLabelEvent, SourceLabelEventKind,
    TermsEvent, TermsEventKind, TermsVerdict, UrlPatternOverview,
};
use crate::review::repository::{crawler_review_id_from_uuid, non_product_loop_hold_event};
use crate::scraper::css_selector::product_schema::decode_stored_product_schemas;
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::scraper::removal_guard::MASS_REMOVAL_HELD_ERROR_KIND;
use crate::spider::classification::product_url_pattern::{
    ProductUrlPatternError, UrlPatternMatching,
};
use listing_source_core::ListingSourceId;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

/// Reads the page of one ListingSource.
#[derive(Clone)]
pub struct ListingSourceDetailReader {
    pool: PgPool,
    overviews: ListingSourceOverviewReader,
}

/// The live configuration of a ListingSource and the latest approvals of its artifacts, in one
/// read. An approval is the latest one by the time it was reviewed; it is the live one unless a
/// live edit or a restore replaced it since. Binds `$1`, the ListingSource.
const LIVE_CONFIGURATION: &str = "
    SELECT s.url_pattern_state, s.url_pattern, s.url_pattern_exclude, s.url_pattern_matching,
           s.url_pattern_requires_product_markup, s.url_pattern_listing_rows,
           s.url_pattern_product_page_selector,
           ps.product_schema, ps.updated AS schemas_updated,
           rp.removed_page_schema,
           pattern_review.review_id AS pattern_review_id,
           pattern_review.reviewed AS pattern_approved_at,
           (SELECT e.actor FROM crawler_review_events e
            WHERE e.review_id = pattern_review.review_id AND e.action = 'APPROVED'
            ORDER BY e.created DESC, e.event_id DESC
            LIMIT 1) AS pattern_approved_by,
           schema_review.review_id AS schema_review_id
    FROM listing_sources s
    LEFT JOIN listing_source_product_schemas ps ON ps.listing_source_id = s.listing_source_id
    LEFT JOIN listing_source_removed_page_schemas rp ON rp.listing_source_id = s.listing_source_id
    LEFT JOIN LATERAL (
        SELECT review_id, reviewed FROM crawler_reviews
        WHERE listing_source_id = s.listing_source_id
          AND artifact_type = 'URL_PATTERN' AND status = 'APPROVED'
        ORDER BY reviewed DESC NULLS LAST, review_id DESC
        LIMIT 1
    ) pattern_review ON TRUE
    LEFT JOIN LATERAL (
        SELECT review_id FROM crawler_reviews
        WHERE listing_source_id = s.listing_source_id
          AND artifact_type = 'PRODUCT_SCHEMA' AND status = 'APPROVED'
        ORDER BY reviewed DESC NULLS LAST, review_id DESC
        LIMIT 1
    ) schema_review ON TRUE
    WHERE s.listing_source_id = $1";

/// The product URLs of a ListingSource whose last scrape failed, the most repeated failures
/// first. A page that waits for a review, a removal the guard holds or a missing value is no
/// scrape failure; the overview reports those. Binds `$1`, the ListingSource, `$2`, the error
/// kind of a held removal, `$3`, the most URLs and `$4`, the longest message in characters.
const FAILING_URLS: &str = "
    SELECT url, last_error_kind, last_status_code, failure_count, next_retry_at,
           left(last_error_message, $4) AS error_message
    FROM listing_source_urls
    WHERE listing_source_id = $1
      AND url_class = 'product'
      AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
      AND failure_count > 0
      AND last_error_kind IS NOT NULL
      AND last_error_kind NOT IN ('PendingSchemaReview', 'MissingRequiredValue', $2)
    ORDER BY failure_count DESC, updated DESC, url
    LIMIT $3";

/// The latest non-product page loop hold of a ListingSource's pending product-schema review that
/// no human answered yet. Binds `$1`, the ListingSource.
const NON_PRODUCT_LOOP_HOLD: &str = concat!(
    "SELECT r.review_id, e.created AS held_since, e.notes
     FROM crawler_reviews r
     JOIN crawler_review_events e ON e.review_id = r.review_id
     WHERE r.listing_source_id = $1
       AND r.artifact_type = 'PRODUCT_SCHEMA' AND r.status = 'PENDING_REVIEW'
       AND ",
    non_product_loop_hold_event!(),
    " ORDER BY e.created DESC, e.event_id DESC
     LIMIT 1"
);

/// The label history of a ListingSource, oldest first. Binds `$1`, the ListingSource.
const LABEL_HISTORY: &str = "
    SELECT event_kind, source_label, source_label_note, actor, occurred_at
    FROM listing_source_label_events
    WHERE listing_source_id = $1
    ORDER BY occurred_at, event_id";

/// The terms decision of a ListingSource, a row without one when it has none. Binds `$1`, the
/// ListingSource.
const TERMS_DECISION: &str = "
    SELECT terms_verdict, terms_note, terms_clause, terms_urls, terms_decided_at,
           terms_decided_by, terms_checked_at, terms_retry_at
    FROM listing_sources
    WHERE listing_source_id = $1 AND terms_verdict IS NOT NULL";

/// The terms history of a ListingSource, oldest first. Binds `$1`, the ListingSource.
const TERMS_HISTORY: &str = "
    SELECT event_kind, terms_verdict, note, clause, terms_urls, actor, occurred_at
    FROM listing_source_terms_events
    WHERE listing_source_id = $1
    ORDER BY occurred_at, event_id";

/// The label and terms histories of a ListingSource, oldest first, and its terms decision.
struct SourceHistories {
    labels: Vec<SourceLabelEvent>,
    terms: Option<AppliedTerms>,
    terms_events: Vec<TermsEvent>,
}

impl ListingSourceDetailReader {
    pub fn new(overviews: ListingSourceOverviewReader) -> Self {
        Self {
            pool: overviews.pool().clone(),
            overviews,
        }
    }

    /// The page of `listing_source_id`, or `None` when no such ListingSource exists. A stored
    /// schema or template that does not read as one fails the page instead of showing something
    /// else.
    pub async fn find_listing_source(
        &self,
        listing_source_id: ListingSourceId,
    ) -> Result<Option<ListingSourceDetail>, sqlx::Error> {
        let Some(overview) = self
            .overviews
            .find_listing_source(listing_source_id)
            .await?
        else {
            return Ok(None);
        };
        let row = sqlx::query(LIVE_CONFIGURATION)
            .bind(listing_source_id.as_uuid())
            .fetch_one(&self.pool)
            .await?;
        let failing_urls = sqlx::query(FAILING_URLS)
            .bind(listing_source_id.as_uuid())
            .bind(MASS_REMOVAL_HELD_ERROR_KIND)
            .bind(FAILING_URL_EXAMPLES)
            .bind(FAILING_URL_MESSAGE_CHARS)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(failing_url_of_row)
            .collect::<Result<Vec<_>, _>>()?;
        let label_history = sqlx::query(LABEL_HISTORY)
            .bind(listing_source_id.as_uuid())
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(label_event_of_row)
            .collect::<Result<Vec<_>, _>>()?;
        let terms = sqlx::query(TERMS_DECISION)
            .bind(listing_source_id.as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(applied_terms_of_row)
            .transpose()?;
        let terms_events = sqlx::query(TERMS_HISTORY)
            .bind(listing_source_id.as_uuid())
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(terms_event_of_row)
            .collect::<Result<Vec<_>, _>>()?;
        let non_product_loop_hold = sqlx::query(NON_PRODUCT_LOOP_HOLD)
            .bind(listing_source_id.as_uuid())
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(non_product_loop_hold_of_row)
            .transpose()?;
        Ok(Some(detail_of_row(
            overview,
            &row,
            failing_urls,
            SourceHistories {
                labels: label_history,
                terms,
                terms_events,
            },
            non_product_loop_hold,
        )?))
    }
}

/// One entry of the label history; a kind, label or actor no entry may carry fails the read.
fn label_event_of_row(row: &PgRow) -> Result<SourceLabelEvent, sqlx::Error> {
    let kind: String = row.try_get("event_kind")?;
    let label = row
        .try_get::<Option<String>, _>("source_label")?
        .map(|name| {
            SourceLabel::from_persisted(&name)
                .ok_or_else(|| invalid_persisted("source_label", &name))
        })
        .transpose()?;
    let actor: String = row.try_get("actor")?;
    Ok(SourceLabelEvent {
        event: SourceLabelEventKind::from_persisted(&kind)
            .ok_or_else(|| invalid_persisted("event_kind", &kind))?,
        label,
        note: row.try_get("source_label_note")?,
        actor: ReviewActor::from_persisted(&actor)
            .ok_or_else(|| invalid_persisted("actor", &actor))?,
        occurred_at: row.try_get("occurred_at")?,
    })
}

/// The read failure of a persisted `column` holding `value`, which no stored row may hold.
fn invalid_persisted(column: &str, value: &str) -> sqlx::Error {
    sqlx::Error::Decode(format!("invalid persisted {column} `{value}`").into())
}

fn persisted_terms_verdict(name: &str) -> Result<TermsVerdict, sqlx::Error> {
    TermsVerdict::from_persisted(name).ok_or_else(|| invalid_persisted("terms_verdict", name))
}

fn persisted_actor(name: &str) -> Result<ReviewActor, sqlx::Error> {
    ReviewActor::from_persisted(name).ok_or_else(|| invalid_persisted("actor", name))
}

/// The terms decision of the row; a verdict or actor none has fails the read.
fn applied_terms_of_row(row: &PgRow) -> Result<AppliedTerms, sqlx::Error> {
    let verdict: String = row.try_get("terms_verdict")?;
    let decided_by: String = row.try_get("terms_decided_by")?;
    Ok(AppliedTerms {
        verdict: persisted_terms_verdict(&verdict)?,
        note: row.try_get("terms_note")?,
        clause: row.try_get("terms_clause")?,
        terms_urls: row.try_get("terms_urls")?,
        decided_at: row.try_get("terms_decided_at")?,
        decided_by: persisted_actor(&decided_by)?,
        checked_at: row.try_get("terms_checked_at")?,
        retry_at: row.try_get("terms_retry_at")?,
    })
}

/// One entry of the terms history; a kind, verdict or actor no entry may carry fails the read.
fn terms_event_of_row(row: &PgRow) -> Result<TermsEvent, sqlx::Error> {
    let kind: String = row.try_get("event_kind")?;
    let actor: String = row.try_get("actor")?;
    Ok(TermsEvent {
        event: TermsEventKind::from_persisted(&kind)
            .ok_or_else(|| invalid_persisted("event_kind", &kind))?,
        verdict: row
            .try_get::<Option<String>, _>("terms_verdict")?
            .map(|name| persisted_terms_verdict(&name))
            .transpose()?,
        note: row.try_get("note")?,
        clause: row.try_get("clause")?,
        terms_urls: row.try_get("terms_urls")?,
        actor: persisted_actor(&actor)?,
        occurred_at: row.try_get("occurred_at")?,
    })
}

fn non_product_loop_hold_of_row(row: &PgRow) -> Result<NonProductLoopHold, sqlx::Error> {
    Ok(NonProductLoopHold {
        review_id: crawler_review_id_from_uuid(row.try_get("review_id")?)?,
        held_since: row.try_get("held_since")?,
        note: row.try_get("notes")?,
    })
}

fn failing_url_of_row(row: &PgRow) -> Result<FailingUrl, sqlx::Error> {
    Ok(FailingUrl {
        url: row.try_get("url")?,
        error_kind: row.try_get("last_error_kind")?,
        status_code: row.try_get("last_status_code")?,
        failure_count: row.try_get("failure_count")?,
        error_message: row.try_get("error_message")?,
        next_retry_at: row.try_get("next_retry_at")?,
    })
}

fn detail_of_row(
    overview: crate::review::model::ListingSourceOverview,
    row: &PgRow,
    failing_urls: Vec<FailingUrl>,
    histories: SourceHistories,
    non_product_loop_hold: Option<NonProductLoopHold>,
) -> Result<ListingSourceDetail, sqlx::Error> {
    let decode = |source: serde_json::Error| sqlx::Error::Decode(Box::new(source));
    let url_pattern = row
        .try_get::<Option<String>, _>("url_pattern")?
        .map(|value| {
            Ok::<_, sqlx::Error>(UrlPatternOverview {
                value,
                exclude: row.try_get("url_pattern_exclude")?,
                matching: UrlPatternMatching::from_persisted_column(
                    row.try_get::<Option<&str>, _>("url_pattern_matching")?,
                )
                .and_then(|matching| matching.ok_or(ProductUrlPatternError::MissingMatching))
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
                requires_product_markup: row.try_get("url_pattern_requires_product_markup")?,
                listing_rows:
                    crate::spider::classification::listing_rows::listing_rows_from_persisted(
                        row.try_get("url_pattern_listing_rows")?,
                    )
                    .map_err(decode)?,
                product_page_selector: row
                    .try_get::<Option<String>, _>("url_pattern_product_page_selector")?
                    .map(
                        crate::spider::classification::product_page_selector::ProductPageSelector::new,
                    )
                    .transpose()
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
                approved_review_id: row
                    .try_get::<Option<uuid::Uuid>, _>("pattern_review_id")?
                    .map(crawler_review_id_from_uuid)
                    .transpose()?,
                approved_at: row.try_get("pattern_approved_at")?,
                approved_by: row
                    .try_get::<Option<String>, _>("pattern_approved_by")?
                    .map(|name| {
                        ReviewActor::from_persisted(&name).ok_or_else(|| {
                            sqlx::Error::Decode(format!("invalid persisted actor `{name}`").into())
                        })
                    })
                    .transpose()?,
            })
        })
        .transpose()?;
    let product_schemas = row
        .try_get::<Option<serde_json::Value>, _>("product_schema")?
        .map(decode_stored_product_schemas)
        .transpose()
        .map_err(decode)?
        .unwrap_or_default();
    let removed_page_schemas = row
        .try_get::<Option<serde_json::Value>, _>("removed_page_schema")?
        .map(serde_json::from_value::<Vec<RemovedPageSchema>>)
        .transpose()
        .map_err(decode)?
        .unwrap_or_default();
    Ok(ListingSourceDetail {
        overview,
        url_pattern,
        product_schemas,
        removed_page_schemas,
        live_schema_review_id: row
            .try_get::<Option<uuid::Uuid>, _>("schema_review_id")?
            .map(crawler_review_id_from_uuid)
            .transpose()?,
        live_schemas_since: row.try_get("schemas_updated")?,
        failing_urls,
        label_history: histories.labels,
        terms: histories.terms,
        terms_history: histories.terms_events,
        non_product_loop_hold,
    })
}
