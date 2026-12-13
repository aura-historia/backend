-- Every event read filters by listing first; no statement reads events by type and time alone.
-- The drop needs the table's exclusive lock only for an instant; a long transaction holding
-- the table fails it after 5 s instead of queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
DROP INDEX IF EXISTS product_listing_events_type_time_idx;
