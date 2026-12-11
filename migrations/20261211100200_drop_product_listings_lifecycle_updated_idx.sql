-- no-transaction
-- See 20261211100000: an index on `updated` blocks HOT updates.
DROP INDEX CONCURRENTLY IF EXISTS product_listings_lifecycle_updated_idx;
