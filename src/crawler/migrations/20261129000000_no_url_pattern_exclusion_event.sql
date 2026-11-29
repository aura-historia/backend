-- The non-product page loop's fallback (#3168): on a review the crawler holds for the loop, the
-- author records NO_URL_PATTERN_EXCLUSION_RECORDED when the review's pages share the URL shape of
-- the shop's products, so no exclusion separates them, and the console admits the agents' verdict
-- that rules them no product pages (docs/crawler/extraction-and-review.md, non-product page loop).
-- Every action persisted before stays valid.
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
