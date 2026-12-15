-- A taken-down ProductListing (docs/product-listing.md#takedown) is WITHDRAWN and records its
-- reason, the content notice it carries out (a plain identifier without a foreign key, the way
-- notices name their targets), its time and the deciding administrator (no foreign key either,
-- so the record outlives the account). Lifting the takedown clears all four.
--
-- product_listings is the largest business table, so this change is metadata-only: nullable
-- columns without a default rewrite nothing, and no row needs a backfill. The check is added
-- NOT VALID so it does not scan the table under the exclusive lock; it applies to every row
-- inserted or updated from now on, and every existing row satisfies it with four NULLs.
-- The reason is required explicitly: a NULL reason would make the reason comparisons NULL, which
-- a check accepts.
-- A long transaction holding the table fails the migration after 5 s instead of queueing every
-- reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';

ALTER TABLE product_listings
    ADD COLUMN takedown_reason text,
    ADD COLUMN takedown_content_notice_id uuid,
    ADD COLUMN taken_down_at timestamptz,
    ADD COLUMN taken_down_by uuid,
    ADD CONSTRAINT product_listings_takedown_check CHECK (
        num_nonnulls(takedown_reason, takedown_content_notice_id, taken_down_at, taken_down_by) = 0
        OR (
            lifecycle = 'WITHDRAWN'
            AND takedown_reason IS NOT NULL
            AND taken_down_at IS NOT NULL
            AND taken_down_by IS NOT NULL
            AND (
                (takedown_reason = 'ADMIN' AND takedown_content_notice_id IS NULL)
                OR (takedown_reason = 'CONTENT_NOTICE' AND takedown_content_notice_id IS NOT NULL)
            )
        )
    ) NOT VALID;
