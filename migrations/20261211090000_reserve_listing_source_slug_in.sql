-- The webapp serves provider pages at /providers/{slug} and its country and region directory at
-- /providers/in/{country}/{region}, so the slug `in` would reach the directory instead of a
-- provider (#3337). New slugs skip it (ListingSourceSlugId::candidates); a ListingSource that
-- already holds it moves to the first free of `in-2`, `in-3` and so on, as a new one would.
UPDATE listing_sources
SET listing_source_slug_id = (
        SELECT 'in-' || ordinal
        FROM generate_series(2, 1000000) AS ordinal
        WHERE NOT EXISTS (
            SELECT 1 FROM listing_sources taken
            WHERE taken.listing_source_slug_id = 'in-' || ordinal
        )
        ORDER BY ordinal
        LIMIT 1
    ),
    version = version + 1,
    updated = aura_advance_updated(updated)
WHERE listing_source_slug_id = 'in';

-- Its lock waits for transactions that read the old slug, such as a notification being generated,
-- so the rewrites below, each with a fresh snapshot, also see what those commit.
ALTER TABLE listing_sources
    ADD CONSTRAINT listing_sources_listing_source_slug_id_not_reserved
    CHECK (listing_source_slug_id <> 'in');

-- Watchlist and search-filter notifications, and the saved-search digest's copies of them, keep a
-- snapshot of the source's slug for their provider link; those of the moved source follow it.
-- Snapshots of a deleted source keep their slug: there is no provider page to point at.
UPDATE notifications n
SET payload = jsonb_set(
        n.payload,
        '{snapshot,listing_source_slug_id}',
        to_jsonb(s.listing_source_slug_id)
    ),
    updated = aura_advance_updated(n.updated)
FROM listing_sources s
WHERE n.payload->>'type' IN ('WATCHLIST', 'SEARCH_FILTER')
    AND n.payload->'snapshot'->>'listing_source_slug_id' = 'in'
    AND n.payload->'snapshot'->>'listing_source_id' = s.listing_source_id::text;

UPDATE saved_search_digest_members m
SET snapshot = jsonb_set(
        m.snapshot,
        '{payload,snapshot,listing_source_slug_id}',
        to_jsonb(s.listing_source_slug_id)
    )
FROM listing_sources s
WHERE m.snapshot->'payload'->'snapshot'->>'listing_source_slug_id' = 'in'
    AND m.snapshot->'payload'->'snapshot'->>'listing_source_id' = s.listing_source_id::text;
