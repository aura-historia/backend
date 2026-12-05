-- A product URL retired as the duplicate of another URL its page's head names, its canonical link
-- (`CANONICAL_LINK_OTHER_IDENTITY`) or one of its `hreflang` alternates
-- (`LANGUAGE_ALTERNATE_OTHER_IDENTITY`), that carries a listing captured under another identity
-- (docs/crawler/scheduling-and-retries.md, declared copies). The check is replaced NOT VALID, as
-- it was added, so it holds for every write without scanning the existing rows.
ALTER TABLE listing_source_urls
    DROP CONSTRAINT listing_source_urls_duplicate_evidence_known,
    ADD CONSTRAINT listing_source_urls_duplicate_evidence_known CHECK (
        duplicate_evidence IN (
            'REDIRECT_DESTINATION', 'SPELLING', 'CANONICAL_LINK', 'LANGUAGE_ALTERNATE',
            'IDENTITY_TOKEN', 'LANGUAGE_DIRECTORY', 'TITLE', 'CANONICAL_LINK_OTHER_IDENTITY',
            'LANGUAGE_ALTERNATE_OTHER_IDENTITY'
        )
    ) NOT VALID;

-- A scrape counts the declared copies of the carrier it finds, and each scraper pass puts back the
-- declared copies whose carrier stopped carrying; both look up the copies by the URL they name.
CREATE INDEX idx_listing_source_urls_declared_copy_of
    ON listing_source_urls (listing_source_id, duplicate_of_url)
    WHERE duplicate_evidence IN ('CANONICAL_LINK_OTHER_IDENTITY', 'LANGUAGE_ALTERNATE_OTHER_IDENTITY');
