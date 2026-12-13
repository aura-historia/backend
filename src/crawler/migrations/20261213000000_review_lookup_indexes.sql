-- The scraper and the review writes look up a ListingSource's reviews by artifact type and status,
-- such as the pages its rejected and approved product-schema reviews cover
-- (`src/crawler/src/review/repository/rejected_pages.rs`). Only pending reviews had an index keyed
-- by ListingSource, so every other lookup read every review (#3321).
CREATE INDEX idx_crawler_reviews_source_artifact_status
    ON crawler_reviews (listing_source_id, artifact_type, status);

-- The review agents' hourly cap counts their approvals, rejections and final rounds of the last
-- hour (`agent_decisions_of_the_last_hour`). The index served only approvals and rejections, so
-- since final rounds were counted every check read the whole event trail (#3321).
DROP INDEX idx_crawler_review_events_agent_decisions;
CREATE INDEX idx_crawler_review_events_agent_decisions
    ON crawler_review_events (created)
    WHERE actor IN ('AGENT_AUTHOR', 'AGENT_REVIEWER')
      AND action IN ('APPROVED', 'REJECTED', 'FINAL_ROUND_STARTED');
