-- The review cap (#3168): in agent mode the crawler itself (SYSTEM) parks a ListingSource that
-- opened its daily cap of manual schema reviews, with the same expiring labels and schedule as the
-- review agents' parks (docs/crawler/extraction-and-review.md, review cap). Every row stored
-- before stays valid.
ALTER TABLE listing_sources
    DROP CONSTRAINT listing_sources_source_label_retry_check,
    ADD CONSTRAINT listing_sources_source_label_retry_check
        CHECK (source_label_retry_at IS NULL OR COALESCE(source_label IN (
                'BOT_PROTECTION', 'JAVASCRIPT_RENDERED', 'LOGIN_REQUIRED',
                'URL_PATTERN_APPROACH_NOT_APPLICABLE', 'PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE',
                'AGENTS_UNRESOLVED')
            AND source_labelled_by IN ('AGENT_AUTHOR', 'AGENT_REVIEWER', 'SYSTEM'), FALSE));
