//! `GET /api/listing-sources/{id}`: one ListingSource with the live configuration it crawls and
//! scrapes by. The contract is in `docs/crawler/operations.md` (review service).

use super::ListingSourceOverview;
use super::{AppliedTerms, ReviewActor, SourceLabelEvent, TermsEvent};
use crate::CrawlerReviewId;
use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::spider::classification::product_url_pattern::UrlPatternMatching;
use serde::Serialize;
use time::OffsetDateTime;

/// A ListingSource as its own console page shows it: its overview row and its live configuration.
#[derive(Debug, Serialize)]
pub struct ListingSourceDetail {
    #[serde(flatten)]
    pub overview: ListingSourceOverview,
    /// The live URL pattern; `None` while the ListingSource has none, undecided or decided to
    /// have no pattern.
    pub url_pattern: Option<UrlPatternOverview>,
    /// The live product schemas the scraper extracts with, in the order it applies them.
    pub product_schemas: Vec<ProductCssSelectorSchema>,
    /// The live removed-page templates.
    pub removed_page_schemas: Vec<RemovedPageSchema>,
    /// The latest approved product-schema review, which the live schemas come from unless a live
    /// edit or restore replaced them; `None` without one.
    pub live_schema_review_id: Option<CrawlerReviewId>,
    /// When the live schemas were last stored; `None` while none are.
    #[serde(with = "time::serde::rfc3339::option")]
    pub live_schemas_since: Option<OffsetDateTime>,
    /// Product URLs whose last scrape failed, the most repeated failures first, as examples of
    /// why the source fails to scrape; at most [`FAILING_URL_EXAMPLES`].
    pub failing_urls: Vec<FailingUrl>,
    /// Every label the ListingSource was given or lost, oldest first.
    pub label_history: Vec<SourceLabelEvent>,
    /// Whether the ListingSource's terms allow the crawler, as decided; `None` while it waits for
    /// its terms check (`docs/crawler/README.md#terms-check`).
    pub terms: Option<AppliedTerms>,
    /// Every terms decision, clear and changed recheck of the ListingSource, oldest first.
    pub terms_history: Vec<TermsEvent>,
    /// The pending product-schema review the crawler handed to a human because the source's URL
    /// pattern likely takes non-product pages; `None` while no such hold waits.
    pub non_product_loop_hold: Option<NonProductLoopHold>,
}

/// A pending product-schema review the crawler's non-product page loop guard handed to a human
/// (`docs/crawler/extraction-and-review.md`, non-product page loop), which no human answered yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NonProductLoopHold {
    pub review_id: CrawlerReviewId,
    #[serde(with = "time::serde::rfc3339")]
    pub held_since: OffsetDateTime,
    /// The hand-over's note: the pages that closed the loop and what to do.
    pub note: Option<String>,
}

/// How many failing product URLs the page shows as examples.
pub const FAILING_URL_EXAMPLES: i64 = 3;

/// The longest error message the page carries, in characters.
pub const FAILING_URL_MESSAGE_CHARS: i32 = 200;

/// A product URL whose last scrape failed, as the URL's row records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailingUrl {
    pub url: String,
    pub error_kind: String,
    pub status_code: Option<i32>,
    /// Failed scrapes in a row.
    pub failure_count: i32,
    /// The stored error message, cut to [`FAILING_URL_MESSAGE_CHARS`] characters.
    pub error_message: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_retry_at: Option<OffsetDateTime>,
}

/// The live URL pattern of a ListingSource: what the spider classifies product URLs by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UrlPatternOverview {
    /// The regex a product URL matches.
    pub value: String,
    /// The regex that takes a URL out of the pattern's matches; `None` without one.
    pub exclude: Option<String>,
    /// What the pattern and its exclusion are matched against.
    pub matching: UrlPatternMatching,
    /// Whether the scraper keeps only the pages the pattern takes whose structured data describes
    /// one product.
    pub requires_product_markup: bool,
    /// How the listing pages the pattern takes show their items as rows; `None` without a rule.
    pub listing_rows: Option<crate::spider::classification::listing_rows::ListingRows>,
    /// The selector only the product pages the pattern takes match, of which the scraper keeps
    /// only those; `None` without one.
    pub product_page_selector:
        Option<crate::spider::classification::product_page_selector::ProductPageSelector>,
    /// The latest approved URL-pattern review, with when and by whom it was approved; `None`
    /// when no approval is recorded.
    pub approved_review_id: Option<CrawlerReviewId>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub approved_at: Option<OffsetDateTime>,
    pub approved_by: Option<ReviewActor>,
}
