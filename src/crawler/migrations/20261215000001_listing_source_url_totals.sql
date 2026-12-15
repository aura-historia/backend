-- The totals of each ListingSource's live product URLs that the console's ListingSource list and
-- first page show (`src/crawler/src/review/readers/source_url_totals.rs`,
-- docs/crawler/operations.md review service). Each of those reads aggregated every product URL,
-- the whole table, on every request (#3378); they now read this copy of one such pass, which a
-- read rebuilds once it is older than its maximum age. It is a cache of the URLs: it holds nothing
-- they do not and is rebuilt as a whole, so it has no foreign key: a ListingSource deleted since the last rebuild leaves a row no read joins
-- to, and a rebuild that raced the deletion cannot fail on it.
CREATE TABLE listing_source_url_totals (
    listing_source_id          UUID        PRIMARY KEY,
    product_urls               BIGINT      NOT NULL,
    held_removal_urls          BIGINT      NOT NULL,
    last_successful_scrape     TIMESTAMPTZ,
    held_since                 TIMESTAMPTZ,
    identity_conflict_urls     BIGINT      NOT NULL,
    identity_conflict_since    TIMESTAMPTZ,
    failing_page_urls          BIGINT      NOT NULL,
    tried_page_urls            BIGINT      NOT NULL,
    page_identity_changed_urls BIGINT      NOT NULL,
    scraped_1h                 BIGINT      NOT NULL,
    found_24h                  BIGINT      NOT NULL,
    never_scraped              BIGINT      NOT NULL,
    not_scraped_for_a_day      BIGINT      NOT NULL,
    overdue_pages              BIGINT      NOT NULL
);

-- When the totals were last rebuilt: one row once they have been, none before, so a read finds
-- totals it may use even when no ListingSource has a product URL.
CREATE TABLE listing_source_url_totals_rebuild (
    singleton  BOOLEAN     PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    rebuilt_at TIMESTAMPTZ NOT NULL
);
