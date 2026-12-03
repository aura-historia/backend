-- A product URL captured under the hash of its URL, because its page showed no identity then,
-- carries the identity its page shows now (docs/crawler/scheduling-and-retries.md, captured
-- identity), so the scraper's carrier lookups and the release of identity conflicts also find a
-- carrier by `last_extracted_source_listing_id`. Without this index each lookup reads every URL of
-- the ListingSource.
CREATE INDEX idx_listing_source_urls_page_identity
    ON listing_source_urls (listing_source_id, last_extracted_source_listing_id)
    WHERE last_extracted_source_listing_id IS NOT NULL;
