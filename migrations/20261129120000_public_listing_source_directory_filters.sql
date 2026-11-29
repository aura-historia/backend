-- Public ListingSource search filters by type and by where a source is located
-- (docs/geography.md#effective-listing-geography). Browsing one type walks this index in the
-- browse order.
CREATE INDEX listing_sources_type_name_order_idx
    ON listing_sources (listing_source_type, name_search COLLATE "C", listing_source_id);

-- A source is located by the submitted geography of its default location, otherwise by its
-- accepted geocoding. The planner cannot estimate that combination across tables; these
-- statistics let it estimate the submitted part, so a common country walks the browse order and
-- stops after a page while a rare one starts from the location defaults.
CREATE STATISTICS party_locations_submitted_geography_stats
    ON (geography->>'country'), (geography->>'subdivision')
    FROM party_locations;
ANALYZE party_locations;
