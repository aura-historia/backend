# Email-marketing consent

This document owns consent semantics and integration-specific safety/recovery rules.
[OpenAPI](swagger.yaml) owns HTTP shapes and errors; [event flow](events/flow.md) owns
outbox routing; [infrastructure](infra.md) owns deployment. Schema, state-machine mechanics,
payloads and configuration names belong in code, migrations and tests.
Account removal and Cognito identity recovery rules belong in [account lifecycle](account-lifecycle.md).

## Authority and scope

- Consent is for Aura's email-marketing purpose and an **exact address**. PostgreSQL
  owns local decisions; Loops owns its preferences, suppression and final sending gate.
  A local true value is not proof of provider eligibility or delivery.
- The account email is fixed at registration. Provider identity/profile refreshes do
  not update it or transfer consent. Email-only subscriptions do not create Users;
  never convert an orphaned User grant into an anonymous one.
- Profile updates do not grant consent or change provider subscription/list membership.
  No all-User boolean scan may resubscribe contacts. This integration does not authorize
  an independent SES marketing sender; SES sends the confirmation proof, not newsletters.

## Grants and double opt-in

Native signup may carry immutable `custom:marketing_consent` with exactly `"true"` or
`"false"`; absence requests nothing. It is signup intent, not current consent or an
identity claim. A grant requires trusted `PostConfirmation_ConfirmSignUp`, verified email
and a newly created User. Federated/profile attributes, malformed values, password-reset
triggers and registration replays cannot grant or restore withdrawn permission.

Newsletter requests **always** require Aura double opt-in, even for an authenticated
account's email. Authentication supplies optional profile fallback, not mailbox proof.
The bounded, exact-target challenge and its confirmation email commit in one transaction
through the [external email outbox](events/flow.md#external-email-delivery), and the worker
sends the email after commit. An issued and a suppressed request both answer once that
transaction commits, so the answer reveals neither account nor challenge existence, and a
provider failure is retried by the pipeline instead of costing the requester an attempt.
The challenge names the mailbox the email reaches: an international domain in its punycode
form, so a lookalike spelling cannot hold consent for an address other than the one proven.
An account keeps its email in the same form ([pre-sign-up](infra.md#cloudfront-origin-lock)), so
it matches a challenge for its own address.
The confirmation email greets without a name: the requester chooses the name and need not
own the address.

The raw token is never stored. It is HMAC-SHA256 over a versioned label and the challenge
ID, under a key that the API and the worker each hold. The challenge keeps only the token's
digest and the queued email only the challenge ID; the worker derives the token again to
render the link, so a retried or duplicate send carries the same valid link. Confirmation
needs only the digest. The key has no rotation mechanism: if it leaks, replace it in both
processes at once. Links already delivered keep working, an email still queued at the switch
carries a dead link and its requester asks again, and because the old key still derives the
tokens of earlier challenges, delete the open unconfirmed challenges when their IDs may have
leaked too.

Only explicit POST confirmation consumes proof; GET, redirects and link prefetch do not.
Check expiry on use. Confirmation, local decision and synchronization intent commit
together; replay confirms the original outcome rather than restoring a later withdrawal.
A successful confirmation is not confirmation of Loops delivery.

## Synchronization and provider eligibility

Local decisions and immutable-target intents commit together, deduplicated by stable
proof/action identity. Serialize recipient work and use a separate consent-decision fence:
a profile write or unchanged boolean must not erase decision ordering. Expired grants
cannot run later; revokes must not expire into permission to send.

The worker claims the **specific** queued intent in a short transaction, rechecks the
latest decision/address ownership before provider I/O, and rechecks/finalizes under the
same lease afterward. Active claims and uncertain commits do not acknowledge. A missing
intent or undecodable job can never complete, because a job never recreates its intent: when
it is delivered again it moves to custody and later intents of the recipient continue.
If a grant races withdrawal, the coordinator must durably confirm or schedule corrective
revoke work before acknowledging—even when retry finds the original grant already
`BLOCKED`. Compensation must not overwrite a newer grant or a reassigned address.

Loops contacts are addressed by exact email, without plus-tag/dot folding or provider
`userId` lookup. Aura metadata is not identity. Use the same configured single-purpose
list **ID** for writing and back-sync; do not change unrelated lists. A missing contact
is already revoked: do not create one merely to unsubscribe.

A successful update response is not eligibility. Grants require consistent contact,
global subscription/provider opt-in, target-list and suppression observations. Missing,
contradictory or uncertain readback is not success. Respect Preference Center opt-outs,
bounce/complaint suppression and deleted contacts; never bypass them with another identity,
list or suppression-removal API. See [Loops preferences](https://loops.so/docs/contacts/mailing-lists)
and [suppression](https://loops.so/docs/contacts/suppression).

Definite pre-write failures can release the matching claim for retry; potentially accepted
writes require reconciliation, not automatic HTTP-client replay. An abandoned ambiguous
grant reads provider state instead of blindly subscribing again. Valid observations that
do not establish eligibility can commit `BLOCKED`; unavailable, malformed or contradictory
reconciliation reads remain retryable and must not acknowledge. Exact finalization receipts
resolve lost replies without another grant.
[Sync service](../src/user-service/src/use_cases/commands/sync_marketing_consent_intent.rs)
and [Loops adapter tests](../src/user-loops/src/marketing_email_consent_writer.rs) own the mechanics.

## Preference webhooks

Authenticate the exact received bytes before parsing. A success response requires an
atomic committed application/receipt, matching duplicate or safe ignored disposition.
Conflicting reuse of a delivery ID is not success; no detached application follows ACK.

Configure the signed Loops endpoint for these supported observations:

| Provider event | Meaning |
| --- | --- |
| `contact.unsubscribed`, `email.unsubscribed` | Global withdrawal |
| `contact.deleted` | Provider contact removal, not a user click |
| `contact.mailingList.unsubscribed` | Withdrawal only for the configured purpose list |
| `email.spamReported` | Provider block, not invented user consent evidence |
| `email.hardBounced` | Delivery signal; suppression still gates sending |
| `contact.mailingList.subscribed` | Observation/possible API echo; never grants |
| `email.resubscribed` | Grant to an existing exact-mailbox User only after fresh provider eligibility and unchanged local fences |

Use provider event time for ordering, delivery identity for deduplication, and receipt
time for processing/expiry. At provider timestamp precision, equal-time negatives win;
positives must be strictly newer than provider/local decisions. Future-dated positives
cannot advance the fence. Bind current contact identity to the exact mailbox; custom
Aura metadata cannot redirect an event to another User. Anonymous positives are receipted
and replay-marked as ignored, never turned into new Users or email-only grants. Anonymous
withdrawals still cancel matching pending grants and confirmation proofs.

Withdrawal, decision revision, obsolete-grant cancellation, pending-proof invalidation
and receipt commit atomically, without an ordinary outbound echo. Detailed receipts
are bounded; mailbox ordering/contact fences and minimal positive-delivery replay markers
survive cleanup. Otherwise an old or previously ignored positive could become a new grant.
Provider delivery is finite and reads are not atomic with local commits: this is conservative
protection, not instantaneous consistency. [Application tests](../src/user-service/src/use_cases/commands/apply_loops_preference_event.rs)
own event mapping and race cases.

## Lifecycle properties

Loops' lifecycle workflows read a few contact properties that the backend keeps current; the
[Loops manifest](../loops/manifest.json) declares them. They are counts, dates and fixed values,
never search queries, alert names or listings. The backend writes them only for a User with
local consent whose current decision's latest intent is an applied grant, and only to that
grant's contact:

- Find the contact by exact email and require the contact ID the grant recorded. A missing
  contact or another ID gets no write: `PUT /contacts/update` would create a missing contact. A
  write carries the email it found the contact by and properties only, never `subscribed`,
  `mailingLists`, `userId` or an email change. An update answered with another contact ID is
  a failed push.
- Consent workflow cleanup removes applied intents after their retention. A consenting User
  whose current decision has no intent left keeps the contact ID its last push recorded. Without one, only a contact
  that is subscribed to the purpose list, as a grant requires, and carries no other user's
  `auraUserId` qualifies; its ID is then recorded.
- Every push writes `auraUserId`. A grant writes the profile only when it changes the contact,
  so a newsletter-only contact that later grants from an account gets it this way. `language`
  is the email's lane: `de`, `en`, `es`, `fr` or `it`, and `en` for no or any other language.
- `engagement` is `ACTIVE`, `DORMANT` after 30 days without activity and `LAPSED` after 60,
  counted in UTC days from the [last active day](account-lifecycle.md#last-active-day) to the
  day of the run, as the admin user overview counts active users. Loops filters take fixed dates
  only, so the backend derives the stage and never sends the day: a visit that keeps the stage
  pushes nothing, and every run re-derives it, so a stage change reaches Loops with the next run.
  A user without a recorded day counts from the later of account creation and the day recording
  started (the database's `user_activity_recorded_since()`, the day its migration ran); counting
  from creation alone would make users who were active before recording started look dormant.
  Loops' [re-engagement emails](../loops/README.md#re-engagement) start on a stage change, and
  its sunset segment leaves contacts who open none of them out of campaigns. That is a Loops
  audience, not a consent change: local consent and list membership stay as they are.
- A per-user push record holds what was last written to which contact. A user is pushed when
  that changed or a newer grant was applied, since a grant can overwrite the profile. The
  record is written only after Loops accepted the write.
- The worker pushes right after it applies a grant, so a new contact has its properties before
  the welcome email, which waits 15 minutes for them. This is best effort and never changes the
  sync job's outcome. `ops marketing-lifecycle-sync`
  ([timer](../host/prod/README.md#scheduled-jobs)) pushes every changed user every 15 minutes,
  in bounded batches and paced well below Loops' team-wide
  [rate limit](https://loops.so/docs/api-reference/intro). A failure every contact would share
  (throttling, an outage, a refused request or credential) stops the run, and the next run
  retries. A contact that is skipped, or that Loops gives an unusable answer about, waits a day
  before scheduled runs push or clear it again, so a few such contacts cannot use up or fail
  every run; the push after a grant never defers. A run that stopped or met an unusable answer
  fails, and the job's stale alarm fires after two hours of failed runs.
- Withdrawal: a push record whose user lost local consent, or was deleted, names a contact to
  clear. The run resets every property the backend writes, profile and lifecycle (the contact's
  `source` stays), keeps the contact so the unsubscribe stays recorded, sends no subscription
  fields, and then drops the record. A contact that is gone, has another ID or carries another
  user's `auraUserId` (the address registered again) is not written. The record keeps the email
  until then, since a deleted account no longer has one.
- Races: a push in flight while consent ends can write after the withdrawal; the next run
  clears it. A clear that overlaps a new grant's push marks that push stale, so the next run
  writes it again. Two overlapping pushes of one user write the same snapshot unless it changed
  in between, and the next change corrects that.

Logs carry counts and failure classes, never addresses or property values. A property must
exist in Loops (the manifest's `apply` creates it) before a deploy that writes it. The webapp's privacy
policy lists the properties shared with Loops.

## Evidence and privacy

After confirmed commit, API/PostConfirmation paths emit `marketing_consent.evidence.v1`.
The [emitter](../src/user-service/src/use_cases/commands/marketing_consent_evidence.rs) defines
fields. This is best-effort secondary evidence, not an audit database or legal certification:
commit/log delivery is not atomic, gaps/duplicates are possible, and CloudWatch is mutable.

On the host both paths run in the API process; Cognito's post-confirmation trigger only forwards
to its internal endpoint. Evidence still lands in the two retained CloudWatch groups
(`/aws/lambda/aura-historia-api-prod` and `/aws/lambda/cognito-post-confirmation-prod`):
Cognito sign-up grants (`consent_source` `COGNITO_SIGNUP`, which only post-confirmation records)
go to the post-confirmation group, all other evidence to the API group. The API ships them through
a [dedicated target](../src/aura-historia-api/src/consent_evidence.rs), independent of the
configured log level and of the container log shipping, which sees evidence only when it is
spilled:

- `CONSENT_EVIDENCE_API_LOG_GROUP` and `CONSENT_EVIDENCE_POST_CONFIRMATION_LOG_GROUP` name the
  groups; `STAGE=prod` refuses to start without both. Without them (local runs) evidence stays in
  the process log.
- Each API process writes its own `host-api/<date>/<id>` stream with the host IAM user, which may
  only create streams and put events on these groups. It creates the stream in both groups at
  startup and does not start if it cannot.
- Records keep the JSON fields of the evidence already in these groups, without span context
  (request and correlation IDs are fields). They are delivered within about a second and retried while
  CloudWatch refuses them. A group whose deliveries all fail for 15 minutes, or that holds more
  than 10,000 undelivered records, spills them line by line to the API's stderr, so they survive
  in the container log; a full in-process queue drops records and logs only their count.

For English signup/DOI grants, `backend:email-marketing-purpose:v1` maps to this frozen wording:

> I would like to receive email from Aura Historia with newsletters, personalized product recommendations, and information about Aura Historia features and plans. I can unsubscribe at any time.

This backend reference does **not** prove which frontend text a user saw. Other/unobserved
wording uses `not-recorded` / `und`; do not fabricate translations or reuse signup copy
as withdrawal evidence. Purpose/copy binding changes need a reviewed version and verified
frontend mapping, not client-provided wording.

The API and PostConfirmation evidence groups have no automatic expiry and retained resource
policies. Limit privacy/support lookup to approved subjects, groups and time windows;
select event fields, not full messages. Fingerprints remain personal/pseudonymous data,
not anonymous data or metric dimensions. Review access, minimization, retention and erasure.
CloudWatch erasure is stream/group-level: assess collateral records and coordinate retained
resource ownership.

## Operations and recovery

Before traffic, verify the shared purpose-list ID, signing configuration/public endpoint,
SES identity and isolated recipient access, pinned confirmation templates and frontend
confirmation URL. Application senders and Cognito explicitly select their stage's
CDK-owned SES configuration set; sender roles need scoped send permission for the
approved identity and selected set. Application senders name their sender
`<Reason> | Aura Historia`: they choose that display name per message type and take only
the verified address from their sender setting. Cognito's sender is protected identity
stack configuration, changed only under platform maintenance. Do not rely on
or change the shared identity's externally owned default to configure a stage.
Configuration and mocks do not prove live provider acceptance.

The CDK-owned set drops sends to addresses SES rates unlikely to be deliverable, newsletter
confirmations included, and puts them on the account-wide suppression list, which the legacy set
shares ([email deliverability](infra.md#email-deliverability)). After an `identity` rollback,
check its [suppression options](infra.md#email-suppression-options).

Keep the legacy SES configuration set/default for other consumers until their ownership and usage are reviewed.
CloudWatch event metrics use a non-sensitive stage dimension; update monitoring to
that dimension rather than mixing environments. Reputation/event metrics retain
CloudWatch costs; no recipient, proof or rendered-mail logging is introduced.

Managed sets are retained for outstanding versions and rollback safety. A rollback
that removes a set from its stack can leave the physical name orphaned; inspect and
recover/import ownership before deploying it again, rather than deleting it or
changing the shared identity.
Confirmation email delivery follows the [notification recovery limits](durable-worker-runbook.md#notification-recovery-limits);
never enable raw SDK, recipient, proof or rendered-mail logging to diagnose it.

Monitor queue age/custody, intent outcomes, cleanup and API/webhook latency/errors alongside
Loops retry/failure history and endpoint enablement. No receipt can exist for a pre-commit
failure; empty custody or a receipt sample is not proof of healthy synchronization. Exhausted
or disabled webhook delivery needs provider-state reconciliation, never a fabricated event.

Cleanup uses bounded batches: unconfirmed proofs expire after 24 hours; confirmed proofs
retain at least seven days after confirmation and issuance expiry; completed applied/superseded
intents and processed webhook receipts retain at least 120 days. A proof's confirmation email
is erased with it. A proof whose email is still being delivered, or waits in custody, is
skipped for a day at a time, so it never holds back the proofs after it. Unfinished/blocked/failed work
and independent replay fences are not housekeeping targets. These are operational windows,
not legal consent history; review them against archive/queue recovery when changing retention.

Before [controlled replay](durable-worker-runbook.md#failure-custody-and-controlled-redrive),
inspect the exact intent, current decision/revision, mailbox ownership, provider eligibility
and corrective work. Never recreate a missing intent from a message, reset applied receipts,
replay an expired/revoked grant or remove fences to force a resubscription. Resolve raced
blocked grants through the guarded repair path rather than declaring them settled by status alone.
