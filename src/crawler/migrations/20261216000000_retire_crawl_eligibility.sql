-- The admin API sends the crawler only the ListingSources it is meant to crawl (#3374;
-- docs/provider-eligibility.md, crawl eligibility), so the crawler no longer qualifies a source
-- before crawling it, and no label says a shop is not an e-shop or not an antique shop. Both labels
-- are cleared from every source and removed from every history, and the qualification state is
-- dropped: the next scope refresh crawls every source the scope admits that no other label holds
-- back.

-- A source carrying one of the two labels loses it as a clear does, its crawl failure state
-- included, so its next crawl starts afresh.
UPDATE listing_sources
SET source_label = NULL, source_label_note = NULL, source_labelled_at = NULL,
    source_labelled_by = NULL, source_label_retry_at = NULL,
    last_crawl_outcome = NULL, last_crawl_error_kind = NULL,
    crawl_failure_count = 0, crawl_unproductive_truncation_count = 0,
    next_crawl_at = NULL, updated = NOW()
WHERE source_label IN ('NOT_AN_ESHOP', 'NOT_AN_ANTIQUE_SHOP');

-- The history is append-only; this one removal of the two labels' entries bypasses that. A
-- human's entry among them, like a human's qualification decision dropped below, no longer marks
-- where the agents' repair rounds and parks count from, so for the round window after this runs
-- the agents' earlier rounds on such a source's reviews count again. That one-off is accepted:
-- keeping the entries would keep the labels.
ALTER TABLE listing_source_label_events DISABLE TRIGGER listing_source_label_events_append_only;
DELETE FROM listing_source_label_events
WHERE source_label IN ('NOT_AN_ESHOP', 'NOT_AN_ANTIQUE_SHOP');
ALTER TABLE listing_source_label_events ENABLE TRIGGER listing_source_label_events_append_only;

-- A removed label could have replaced an earlier one, so a history can now end in a label its
-- unlabelled source no longer carries: it ends with the crawler's clear instead.
INSERT INTO listing_source_label_events (listing_source_id, event_kind, actor)
SELECT s.listing_source_id, 'CLEARED', 'SYSTEM'
FROM listing_sources s
WHERE s.source_label IS NULL
  AND (SELECT e.event_kind
       FROM listing_source_label_events e
       WHERE e.listing_source_id = s.listing_source_id
       ORDER BY e.occurred_at DESC, e.event_id DESC
       LIMIT 1) = 'LABELLED';

ALTER TABLE listing_sources
    DROP CONSTRAINT listing_sources_source_label_check,
    ADD CONSTRAINT listing_sources_source_label_check
        CHECK (source_label IS NULL OR source_label IN (
            'URL_PATTERN_APPROACH_NOT_APPLICABLE', 'PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE',
            'ROBOTS_DISALLOWED', 'SHOP_CLOSED', 'BOT_PROTECTION', 'JAVASCRIPT_RENDERED',
            'LOGIN_REQUIRED', 'AGENTS_UNRESOLVED', 'OTHER', 'APPROACH_NOT_APPLICABLE'));

ALTER TABLE listing_source_label_events
    DROP CONSTRAINT listing_source_label_events_source_label_check,
    ADD CONSTRAINT listing_source_label_events_source_label_check
        CHECK (source_label IS NULL OR source_label IN (
            'URL_PATTERN_APPROACH_NOT_APPLICABLE', 'PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE',
            'ROBOTS_DISALLOWED', 'SHOP_CLOSED', 'BOT_PROTECTION', 'JAVASCRIPT_RENDERED',
            'LOGIN_REQUIRED', 'AGENTS_UNRESOLVED', 'OTHER', 'APPROACH_NOT_APPLICABLE'));

DROP INDEX idx_listing_sources_awaiting_qualification;
ALTER TABLE listing_sources
    DROP CONSTRAINT listing_sources_qualification_retry_check,
    DROP CONSTRAINT listing_sources_qualification_shape_check,
    DROP COLUMN qualification_retry_at,
    DROP COLUMN qualification_backfill,
    DROP COLUMN qualified_by,
    DROP COLUMN qualified_at,
    DROP COLUMN qualification_note,
    DROP COLUMN qualification;

DROP TABLE listing_source_qualification_events;
DROP FUNCTION refuse_listing_source_qualification_event_change();
