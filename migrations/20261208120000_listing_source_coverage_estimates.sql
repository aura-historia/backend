-- Estimated number of eligible ListingSources per country and type, the ceiling the public
-- coverage map compares its monitored count with. Administrators and the dealer-discovery agent
-- maintain them through the admin API; `estimated_at` is the time an estimated value last
-- changed (a note-only edit keeps it). A NULL
-- type column is not estimated, and a country keeps a row only while at least one type is.
-- `note` explains the basis and sources and is never public.
CREATE TABLE listing_source_coverage_estimates (
    country_code text PRIMARY KEY CHECK (country_code ~ '^[A-Z]{2}$'),
    dealers bigint CHECK (dealers BETWEEN 0 AND 1000000),
    auction_houses bigint CHECK (auction_houses BETWEEN 0 AND 1000000),
    marketplaces bigint CHECK (marketplaces BETWEEN 0 AND 1000000),
    auction_platforms bigint CHECK (auction_platforms BETWEEN 0 AND 1000000),
    note text NOT NULL CHECK (length(btrim(note)) > 0 AND octet_length(note) <= 4000),
    estimated_at timestamptz NOT NULL,
    CHECK (num_nonnulls(dealers, auction_houses, marketplaces, auction_platforms) > 0)
);
