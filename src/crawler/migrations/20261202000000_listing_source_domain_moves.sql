-- A ListingSource whose shop moved to another domain (docs/crawler/README.md, domain moves). A
-- product page that redirects to the same page on another host is evidence of a move (SUSPECTED);
-- evidence from enough distinct pages, or the scrape circuit that opens on a run of them, makes
-- the move a CANDIDATE for an operator. Once the operator points the source's presentation URL at
-- the new host, the scope refresh that moves the crawl root there carries the stored URLs over
-- (APPLIED). One row per source: a move to another host replaces it.
CREATE TABLE listing_source_domain_moves (
    listing_source_id UUID PRIMARY KEY
        REFERENCES listing_sources (listing_source_id) ON DELETE CASCADE,
    -- Crawl hosts, without one leading `www.`.
    from_host TEXT NOT NULL,
    to_host TEXT NOT NULL,
    state TEXT NOT NULL,
    -- The distinct pages seen redirecting while the move is SUSPECTED.
    evidence_urls TEXT[] NOT NULL DEFAULT '{}',
    detected_at TIMESTAMPTZ NOT NULL,
    applied_at TIMESTAMPTZ,
    updated TIMESTAMPTZ NOT NULL,
    CONSTRAINT listing_source_domain_moves_state_known CHECK (
        state IN ('SUSPECTED', 'CANDIDATE', 'APPLIED')
    ),
    CONSTRAINT listing_source_domain_moves_hosts_differ CHECK (from_host <> to_host),
    CONSTRAINT listing_source_domain_moves_applied_shape CHECK (
        (state = 'APPLIED') = (applied_at IS NOT NULL)
    )
);
