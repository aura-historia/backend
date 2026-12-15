-- The console reports the product URLs in an identity conflict every 15 minutes
-- (`ListingSourceOverviewReader::identity_conflicts`, docs/crawler/operations.md outcome events).
-- Without this index each report read every URL of every ListingSource for the URLs in a conflict,
-- well under 1 % of them (#3378). Only a URL in a conflict has an entry, so a scrape writes to it
-- only while its page is in one, and the report reads the carried identities and run starts from
-- it alone.
CREATE INDEX idx_listing_source_urls_identity_conflicts
    ON listing_source_urls (listing_source_id)
    INCLUDE (identity_conflict_carried_identity, identity_conflict_since)
    WHERE last_error_kind = 'SourceListingIdConflict'
      AND url_class = 'product'
      AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD');
