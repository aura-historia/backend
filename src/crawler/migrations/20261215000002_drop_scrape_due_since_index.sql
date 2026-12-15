-- idx_listing_source_urls_scrape_due_since served the exact count of every due URL across
-- sources (`src/crawler/src/scraper/candidate_service/due_url_count.rs`). The planner never chose
-- it: it ignores the statistics of a partial index's expression and estimated a third of the rows
-- due whatever the bound, and the index held the due URLs of disabled sources as well (#3378). The
-- exact count of a small backlog now reads each scrapable source's range of
-- idx_listing_source_urls_scrape_due instead, so every scrape update stops writing this index.
DROP INDEX idx_listing_source_urls_scrape_due_since;
