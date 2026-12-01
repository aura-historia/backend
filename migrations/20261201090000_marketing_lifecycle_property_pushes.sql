-- The lifecycle properties last written to each user's Loops contact
-- (docs/marketing-consent.md#lifecycle-properties). A push compares against the row and writes
-- only a changed snapshot; `stale` makes the next run push again. A row whose user lost
-- marketing consent, or was deleted, names the contact to clear; the row is removed once
-- cleared, and `clear_retry_after` delays a clear Loops gave an unusable answer for. It has no foreign key to `users` for that reason, and keeps the email because a
-- deleted account no longer has one. The contact ID also outlives the grant intent that
-- recorded it, which consent workflow cleanup removes.
CREATE TABLE marketing_lifecycle_property_pushes (
    user_id uuid PRIMARY KEY,
    email text NOT NULL,
    provider_contact_id text NOT NULL,
    language text NOT NULL,
    account_created_at timestamptz NOT NULL,
    tier text NOT NULL,
    search_alert_count integer NOT NULL,
    rated_match_count integer NOT NULL,
    watchlist_count integer NOT NULL,
    pushed_at timestamptz NOT NULL,
    stale boolean NOT NULL DEFAULT false,
    clear_retry_after timestamptz,
    CONSTRAINT marketing_lifecycle_property_pushes_email_check
        CHECK (octet_length(email) BETWEEN 1 AND 320 AND email !~ '[[:cntrl:]]'),
    CONSTRAINT marketing_lifecycle_property_pushes_contact_check
        CHECK (octet_length(provider_contact_id) BETWEEN 1 AND 256 AND provider_contact_id !~ '[[:cntrl:]]'),
    -- The email's language lane, not a catalogue language.
    CONSTRAINT marketing_lifecycle_property_pushes_lane_check
        CHECK (language IN ('de', 'en', 'es', 'fr', 'it')),
    CONSTRAINT marketing_lifecycle_property_pushes_tier_check
        CHECK (tier IN ('FREE', 'PRO', 'ULTIMATE')),
    CONSTRAINT marketing_lifecycle_property_pushes_counts_check
        CHECK (search_alert_count >= 0 AND rated_match_count >= 0 AND watchlist_count >= 0)
);

-- Users whose contact was skipped or gave an unusable answer wait here before scheduled runs try them
-- again, so such contacts cannot use up or fail every run. A push removes the row.
CREATE TABLE marketing_lifecycle_push_deferrals (
    user_id uuid PRIMARY KEY REFERENCES users(user_id) ON DELETE CASCADE,
    retry_after timestamptz NOT NULL
);

-- The sync walks consenting users in user ID order.
CREATE INDEX users_marketing_email_consent_idx ON users (user_id) WHERE marketing_email_consent;

-- Counting a user's rated matches reads only the rated rows, not every match the user ever had.
CREATE INDEX search_filter_matches_rated_user_idx
    ON search_filter_matches (user_id) WHERE feedback IS NOT NULL;
