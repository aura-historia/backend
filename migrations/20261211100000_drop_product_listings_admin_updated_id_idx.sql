-- Every listing write advances `updated`, so an index on it makes every update rewrite all of
-- the table's indexes (no HOT update). The admin directory's `updated` sort scans the table
-- instead, unless a listing source narrows it first.
-- The drop needs the table's exclusive lock only for an instant; a long transaction holding
-- the table fails it after 5 s instead of queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
DROP INDEX IF EXISTS product_listings_admin_updated_id_idx;
