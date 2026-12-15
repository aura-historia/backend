-- A WITHDRAWN ListingSource names its reason (docs/listing-sources.md). The withdrawal check that
-- 20261213090000_listing_source_withdrawal.sql added compares the reason without requiring it,
-- and a NULL reason makes those comparisons NULL, which a check accepts. The replacement requires
-- the reason explicitly. The service never writes a withdrawal without one, and readers fail
-- closed on such a row.
--
-- listing_sources is small, so the replacement validates its rows under the exclusive lock in
-- one statement. A long transaction holding the table fails the migration after 5 s instead of
-- queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';

ALTER TABLE listing_sources
    DROP CONSTRAINT listing_sources_withdrawal_check,
    ADD CONSTRAINT listing_sources_withdrawal_check CHECK (
        CASE lifecycle
            WHEN 'ACTIVE' THEN num_nonnulls(
                withdrawal_reason, withdrawal_content_notice_id, withdrawn_at, withdrawn_by) = 0
            ELSE withdrawal_reason IS NOT NULL
                AND withdrawn_at IS NOT NULL
                AND withdrawn_by IS NOT NULL
                AND (
                    (withdrawal_reason = 'ADMIN' AND withdrawal_content_notice_id IS NULL)
                    OR (withdrawal_reason = 'CONTENT_NOTICE'
                        AND withdrawal_content_notice_id IS NOT NULL)
                )
        END
    );
