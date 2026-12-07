-- The run of holds of a ListingSource's mass removal: when its scraper batches first held one,
-- and when they last did. A mass removal held without a gap of more than two days for three days
-- the scraper confirms itself, as `SYSTEM`, and the episode ends
-- (docs/crawler/scheduling-and-retries.md#mass-removal-guard).
ALTER TABLE listing_sources
    ADD COLUMN mass_removal_held_since TIMESTAMPTZ,
    ADD COLUMN mass_removal_last_held TIMESTAMPTZ,
    ADD CONSTRAINT listing_sources_mass_removal_episode_shape_check CHECK (
        (mass_removal_held_since IS NULL) = (mass_removal_last_held IS NULL)
        AND (mass_removal_held_since IS NULL OR mass_removal_held_since <= mass_removal_last_held)
    );
