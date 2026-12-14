-- product_listings_listing_source_created_idx (20261214100100) serves every lookup by source.
-- The drop needs the table's exclusive lock only for an instant; a long transaction holding
-- the table fails it after 5 s instead of queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
DROP INDEX IF EXISTS product_listings_listing_source_id_idx;
