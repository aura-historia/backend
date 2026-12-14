-- A source's newest listing and its listings created in a window, read from the index alone
-- by the admin listing-source statistics (#3256). It also serves every lookup by source that
-- product_listings_listing_source_id_idx served, which a later migration drops.
-- `created` never changes, so the index costs no HOT update. The build blocks listing writes,
-- not reads, for one pass over the table; a long transaction holding the table fails it after
-- 5 s instead of queueing every writer behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
SET LOCAL maintenance_work_mem = '256MB';
CREATE INDEX product_listings_listing_source_created_idx
    ON product_listings (listing_source_id, created DESC);
