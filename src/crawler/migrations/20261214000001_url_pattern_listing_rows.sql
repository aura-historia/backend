-- The listing-row rule of a ListingSource's live product URL pattern, for a shop whose items have
-- no page of their own but are rows of listing pages (#3272): `{ "row": <css>, "key": <row key> }`.
-- The pattern takes the listing pages, and each row with a key is an item whose URL is the
-- listing page's with the key in the `aura-row` query parameter. A rule exists only with a
-- pattern (docs/crawler/extraction-and-review.md#listing-rows).
ALTER TABLE listing_sources
    ADD COLUMN url_pattern_listing_rows JSONB,
    ADD CONSTRAINT listing_sources_url_pattern_listing_rows_check CHECK (
        url_pattern_listing_rows IS NULL OR url_pattern_state = 'MATCHED'
    );
