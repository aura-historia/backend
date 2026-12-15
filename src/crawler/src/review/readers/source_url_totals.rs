//! The totals of each ListingSource's live product URLs that the
//! [overview](super::listing_source_overview) shows: how many there are, how many failing, held,
//! in a conflict or due, and when they were last scraped. They are the overview's one pass over
//! every product URL. The contract is in `docs/crawler/operations.md` (review service).

/// The URL totals of every ListingSource that has live product URLs, one row per ListingSource,
/// as a parenthesized subquery; `held_removal_kind` is the placeholder the statement binds the
/// error kind of a held removal to. `failing_page_urls` counts the product URLs whose last scrape
/// failed, except those a held removal, an identity conflict or a pending review keeps, which are
/// counted on their own, and `tried_page_urls` those scraped or failing, so a page whose first
/// scrape failed is in both. A URL's identity conflict run is read only while
/// `SourceListingIdConflict` is its last error kind.
pub(super) fn aggregated(held_removal_kind: &str) -> String {
    format!(
        "(
        -- The only pass over every URL: the overview reads each other count of URLs from an
        -- index or from these totals. A time bound is a scalar subquery, which is evaluated
        -- once per read; written inline, `NOW() - INTERVAL` is evaluated for every URL.
        SELECT listing_source_id,
               COUNT(*) AS product_urls,
               COUNT(*) FILTER (WHERE last_error_kind = {held_removal_kind})
                   AS held_removal_urls,
               MAX(last_scraped) FILTER (
                   WHERE last_error_kind IS DISTINCT FROM {held_removal_kind})
                   AS last_successful_scrape,
               MIN(last_scraped) FILTER (WHERE last_error_kind = {held_removal_kind})
                   AS held_since,
               COUNT(*) FILTER (WHERE last_error_kind = 'SourceListingIdConflict')
                   AS identity_conflict_urls,
               MIN(identity_conflict_since) FILTER (
                   WHERE last_error_kind = 'SourceListingIdConflict') AS identity_conflict_since,
               COUNT(*) FILTER (WHERE last_error_kind NOT IN (
                   {held_removal_kind}, 'SourceListingIdConflict', 'PendingSchemaReview'))
                   AS failing_page_urls,
               COUNT(*) FILTER (WHERE last_scraped IS NOT NULL OR last_error_kind NOT IN (
                   {held_removal_kind}, 'SourceListingIdConflict', 'PendingSchemaReview'))
                   AS tried_page_urls,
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
    )"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::model::STALE_AFTER_DAYS;

    #[test]
    fn should_count_pages_overdue_after_the_stale_days() {
        assert!(
            aggregated("$3").contains(&format!(
                "(SELECT NOW() - INTERVAL '{STALE_AFTER_DAYS} days'))\n                   \
                 AS overdue_pages"
            )),
            "the overdue condition names STALE_AFTER_DAYS as a literal"
        );
    }

    #[test]
    fn should_bind_the_held_removal_kind_to_the_placeholder_given() {
        let totals = aggregated("$7");

        assert!(totals.contains("last_error_kind = $7"));
        assert!(!totals.contains("{held_removal_kind}"));
    }
}
