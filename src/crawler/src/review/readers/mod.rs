//! The review console's read models, built from the crawler-local tables for presentation: the
//! review queue, the ListingSource overview and page, the counts of the first page and the product
//! URLs offered to a schema review. The [review repository](crate::review::repository) loads and
//! persists reviews; these readers only read. The console builds them from that repository, so
//! they read the same database under the same review agents' decision policy.

mod console_overview;
mod held_removals;
mod listing_source_detail;
mod listing_source_overview;
mod persisted_row;
mod qualification_queue;
mod review_queue;
mod source_blockers;
mod source_events;
mod source_metrics;
mod source_product_urls;
mod source_url_totals;

pub use console_overview::ConsoleOverviewReader;
pub use held_removals::HeldRemovalReader;
pub use listing_source_detail::ListingSourceDetailReader;
pub use listing_source_overview::{
    IdentityConflictedSource, IdentityConflicts, ListingSourceOverviewReader, ListingSourceQuery,
};
pub use persisted_row::{PersistedRowFailure, persisted_row_failure};
pub use qualification_queue::{MAX_QUEUED_SOURCES, QualificationQueue, QualificationQueueReader};
pub use review_queue::{ReviewQuery, ReviewQueueReader};
pub use source_events::SourceEventReader;
pub use source_metrics::{HealthCounts, SourceMetrics};
pub use source_product_urls::{MAX_SOURCE_PRODUCT_URLS, SourceProductUrlReader};
pub use source_url_totals::URL_TOTALS_MAX_AGE;
