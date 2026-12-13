-- A ListingSource is ACTIVE or WITHDRAWN (docs/listing-sources.md). A withdrawal records its
-- reason, the content notice it carries out (a plain identifier without a foreign key, the way
-- notices name their targets), its time and the deciding administrator (no foreign key either,
-- so the record outlives the account). Every existing source stays ACTIVE; the constant
-- default adds the columns without rewriting the table, and new sources start ACTIVE as well.
ALTER TABLE listing_sources
    ADD COLUMN lifecycle text NOT NULL DEFAULT 'ACTIVE',
    ADD COLUMN withdrawal_reason text,
    ADD COLUMN withdrawal_content_notice_id uuid,
    ADD COLUMN withdrawn_at timestamptz,
    ADD COLUMN withdrawn_by uuid,
    ADD CONSTRAINT listing_sources_lifecycle_check CHECK (lifecycle IN ('ACTIVE', 'WITHDRAWN')),
    ADD CONSTRAINT listing_sources_withdrawal_check CHECK (
        CASE lifecycle
            WHEN 'ACTIVE' THEN num_nonnulls(
                withdrawal_reason, withdrawal_content_notice_id, withdrawn_at, withdrawn_by) = 0
            ELSE withdrawn_at IS NOT NULL
                AND withdrawn_by IS NOT NULL
                AND (
                    (withdrawal_reason = 'ADMIN' AND withdrawal_content_notice_id IS NULL)
                    OR (withdrawal_reason = 'CONTENT_NOTICE'
                        AND withdrawal_content_notice_id IS NOT NULL)
                )
        END
    );

-- The background job that brings a source's listings in line with its lifecycle: a withdrawal
-- withdraws its ACTIVE listings, a reinstatement restores the ones the withdrawal withdrew.
-- Each lifecycle change resets the source's one row in the transaction that commits it; the
-- worker processes it in bounded, paced batches, each committing its listing writes together
-- with the cursor and progress. `completed` is set once a batch finds no further listing.
-- `scheduled` is when the job may run next: every batch moves it behind the other jobs, and a
-- failed batch, recorded in its own transaction, moves it further back the more often it fails.
CREATE TABLE listing_source_listing_jobs (
    listing_source_id uuid PRIMARY KEY
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    scheduled timestamptz NOT NULL,
    -- Listings are visited in ID order; the job resumes after this one.
    after_product_listing_id uuid,
    -- Counted by the first batch: the listings the job has to visit.
    total bigint CHECK (total >= 0),
    processed bigint NOT NULL DEFAULT 0 CHECK (processed >= 0),
    -- The visited listings the job withdrew or restored.
    changed bigint NOT NULL DEFAULT 0 CHECK (changed >= 0 AND changed <= processed),
    -- Consecutive failed batches and the bounded class of the last failure, never error text.
    failed_attempts integer NOT NULL DEFAULT 0 CHECK (failed_attempts >= 0),
    last_failure_class text CHECK (last_failure_class ~ '^[a-z_]{1,64}$'),
    completed timestamptz,
    CHECK (completed IS NULL OR total IS NOT NULL),
    CHECK ((failed_attempts = 0) = (last_failure_class IS NULL))
);

CREATE INDEX listing_source_listing_jobs_pending_idx
    ON listing_source_listing_jobs (scheduled, listing_source_id)
    WHERE completed IS NULL;

-- The listings a source withdrawal withdrew, each with the version the withdrawal left it at and
-- the availability it took away. Reinstatement restores a listing with that availability, and
-- only while it is still at that version, so it returns as the withdrawal found it; a listing
-- that changed since (a takedown, a restore) is left as it is, and withdrawing a listing again
-- removes its row. Rows are consumed as reinstatement visits them. Product listings are not
-- referenced by foreign key: the job skips a listing that no longer exists.
CREATE TABLE listing_source_withdrawn_listings (
    listing_source_id uuid NOT NULL
        REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    product_listing_id uuid NOT NULL,
    withdrawn_version bigint NOT NULL CHECK (withdrawn_version >= 1),
    previous_availability text CHECK (previous_availability IS NULL OR previous_availability IN (
        'AVAILABLE', 'IN_STOCK', 'LIMITED_AVAILABILITY', 'BACK_ORDER', 'MADE_TO_ORDER',
        'PRE_ORDER', 'PRE_SALE', 'UNAVAILABLE', 'RESERVED', 'OUT_OF_STOCK', 'SOLD_OUT')),
    PRIMARY KEY (listing_source_id, product_listing_id)
);
