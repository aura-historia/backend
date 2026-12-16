-- Content notices, phase 2: an administrator approves or rejects a notice, approving removes
-- its target, and the notifier is emailed the decision (docs/content-notices.md, States and
-- Decision email).
--
-- Every table changed here is small, so each statement validates its rows under its exclusive
-- lock. A long transaction holding one of them fails the migration after 5 s instead of
-- queueing every reader behind it. Deploy again then.
SET LOCAL lock_timeout = '5s';

---------------------------------------------------------------------------------------------
-- The decision is stored with the notice and is final: SUBMITTED becomes APPROVED or REJECTED
-- once. It records when it was taken, the deciding administrator (a plain identifier without a
-- foreign key, so the record outlives the account), for an approval what the removal found,
-- and for a rejection the reason sent to the notifier, with the rules of the explanation.
-- Every stored notice is SUBMITTED and has none of these values, so every check holds for it.
---------------------------------------------------------------------------------------------

ALTER TABLE content_notices
    ADD COLUMN decided_at timestamptz,
    ADD COLUMN decided_by uuid,
    ADD COLUMN decision_effect text,
    ADD COLUMN rejection_reason text,
    DROP CONSTRAINT content_notices_business_state_check,
    ADD CONSTRAINT content_notices_business_state_check
        CHECK (business_state IN ('SUBMITTED', 'APPROVED', 'REJECTED')),
    ADD CONSTRAINT content_notices_decision_check CHECK (
        CASE business_state
            WHEN 'SUBMITTED' THEN
                num_nonnulls(decided_at, decided_by, decision_effect, rejection_reason) = 0
            WHEN 'APPROVED' THEN decided_at IS NOT NULL
                AND decided_by IS NOT NULL
                AND decision_effect IS NOT NULL
                AND rejection_reason IS NULL
            WHEN 'REJECTED' THEN decided_at IS NOT NULL
                AND decided_by IS NOT NULL
                AND decision_effect IS NULL
                AND rejection_reason IS NOT NULL
            ELSE false
        END
    ),
    ADD CONSTRAINT content_notices_decision_effect_check CHECK (
        decision_effect IS NULL
        OR decision_effect IN ('REMOVED', 'ALREADY_REMOVED', 'TARGET_NOT_FOUND')
    ),
    ADD CONSTRAINT content_notices_rejection_reason_check CHECK (
        rejection_reason IS NULL
        OR (char_length(rejection_reason) BETWEEN 1 AND 5000
            AND rejection_reason = btrim(rejection_reason, E' \t\n\r')
            AND rejection_reason !~ '[\u0001-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F]')
    );

-- Admin filter by state, newest or oldest first; the review queue lists the open notices.
CREATE INDEX content_notices_state_created_idx
    ON content_notices (business_state, created DESC, content_notice_id DESC);

---------------------------------------------------------------------------------------------
-- Scope content-notices:write, which deciding a notice requires. Like content-notices:read,
-- registered OAuth clients and the credentials issued to them or created by users may carry
-- it; metadata-document clients and their connections stay limited to the ordinary-user scope
-- vocabulary (docs/oauth.md), so their constraints are unchanged.
---------------------------------------------------------------------------------------------

ALTER TABLE access_tokens
    DROP CONSTRAINT access_tokens_scopes_check,
    ADD CONSTRAINT access_tokens_scopes_check CHECK (
        scopes <@ ARRAY[
            'auctions:read',
            'auctions:write',
            'listing-sources:read',
            'parties:read',
            'parties:write',
            'partnership-applications:read',
            'partnership-applications:write',
            'partnerships:read',
            'partnerships:write',
            'admin-overview:read',
            'content-notices:read',
            'content-notices:write',
            'search-filters:read',
            'notifications:read',
            'notifications:write',
            'product-listings:read',
            'product-listings:write',
            'listing-sources:write',
            'shops:read',
            'shops:write',
            'partner-shop-applications:write',
            'partner-shops:read',
            'partner-shops:write',
            'users:read',
            'users:write',
            'access-tokens:read',
            'access-tokens:write',
            'search-filters:write',
            'watchlist:read',
            'watchlist:write'
        ]::text[]
    );

ALTER TABLE oauth_clients
    DROP CONSTRAINT oauth_clients_scopes_check,
    ADD CONSTRAINT oauth_clients_scopes_check CHECK (
        scopes <@ ARRAY[
            'auctions:read',
            'auctions:write',
            'listing-sources:read',
            'parties:read',
            'parties:write',
            'partnership-applications:read',
            'partnership-applications:write',
            'partnerships:read',
            'partnerships:write',
            'admin-overview:read',
            'content-notices:read',
            'content-notices:write',
            'search-filters:read',
            'notifications:read',
            'notifications:write',
            'product-listings:read',
            'product-listings:write',
            'listing-sources:write',
            'shops:read',
            'shops:write',
            'partner-shop-applications:write',
            'partner-shops:read',
            'partner-shops:write',
            'users:read',
            'users:write',
            'access-tokens:read',
            'access-tokens:write',
            'search-filters:write',
            'watchlist:read',
            'watchlist:write'
        ]::text[]
    );

ALTER TABLE oauth_authorization_codes
    DROP CONSTRAINT oauth_authorization_codes_scopes_check,
    ADD CONSTRAINT oauth_authorization_codes_scopes_check CHECK (
        scopes <@ ARRAY[
            'auctions:read',
            'auctions:write',
            'listing-sources:read',
            'parties:read',
            'parties:write',
            'partnership-applications:read',
            'partnership-applications:write',
            'partnerships:read',
            'partnerships:write',
            'admin-overview:read',
            'content-notices:read',
            'content-notices:write',
            'search-filters:read',
            'notifications:read',
            'notifications:write',
            'product-listings:read',
            'product-listings:write',
            'listing-sources:write',
            'shops:read',
            'shops:write',
            'partner-shop-applications:write',
            'partner-shops:read',
            'partner-shops:write',
            'users:read',
            'users:write',
            'access-tokens:read',
            'access-tokens:write',
            'search-filters:write',
            'watchlist:read',
            'watchlist:write'
        ]::text[]
    );

ALTER TABLE oauth_third_party_exchange_codes
    DROP CONSTRAINT oauth_third_party_exchange_codes_scopes_check,
    ADD CONSTRAINT oauth_third_party_exchange_codes_scopes_check CHECK (
        scopes <@ ARRAY[
            'auctions:read',
            'auctions:write',
            'listing-sources:read',
            'parties:read',
            'parties:write',
            'partnership-applications:read',
            'partnership-applications:write',
            'partnerships:read',
            'partnerships:write',
            'admin-overview:read',
            'content-notices:read',
            'content-notices:write',
            'search-filters:read',
            'notifications:read',
            'notifications:write',
            'product-listings:read',
            'product-listings:write',
            'listing-sources:write',
            'shops:read',
            'shops:write',
            'partner-shop-applications:write',
            'partner-shops:read',
            'partner-shops:write',
            'users:read',
            'users:write',
            'access-tokens:read',
            'access-tokens:write',
            'search-filters:write',
            'watchlist:read',
            'watchlist:write'
        ]::text[]
    );

---------------------------------------------------------------------------------------------
-- The decision emails to the notifier: one template kind per outcome, so (origin, template)
-- stays unique next to the receipt. No stored message uses them yet, so the check holds.
---------------------------------------------------------------------------------------------

ALTER TABLE external_email_messages
    DROP CONSTRAINT external_email_messages_template_check,
    ADD CONSTRAINT external_email_messages_template_check CHECK (
        template IN (
            'CONTENT_NOTICE_RECEIPT',
            'NEWSLETTER_CONFIRMATION',
            'CONTENT_NOTICE_APPROVED',
            'CONTENT_NOTICE_REJECTED'
        )
    );
