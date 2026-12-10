-- The newsletter double opt-in email becomes an external email (docs/marketing-consent.md,
-- "Grants and double opt-in"). The check rescans the table under its exclusive lock; every
-- existing row is a content notice receipt, so it holds.
ALTER TABLE external_email_messages
    DROP CONSTRAINT external_email_messages_template_check,
    ADD CONSTRAINT external_email_messages_template_check
        CHECK (template IN ('CONTENT_NOTICE_RECEIPT', 'NEWSLETTER_CONFIRMATION'));

-- Cleanup skips a challenge until this time when its confirmation email was still being
-- delivered, so a delivery waiting in custody cannot hold back the challenges after it.
ALTER TABLE newsletter_subscription_confirmations
    ADD COLUMN cleanup_deferred_until timestamptz;
