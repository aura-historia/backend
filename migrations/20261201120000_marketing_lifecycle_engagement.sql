-- The engagement stage of a lifecycle push (docs/marketing-consent.md#lifecycle-properties).
-- Empty for a push recorded before the stage existed: such a push is no longer current, so the
-- next sync pushes the stage.
ALTER TABLE marketing_lifecycle_property_pushes
    ADD COLUMN engagement text,
    ADD CONSTRAINT marketing_lifecycle_property_pushes_engagement_check
        CHECK (engagement IN ('ACTIVE', 'DORMANT', 'LAPSED'));

-- The UTC day user activity recording started (users.last_active_on). A user without recorded
-- activity counts as active since the later of account creation and this day, so users who were
-- active before recording started do not look dormant. The function fixes the day this
-- migration ran, which ships with the recording (#3196) or later; a later day only delays the
-- stage. A deploy that migrates but restarts no service starts recording later than this day.
-- A function rather than a row, so the fact cannot be deleted with data.
DO $$
BEGIN
    EXECUTE format(
        'CREATE FUNCTION user_activity_recorded_since() RETURNS date LANGUAGE sql IMMUTABLE AS %L',
        format('SELECT %L::date', (statement_timestamp() AT TIME ZONE 'UTC')::date)
    );
END
$$;
