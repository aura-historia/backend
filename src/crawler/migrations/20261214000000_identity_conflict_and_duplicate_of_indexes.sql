-- The console's identity-conflict report (`identity_conflicts`, every 15 minutes) counts the
-- product URLs in an identity conflict per ListingSource, with the identities they showed and
-- since when. No index held those URLs, so every report read the whole table for the few of its
-- rows in a conflict (#3378). The included columns let the report read this index alone where
-- the table's visibility map allows.
CREATE INDEX idx_listing_source_urls_identity_conflicts
    ON listing_source_urls (listing_source_id)
    INCLUDE (identity_conflict_carried_identity, identity_conflict_since)
    WHERE last_error_kind = 'SourceListingIdConflict'
      AND url_class = 'product'
      AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD');

-- Renaming a stored URL repoints the retirement records of the duplicates that name it: after a
-- scrape's redirect or a spelling adoption or collapse (`repoint_duplicates`), and in a domain
-- move. `idx_listing_source_urls_declared_copy_of` holds only the declared copies, so each repoint
-- read every URL of the ListingSource to change a few (#3378).
CREATE INDEX idx_listing_source_urls_duplicate_of
    ON listing_source_urls (listing_source_id, duplicate_of_url)
    WHERE duplicate_of_url IS NOT NULL;
