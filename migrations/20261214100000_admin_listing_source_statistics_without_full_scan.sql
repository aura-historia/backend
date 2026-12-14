-- The per-ListingSource statistics of the admin listing-source overview no longer aggregate
-- every ProductListing (#3256). Presence, the newest listing and the listings created in the
-- last 168 hours are looked up per source along the two indexes below, so their cost grows with
-- the sources and the window instead of the catalogue; the listings per source are estimated
-- from a fixed-seed block sample of the table once it is large.

-- The creation index also serves every lookup the plain source index served, which it replaces.
-- The partial index finds whether a source has an active listing without walking its withdrawn
-- ones. Building them blocks listing writes, not reads; a long transaction holding the table
-- fails this after 5 s instead of queueing every writer behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
CREATE INDEX product_listings_listing_source_created_idx
    ON product_listings (listing_source_id, created DESC);
CREATE INDEX product_listings_listing_source_active_idx
    ON product_listings (listing_source_id)
    WHERE lifecycle = 'ACTIVE';
DROP INDEX product_listings_listing_source_id_idx;

-- Both tables are rebuildable read state. Forgetting the calculation makes the overview omit
-- the statistics until the next `ops backend-cleanup` run recalculates them in the new shape.
DELETE FROM admin_listing_source_statistics_calculation;

-- `EXACT` when the estimates of `admin_listing_source_statistics` counted every listing,
-- `SAMPLE` when they were scaled up from a block sample.
ALTER TABLE admin_listing_source_statistics_calculation
    ADD COLUMN listings_per_source_measurement text NOT NULL,
    ADD CONSTRAINT admin_listing_source_statistics_calculation_measurement_check
        CHECK (listings_per_source_measurement IN ('EXACT', 'SAMPLE'));

-- One row per source with at least one listing at `as_of`. `has_active_listings`,
-- `last_listing_created` (the creation time of the source's newest listing) and
-- `listings_created_last_7_days` (listings created in the 168 hours before `as_of`) are exact.
-- The `estimated_` counts are those of the sample scaled up by its inverse sampling fraction,
-- exact for an `EXACT` calculation; `estimated_active_sold_or_unavailable_listings` counts
-- active listings whose availability is SOLD_OUT, UNAVAILABLE or OUT_OF_STOCK. Comparing with
-- 'Infinity' also rejects NaN, which PostgreSQL orders above every number.
DROP TABLE admin_listing_source_statistics;
CREATE TABLE admin_listing_source_statistics (
    listing_source_id uuid PRIMARY KEY
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    has_active_listings boolean NOT NULL,
    last_listing_created timestamptz NOT NULL,
    listings_created_last_7_days bigint NOT NULL,
    estimated_listings double precision NOT NULL,
    estimated_active_listings double precision NOT NULL,
    estimated_active_sold_or_unavailable_listings double precision NOT NULL,
    CONSTRAINT admin_listing_source_statistics_counts_check CHECK (
        listings_created_last_7_days >= 0
        AND estimated_listings < 'Infinity'
        AND estimated_active_listings <= estimated_listings
        AND estimated_active_sold_or_unavailable_listings BETWEEN 0 AND estimated_active_listings
        AND (has_active_listings OR estimated_active_listings = 0)
    )
);
