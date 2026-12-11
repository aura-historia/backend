-- no-transaction
-- Every event read filters by listing first; no statement reads events by type and time alone.
DROP INDEX CONCURRENTLY IF EXISTS product_listing_events_type_time_idx;
