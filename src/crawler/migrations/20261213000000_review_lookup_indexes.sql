-- The scraper and the review writes look up a ListingSource's reviews by artifact type and status,
-- such as the pages its rejected and approved product-schema reviews cover
-- (`src/crawler/src/review/repository/rejected_pages.rs`). Only pending reviews had an index keyed
-- by ListingSource, so every other lookup read every review of that status and type across all
-- ListingSources (#3321).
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

-- The review-event feed reads the events since a time, in time order, for the console and the
-- review agent runner (`review_events.rs`); keyed by review only, the event trail had no order
-- to read it in, so every page of the feed read the whole trail (#3321).
CREATE INDEX idx_crawler_review_events_created
    ON crawler_review_events (created, event_id);
