# Account lifecycle

Self-service and administrator deletion commit account removal, backend credential
invalidation, marketing consent erasure work and a provider deletion request in one
PostgreSQL transaction. Authorization and last-administrator protection apply first.
A failure rolls everything back. An unbound account requires no provider work.
HTTP `204` confirms the business commit; Cognito removal follows asynchronously.

Backend authentication immediately rejects the removed account, including newly issued
Cognito JWTs. Until provider deletion completes, Cognito sign-in may succeed and the
signup address may remain reserved. After removal, the same email can register a new
account with a new subject and user ID. Deleted accounts cannot be recovered. Delayed
registration callbacks for their issuer/subject fail closed. Removing a federated
Cognito profile does not delete the upstream Google/Facebook account.

## Delivery and provider reconciliation

The committed request travels through the delivery outbox and the dedicated
`user-identity-deletion` standard job scope. Only the deleted user ID enters that path;
the worker rereads provider identity and progress from PostgreSQL. Identity rows, provider
usernames, emails and profiles are never captured by the outbox. Only request inserts produce jobs.

Claims commit before provider I/O and expire after five minutes. Each provider operation
has a three-second deadline and the worker's job timeout is shorter than its lease.
A resolved username is checkpointed before deletion. On retry, the adapter strongly reads
that exact target and verifies its subject before removal; an already absent target
completes successfully. Lost deletion responses and uncertain completion commits are
therefore recoverable without repeating an eventually consistent discovery lookup.
[Cognito lists are eventually consistent](https://docs.aws.amazon.com/cognito-user-identity-pools/latest/APIReference/API_ListUsers.html):
discovery follows all pages and requests only subject attributes. An empty lookup remains
unfinished and retains its job. Missing requests,
active leases, invalid state and provider failures also remain retryable. Only committed
completion acknowledges a job; completed redelivery skips provider I/O. Claim versions
fence stale workers. No database transaction spans a provider call, and deletion targets
are never selected by email.

Minimal identity and completion fences survive account removal to reject registration
replays and deduplicate worker delivery. Restrict them as identity data; they contain no
email, credentials or profile. Do not purge them as ordinary completed-work receipts or
bind their subjects to another account.

## Operations and recovery

The worker needs only `ListUsers`, `AdminGetUser` and
`AdminDeleteUser` on its stage's pool. The API needs no provider deletion permission.

`ops inspect` reports this scope's queue age and custody like every other scope.
After fixing provider, IAM, issuer or network failures, replay retained jobs through the
[worker runbook](durable-worker-runbook.md#user-identity-deletion-recovery). Preserve source
identity, saved targets and fences during recovery or rollback. A provider profile removed
before its username was checkpointed may require exact provider evidence to reconcile;
an empty listing or email match alone does not establish completion.

Never bulk-delete
apparently unbound Cognito users: confirmation and registration can race. Deployment
procedures belong in [infrastructure](infra.md).

## Last active day

The backend keeps the last UTC day each user was active, for two purposes only: the active
users of the [admin user overview](swagger.yaml), live and in its daily history, and the
engagement stage of
[marketing email](marketing-consent.md#lifecycle-properties), which must not send a
re-engagement email to someone who still uses Aura. It holds the day and nothing else: no time, IP address or request detail.
It is overwritten at most once a day and removed with the account. Accounts start without a
day, and nothing backfills one. The history records only each day's counts, never who was
active. A user active only after midnight, before the closed day is recorded, still counts as
active on that day, since only their latest day is kept.

A day counts when a request authenticated as the user, on REST or MCP: with the web app's
Cognito session or with any Aura access token, whether from an OAuth connection, a registered
OAuth client or a personal access token. Integrations that act for the user, such as a shop
plugin, therefore keep its owner active. Anonymous requests and failed authentication record
nothing.

Recording is best effort and never fails the request. It is no account change: the write
leaves the account's version and update time alone, and a day never moves back. Each process
writes a user at most once per day, so a restart or a second process may repeat a write that
changes nothing. Logs of a failed write carry no user data.
