-- The newsletter confirmation email is sent through the external email outbox (#2964), whose
-- delivery records its own outcome, so no release reads or writes the challenge's send status
-- any more. Dropping the column also drops its value CHECK. Earlier releases still use it:
-- docs/infra.md (Release compatibility) owns what that means for deploys and rollbacks.
ALTER TABLE newsletter_subscription_confirmations DROP COLUMN send_attempt_status;
