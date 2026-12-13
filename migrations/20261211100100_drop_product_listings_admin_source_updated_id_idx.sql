-- See 20261211100000: an index on `updated` blocks HOT updates.
-- The drop needs the table's exclusive lock only for an instant; a long transaction holding
-- the table fails it after 5 s instead of queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
DROP INDEX IF EXISTS product_listings_admin_source_updated_id_idx;
