-- The run of holds of a ListingSource's mass removal: when its scraper batches first held one,
-- when they last did and how many product pages they still captured as offered meanwhile. A mass
-- removal the shop answered, held without a gap of more than two days for three days while the
-- shop kept serving other products, the scraper confirms itself, as `SYSTEM`, and the episode
-- ends; an operator's revocation vetoes that until an operator confirms a mass removal of the
-- source (docs/crawler/scheduling-and-retries.md#mass-removal-guard).
ALTER TABLE listing_sources
    ADD COLUMN mass_removal_held_since TIMESTAMPTZ,
    ADD COLUMN mass_removal_last_held TIMESTAMPTZ,
    ADD COLUMN mass_removal_live_pages BIGINT,
    ADD COLUMN mass_removal_self_confirmation_vetoed BOOLEAN NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT listing_sources_mass_removal_episode_shape_check CHECK (
        (mass_removal_held_since IS NULL) = (mass_removal_last_held IS NULL)
        AND (mass_removal_held_since IS NULL) = (mass_removal_live_pages IS NULL)
        AND (mass_removal_held_since IS NULL OR mass_removal_held_since <= mass_removal_last_held)
        AND (mass_removal_live_pages IS NULL OR mass_removal_live_pages >= 0)
    );
