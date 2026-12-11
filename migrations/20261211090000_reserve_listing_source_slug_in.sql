-- The webapp serves provider pages at /providers/{slug} and its country and region directory at
-- /providers/in/{country}/{region}, so the slug `in` would reach the directory instead of a
-- provider (#3337). New slugs skip it (ListingSourceSlugId::candidates); a ListingSource that
-- already holds it moves to the first free of `in-2`, `in-3` and so on, as a new one would.

-- Taken first, so the migration never upgrades a lock it holds, and it waits for transactions
-- that read the old slug, such as a notification being generated, before anything changes.
LOCK TABLE listing_sources IN ACCESS EXCLUSIVE MODE;

CREATE TEMPORARY TABLE moved_listing_sources (
    listing_source_id uuid PRIMARY KEY,
    listing_source_slug_id text NOT NULL
) ON COMMIT DROP;

WITH moved AS (
    UPDATE listing_sources
    SET listing_source_slug_id = (
            SELECT 'in-' || ordinal
            -- Some ordinal up to the number of sources plus one is free.
            FROM generate_series(2, (SELECT count(*) + 1 FROM listing_sources)::int) AS ordinal
            WHERE NOT EXISTS (
                SELECT 1 FROM listing_sources taken
                WHERE taken.listing_source_slug_id = 'in-' || ordinal
            )
            ORDER BY ordinal
            LIMIT 1
        ),
        version = version + 1,
        updated = aura_advance_updated(updated)
    WHERE listing_source_slug_id = 'in'
    RETURNING listing_source_id, listing_source_slug_id
)
INSERT INTO moved_listing_sources SELECT listing_source_id, listing_source_slug_id FROM moved;

ALTER TABLE listing_sources
    ADD CONSTRAINT listing_sources_listing_source_slug_id_not_reserved
    CHECK (listing_source_slug_id <> 'in');

-- Watchlist and search-filter notifications keep a snapshot of the source's slug for their
-- provider link; those of the moved source follow it. So does the copy of a notification the
-- saved-search digest took when the match joined it; the copy's other values stay as taken.
-- Snapshots of a deleted source keep their slug: there is no provider page to point them at.
-- Without a moved source, the EXISTS guard skips both scans.
UPDATE notifications n
SET payload = jsonb_set(
        n.payload,
        '{snapshot,listing_source_slug_id}',
        to_jsonb(moved.listing_source_slug_id)
    ),
    updated = aura_advance_updated(n.updated)
FROM moved_listing_sources moved
WHERE EXISTS (SELECT 1 FROM moved_listing_sources)
    AND n.payload_version = 1
    AND n.payload->>'type' IN ('WATCHLIST', 'SEARCH_FILTER')
    AND n.payload->'snapshot'->>'listing_source_slug_id' = 'in'
    AND n.payload->'snapshot'->>'listing_source_id' = moved.listing_source_id::text;

UPDATE saved_search_digest_members m
SET snapshot = jsonb_set(
        m.snapshot,
        '{payload,snapshot,listing_source_slug_id}',
        to_jsonb(moved.listing_source_slug_id)
    )
FROM moved_listing_sources moved
WHERE EXISTS (SELECT 1 FROM moved_listing_sources)
    AND (m.snapshot->>'payload_version')::int = 1
    AND m.snapshot->'payload'->'snapshot'->>'listing_source_slug_id' = 'in'
    AND m.snapshot->'payload'->'snapshot'->>'listing_source_id' = moved.listing_source_id::text;
