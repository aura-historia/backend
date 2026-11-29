-- The admin listing-source overview reads per-ListingSource ProductListing counts from this
-- stored calculation instead of counting the whole catalogue on each request. `ops
-- backend-cleanup` recalculates it about every six hours. Both tables are rebuildable read
-- state derived from product_listings: a recalculation replaces every row, and a ListingSource
-- without listings at that time has no row.

-- One row once the first calculation committed; `as_of` is when its snapshot was taken.
CREATE TABLE admin_listing_source_statistics_calculation (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    as_of timestamptz NOT NULL
);

-- `active_sold_or_unavailable_listings` counts active listings whose availability is SOLD_OUT,
-- UNAVAILABLE or OUT_OF_STOCK; `listings_created_last_7_days` counts listings created in the
-- 168 hours before `as_of`; `last_listing_created` is the creation time of the source's newest
-- listing. Deleting a ListingSource, which needs it to have no listings, removes its stale row.
CREATE TABLE admin_listing_source_statistics (
    listing_source_id uuid PRIMARY KEY
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    listings bigint NOT NULL,
    active_listings bigint NOT NULL,
    active_sold_or_unavailable_listings bigint NOT NULL,
    listings_created_last_7_days bigint NOT NULL,
    last_listing_created timestamptz NOT NULL,
    CONSTRAINT admin_listing_source_statistics_counts_check CHECK (
        listings > 0
        AND active_listings BETWEEN 0 AND listings
        AND active_sold_or_unavailable_listings BETWEEN 0 AND active_listings
        AND listings_created_last_7_days BETWEEN 0 AND listings
    )
);
