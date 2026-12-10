-- The newsletter double opt-in email becomes an external email (docs/marketing-consent.md,
-- "Grants and double opt-in"). The check rescans the table under its exclusive lock; every
-- existing row is a content notice receipt, so it holds.
ALTER TABLE external_email_messages
    DROP CONSTRAINT external_email_messages_template_check,
    ADD CONSTRAINT external_email_messages_template_check
        CHECK (template IN ('CONTENT_NOTICE_RECEIPT', 'NEWSLETTER_CONFIRMATION'));
