-- Consecutive truncated full crawls that ran out of time with URLs left, stored no new product URL
-- and met fewer than one product page per 100 pages fetched from their frontier, as a crawler
-- trap's continuations do. Once it reaches its escalation count the source waits for an operator
-- (docs/crawler/scheduling-and-retries.md, unproductive truncation).
ALTER TABLE listing_sources
    ADD COLUMN crawl_unproductive_truncation_count INT NOT NULL DEFAULT 0,
    ADD CONSTRAINT listing_sources_crawl_unproductive_truncation_count_check
        CHECK (crawl_unproductive_truncation_count >= 0);
