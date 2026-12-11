-- no-transaction
-- Every translation read filters by listing first; no statement reads by language alone.
DROP INDEX CONCURRENTLY IF EXISTS product_listing_translations_language_idx;
