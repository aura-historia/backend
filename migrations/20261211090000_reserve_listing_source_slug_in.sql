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
    updated = now()
WHERE listing_source_slug_id = 'in';

ALTER TABLE listing_sources
    ADD CONSTRAINT listing_sources_listing_source_slug_id_not_reserved
    CHECK (listing_source_slug_id <> 'in');
