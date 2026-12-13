-- Every translation read filters by listing first; no statement reads by language alone.
-- The drop needs the table's exclusive lock only for an instant; a long transaction holding
-- the table fails it after 5 s instead of queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';
DROP INDEX IF EXISTS product_listing_translations_language_idx;
