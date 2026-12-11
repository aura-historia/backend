-- The webapp serves provider pages at /providers/{slug} and its country and region directory at
-- /providers/in/{country}/{region}, so the slug `in` would reach the directory instead of a
-- provider (#3337). New slugs skip it (ListingSourceSlugId::candidates); a ListingSource that
-- already holds it moves to the first free of `in-2`, `in-3` and so on, as a new one would.
-- Watchlist and search-filter notifications keep a snapshot of the source's slug for their
-- provider link, so the snapshots of the moved source follow it.
WITH moved AS (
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
    WHERE listing_source_slug_id = 'in'
    RETURNING listing_source_id, listing_source_slug_id
)
UPDATE notifications
SET payload = jsonb_set(
    payload,
    '{snapshot,listing_source_slug_id}',
    to_jsonb(moved.listing_source_slug_id)
)
FROM moved
WHERE notifications.payload->>'type' IN ('WATCHLIST', 'SEARCH_FILTER')
    AND notifications.payload->'snapshot'->>'listing_source_id' = moved.listing_source_id::text
    AND notifications.payload->'snapshot'->>'listing_source_slug_id' = 'in';

ALTER TABLE listing_sources
    ADD CONSTRAINT listing_sources_listing_source_slug_id_not_reserved
    CHECK (listing_source_slug_id <> 'in');
