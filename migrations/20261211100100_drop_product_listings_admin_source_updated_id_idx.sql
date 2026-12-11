-- no-transaction
-- See 20261211100000: an index on `updated` blocks HOT updates.
DROP INDEX CONCURRENTLY IF EXISTS product_listings_admin_source_updated_id_idx;
