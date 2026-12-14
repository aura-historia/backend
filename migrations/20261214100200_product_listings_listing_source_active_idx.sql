-- Whether a source has an active listing, without walking its withdrawn ones, for the admin
-- listing-source statistics (#3256). An index predicate on `lifecycle` makes the updates that
-- change it, withdrawing or reactivating a listing, write every index of the table instead of
-- a HOT update; those are rare next to the content and availability updates that stay HOT.
-- The build blocks listing writes, not reads, for one pass over the table; a long transaction
-- holding the table fails it after 5 s instead of queueing every writer behind it. Deploy
-- again then.
SET LOCAL lock_timeout = '5s';
SET LOCAL maintenance_work_mem = '256MB';
CREATE INDEX product_listings_listing_source_active_idx
    ON product_listings (listing_source_id)
    WHERE lifecycle = 'ACTIVE';
