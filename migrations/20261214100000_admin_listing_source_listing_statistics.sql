-- The per-ListingSource statistics of the admin listing-source overview no longer aggregate
-- every ProductListing (#3256). Presence, the newest listing and the listings created in the
-- last 168 hours are looked up per source along its indexes, so their cost grows with the
-- sources and the window; the listings per source are estimated from a fixed-seed block sample
-- of the table once it is large. Both tables are rebuildable read state derived from
-- product_listings, which `ops backend-cleanup` recalculates about every six hours: a
-- recalculation replaces every row, and a ListingSource without listings has no row.
--
-- They replace admin_listing_source_statistics and its calculation, which earlier releases
-- still read and write; a later release drops those.

-- One row once the first calculation committed; `as_of` is when its snapshot was taken.
-- `listings_per_source_measurement` is `EXACT` when the estimates counted every listing and
-- `SAMPLE` when they were scaled up from a block sample.
CREATE TABLE admin_listing_source_listing_statistics_calculation (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    as_of timestamptz NOT NULL,
    listings_per_source_measurement text NOT NULL,
    CONSTRAINT admin_listing_source_listing_statistics_calculation_measurement_check
        CHECK (listings_per_source_measurement IN ('EXACT', 'SAMPLE'))
);

-- `has_active_listings`, `last_listing_created` (the creation time of the source's newest
-- listing) and `listings_created_last_7_days` (listings created in the 168 hours before
-- `as_of`) are exact. The `estimated_` counts are the source's listings in the sample scaled
-- up by the inverse sampling fraction and rounded, exact in an `EXACT` calculation;
-- `estimated_active_sold_or_unavailable_listings` counts active listings whose availability is
-- SOLD_OUT, UNAVAILABLE or OUT_OF_STOCK. Deleting a ListingSource, which needs it to have no
-- listings, removes its stale row.
CREATE TABLE admin_listing_source_listing_statistics (
    listing_source_id uuid PRIMARY KEY
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    has_active_listings boolean NOT NULL,
    last_listing_created timestamptz NOT NULL,
    listings_created_last_7_days bigint NOT NULL,
    estimated_listings bigint NOT NULL,
    estimated_active_listings bigint NOT NULL,
    estimated_active_sold_or_unavailable_listings bigint NOT NULL,
    CONSTRAINT admin_listing_source_listing_statistics_counts_check CHECK (
        listings_created_last_7_days >= 0
        AND estimated_active_listings <= estimated_listings
        AND estimated_active_sold_or_unavailable_listings BETWEEN 0 AND estimated_active_listings
        AND (has_active_listings OR estimated_active_listings = 0)
    )
);
