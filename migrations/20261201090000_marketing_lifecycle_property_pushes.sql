-- The lifecycle properties last written to each user's Loops contact
-- (docs/marketing-consent.md#lifecycle-properties). A push compares against the row and writes
-- only a changed snapshot. A row whose user lost marketing consent, or was deleted, names the
-- contact to clear; the row is removed once cleared. It has no foreign key to `users` for that
-- reason, and keeps the email because a deleted account no longer has one.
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
    CONSTRAINT marketing_lifecycle_property_pushes_email_check
        CHECK (octet_length(email) BETWEEN 1 AND 320 AND email !~ '[[:cntrl:]]'),
    CONSTRAINT marketing_lifecycle_property_pushes_contact_check
        CHECK (octet_length(provider_contact_id) BETWEEN 1 AND 256 AND provider_contact_id !~ '[[:cntrl:]]'),
    CONSTRAINT marketing_lifecycle_property_pushes_language_check
        CHECK (language IN ('de', 'en', 'es', 'fr', 'it')),
    CONSTRAINT marketing_lifecycle_property_pushes_tier_check
        CHECK (tier IN ('FREE', 'PRO', 'ULTIMATE')),
    CONSTRAINT marketing_lifecycle_property_pushes_counts_check
        CHECK (search_alert_count >= 0 AND rated_match_count >= 0 AND watchlist_count >= 0)
);

-- The sync walks consenting users in user ID order.
CREATE INDEX users_marketing_email_consent_idx ON users (user_id) WHERE marketing_email_consent;
