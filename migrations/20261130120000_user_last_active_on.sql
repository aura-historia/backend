-- The last UTC day a user made an authenticated request themselves, for the admin user overview
-- and the marketing engagement stage. Empty until the first recorded activity: there is nothing
-- to backfill from. Day precision only, overwritten at most daily and removed with the account.
-- Recording it is no account change: it leaves `version` and `updated` alone, and the user
-- repository never writes it. See docs/account-lifecycle.md.
ALTER TABLE users ADD COLUMN last_active_on date;
