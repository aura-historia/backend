-- The withdrawal of a review's no-sold-page record (#3160): the author agent or a human records
-- NO_SOLD_PAGE_WITHDRAWN when the record no longer holds, such as a sold page found since, so the
-- approval guard stops counting it (docs/crawler/extraction-and-review.md, approval guard). The
-- record stays in the trail. Every action persisted before stays valid.
ALTER TABLE crawler_review_events DROP CONSTRAINT crawler_review_events_action_check;
ALTER TABLE crawler_review_events ADD CONSTRAINT crawler_review_events_action_check CHECK (
    action IN (
        'CANDIDATE_EDITED',
        'SCHEMA_FIELD_EDITED',
        'PAGE_ADDED',
        'PAGE_REMOVED',
        'PAGE_MARKED_NOT_PRODUCT',
        'PAGE_NOT_PRODUCT_CLEARED',
        'NO_SOLD_PAGE_RECORDED',
        'NO_SOLD_PAGE_WITHDRAWN',
        'NO_URL_PATTERN_EXCLUSION_RECORDED',
        'REPAIR_REQUESTED',
        'HANDED_TO_HUMAN',
        'FINAL_ROUND_STARTED',
        'APPROVED',
        'REJECTED',
        'RESTORED',
        'REJECTION_REVOKED'
    )
);
