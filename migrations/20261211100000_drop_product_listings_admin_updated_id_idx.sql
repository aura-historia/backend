-- no-transaction
-- Every listing write advances `updated`, so an index on it makes every update rewrite all of
-- the table's indexes (no HOT update). The admin directory's `updated` sort scans the table
-- instead, unless a listing source narrows it first. CONCURRENTLY runs outside a transaction
-- and alone, so each drop is its own migration.
DROP INDEX CONCURRENTLY IF EXISTS product_listings_admin_updated_id_idx;
