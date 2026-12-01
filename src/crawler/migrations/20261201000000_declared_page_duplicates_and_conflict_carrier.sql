-- A product URL retired as the duplicate of another URL its page's head names: its canonical link
-- (`CANONICAL_LINK`) or one of its `hreflang` alternates (`LANGUAGE_ALTERNATE`)
-- (docs/crawler/scheduling-and-retries.md, captured identity). The check is replaced NOT VALID,
-- as it was added, so it holds for every write without scanning the existing rows.
ALTER TABLE listing_source_urls
    DROP CONSTRAINT listing_source_urls_duplicate_evidence_known,
    ADD CONSTRAINT listing_source_urls_duplicate_evidence_known CHECK (
        duplicate_evidence IN (
            'REDIRECT_DESTINATION', 'SPELLING', 'CANONICAL_LINK', 'LANGUAGE_ALTERNATE',
            'IDENTITY_TOKEN', 'LANGUAGE_DIRECTORY', 'TITLE'
        )
    ) NOT VALID;

-- The identity the page of a URL's latest identity conflict showed that another product URL
-- carried or claimed (docs/crawler/scheduling-and-retries.md, identity conflicts): the conflict is
-- released once no other URL carries it. NULL for a conflict no other URL stands behind, and for
-- conflicts recorded before the column existed, which their next retry records. Meaningful only
-- while `last_error_kind` is `SourceListingIdConflict`, like the rest of the run. A nullable
-- column without a default adds without rewriting the table; the check is added NOT VALID.
ALTER TABLE listing_source_urls
    ADD COLUMN identity_conflict_carried_identity TEXT;

ALTER TABLE listing_source_urls
    ADD CONSTRAINT listing_source_urls_identity_conflict_carried_identity_shape CHECK (
        identity_conflict_carried_identity IS NULL
        OR (identity_conflict_streak > 0 AND char_length(identity_conflict_carried_identity) > 0)
    ) NOT VALID;
