-- Whether a ListingSource's terms (AGB, terms of use, legal notice) allow the crawler, decided
-- before it is crawled (#3416; docs/crawler/README.md, terms check; docs/provider-eligibility.md,
-- crawl eligibility). Nothing existing changes at once: every source the scope admits now joins
-- the one-off backfill and keeps being crawled until its terms are decided.

ALTER TABLE listing_sources
    DROP CONSTRAINT listing_sources_source_label_check,
    ADD CONSTRAINT listing_sources_source_label_check
        CHECK (source_label IS NULL OR source_label IN (
            'URL_PATTERN_APPROACH_NOT_APPLICABLE', 'PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE',
            'ROBOTS_DISALLOWED', 'TERMS_DISALLOWED', 'SHOP_CLOSED', 'BOT_PROTECTION',
            'JAVASCRIPT_RENDERED', 'LOGIN_REQUIRED', 'AGENTS_UNRESOLVED', 'OTHER',
            'APPROACH_NOT_APPLICABLE'));

ALTER TABLE listing_source_label_events
    DROP CONSTRAINT listing_source_label_events_source_label_check,
    ADD CONSTRAINT listing_source_label_events_source_label_check
        CHECK (source_label IS NULL OR source_label IN (
            'URL_PATTERN_APPROACH_NOT_APPLICABLE', 'PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE',
            'ROBOTS_DISALLOWED', 'TERMS_DISALLOWED', 'SHOP_CLOSED', 'BOT_PROTECTION',
            'JAVASCRIPT_RENDERED', 'LOGIN_REQUIRED', 'AGENTS_UNRESOLVED', 'OTHER',
            'APPROACH_NOT_APPLICABLE'));

ALTER TABLE listing_sources
    ADD COLUMN terms_verdict TEXT
        CHECK (terms_verdict IS NULL OR terms_verdict IN (
            'ALLOWED', 'NO_TERMS', 'DISALLOWED', 'UNDECIDED', 'PARTNER_CONSENT')),
    ADD COLUMN terms_note TEXT
        CHECK (terms_note IS NULL
            OR (btrim(terms_note) <> '' AND char_length(terms_note) <= 500)),
    -- The clause of a DISALLOWED decision, word for word as the terms page shows it.
    ADD COLUMN terms_clause TEXT
        CHECK (terms_clause IS NULL
            OR (btrim(terms_clause) <> '' AND char_length(terms_clause) <= 300)),
    -- The pages that hold the terms the decision read.
    ADD COLUMN terms_urls TEXT[] NOT NULL DEFAULT '{}',
    -- SHA-256 of the normalised text of `terms_urls`, so a recheck tells changed terms from
    -- unchanged ones without an LLM.
    ADD COLUMN terms_fingerprint TEXT
        CHECK (terms_fingerprint IS NULL OR terms_fingerprint ~ '^[0-9a-f]{64}$'),
    ADD COLUMN terms_decided_at TIMESTAMPTZ,
    ADD COLUMN terms_decided_by TEXT
        CHECK (terms_decided_by IS NULL
            OR terms_decided_by IN ('HUMAN', 'AGENT_AUTHOR', 'AGENT_REVIEWER', 'SYSTEM')),
    -- When the text of `terms_urls` was last read and found to be the decided text.
    ADD COLUMN terms_checked_at TIMESTAMPTZ,
    -- When the agents decide the terms again while the decision stands: an agent's UNDECIDED on
    -- the park schedule, NO_TERMS after the recheck interval, terms a recheck could not read at
    -- once. NULL for a decision only a mechanical recheck or a human revisits.
    ADD COLUMN terms_retry_at TIMESTAMPTZ,
    -- The source existed before the terms check did: it is crawled while it waits for its first
    -- terms decision.
    ADD COLUMN terms_backfill BOOLEAN NOT NULL DEFAULT FALSE,
    -- The crawl host the decision was made for: a scope refresh that gives the source another
    -- host clears the decision, since another site's terms were not read, except a partner's
    -- consent and a DISALLOWED decision, which stand until a human acts. NULL for a decision made
    -- while the source had no crawl host, until a refresh gives it one.
    ADD COLUMN terms_crawl_host TEXT,
    ADD CONSTRAINT listing_sources_terms_shape_check CHECK (
        (terms_verdict IS NULL AND terms_note IS NULL AND terms_clause IS NULL
            AND cardinality(terms_urls) = 0 AND terms_fingerprint IS NULL
            AND terms_decided_at IS NULL AND terms_decided_by IS NULL
            AND terms_checked_at IS NULL AND terms_retry_at IS NULL
            AND terms_crawl_host IS NULL)
        OR (terms_verdict IS NOT NULL AND terms_note IS NOT NULL
            AND terms_decided_at IS NOT NULL AND terms_decided_by IS NOT NULL
            AND (terms_clause IS NULL) = (terms_verdict <> 'DISALLOWED')
            AND (terms_fingerprint IS NOT NULL) = (terms_verdict IN ('ALLOWED', 'DISALLOWED'))
            AND (terms_verdict <> 'ALLOWED' OR cardinality(terms_urls) > 0)
            AND (terms_verdict <> 'NO_TERMS' OR cardinality(terms_urls) = 0)));

-- Only the sources the scope admits now join the backfill; one that is out of scope and returns
-- later waits for its terms decision like a new source.
UPDATE listing_sources SET terms_backfill = in_crawl_scope;

-- One row per terms decision (DECIDED), clear (CLEARED) or recheck that found the terms changed
-- (TERMS_CHANGED, which clears the decision), written in the transaction of the change. A row is
-- never updated, and deleted only with its source.
CREATE TABLE listing_source_terms_events (
    event_id           UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    listing_source_id  UUID        NOT NULL
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    event_kind         TEXT        NOT NULL
        CHECK (event_kind IN ('DECIDED', 'CLEARED', 'TERMS_CHANGED')),
    terms_verdict      TEXT        CHECK (terms_verdict IS NULL OR terms_verdict IN (
        'ALLOWED', 'NO_TERMS', 'DISALLOWED', 'UNDECIDED', 'PARTNER_CONSENT')),
    note               TEXT        CHECK (note IS NULL
        OR (btrim(note) <> '' AND char_length(note) <= 500)),
    clause             TEXT,
    terms_urls         TEXT[]      NOT NULL DEFAULT '{}',
    terms_fingerprint  TEXT,
    actor              TEXT        NOT NULL CHECK (
        actor IN ('HUMAN', 'AGENT_AUTHOR', 'AGENT_REVIEWER', 'SYSTEM')),
    occurred_at        TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT listing_source_terms_events_shape_check CHECK (
        (event_kind = 'DECIDED' AND terms_verdict IS NOT NULL AND note IS NOT NULL)
        OR (event_kind <> 'DECIDED' AND terms_verdict IS NULL AND note IS NULL
            AND clause IS NULL))
);

CREATE INDEX idx_listing_source_terms_events_source
    ON listing_source_terms_events (listing_source_id, occurred_at);

-- The decisions the agents' hourly cap counts.
CREATE INDEX idx_listing_source_terms_events_decided
    ON listing_source_terms_events (occurred_at)
    WHERE event_kind = 'DECIDED';

CREATE FUNCTION refuse_listing_source_terms_event_change()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'DELETE' AND pg_trigger_depth() > 1 THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'listing_source_terms_events is append-only';
END;
$$;

CREATE TRIGGER listing_source_terms_events_append_only
    BEFORE UPDATE OR DELETE ON listing_source_terms_events
    FOR EACH ROW
    EXECUTE FUNCTION refuse_listing_source_terms_event_change();

-- The sources that wait for a terms decision, which the agents' queue reads.
CREATE INDEX idx_listing_sources_awaiting_terms
    ON listing_sources (listing_source_id)
    WHERE in_crawl_scope AND terms_verdict IS NULL;
