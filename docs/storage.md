# Storage Design and Guardrails

This guide owns durable persistence rules, not a table or port inventory. [Architecture](arch.md) owns layer boundaries; [`migrations/`](../migrations/), adapter code and tests own exact schemas/codecs. Domain and event details belong to their [specialized contracts](README.md).

## Authority and atomicity

- PostgreSQL owns business state and durable execution intent unless a bounded context explicitly documents another authority. Projections and caches are rebuildable, never substitute write models.
- Service-owned transactions commit authoritative changes, required events and local delivery intent together. No database transaction spans provider I/O or claims atomicity with another system.
- External execution must tolerate possible acceptance followed by lost finalization: fence claims/completion, preserve idempotency evidence and define recovery. Queue admission and diagnostic logs are not committed business completion.
- Keep operational receipts, secrets and raw provider evidence out of the outbox, projections and public history unless a separately designed contract requires them.

## Integrity and concurrency

- Constrain identity, uniqueness, references and valid state in storage where practical. Persist declared configuration with its owning state; missing, orphaned or invalid configuration fails closed.
- Decode persisted values explicitly and fallibly. Corruption is an operation error, not absence, normalization or permission to reconstruct defaults. Canonical enum and [object-ID](object-ids.md) encodings remain stable.
- Invariant-critical reads and writes share the appropriate transaction. Racing changes need optimistic version checks or a documented lock order; conflicts are not not-found. Deletion checks must prevent concurrent creation of blocking references.
- Index actual identity, ordering and pagination needs; verify query plans and deterministic tie-breaking. Avoid indexing unbounded evidence merely for convenience.
- Start a long join list from the relation its selective filter restricts. PostgreSQL reorders only the first `join_collapse_limit` relations, so a filter on a later one runs only after the earlier ones have been joined in full. When a paged collection of detail-shaped items is ordered by a table other than the detail read's root relation, select the page of IDs from that table first, then load the details by ID, so the page stays cheap however many joins the detail read gains.
- A pagination cursor carries the last returned position (its sort values and unique tie-breaker), bound to the filter and sort scope that produced it. Never resolve it by locating that row in the current result set: a deleted or no longer matching row must not read as exhaustion, and a cursor from another scope is rejected rather than reinterpreted.
- An entity's `updated` advances for every actual committed change to the persisted state it owns, whatever the writer (command, ingestion, enrichment or maintenance), including meaningful state held in owned related rows and newly accepted evidence. Duplicates, stale results, genuine no-ops, unchanged derived-output/dependency refreshes and processing bookkeeping (leases, receipts, checkpoints, progress) preserve it; rollback discards it with the state. Referenced independent entities keep their own freshness, and dynamically composed values (current FX, evaluation time, viewer-specific presentation) are not owned state.
- Freshness is database-owned and strictly monotonic per entity: writers compute it atomically from the stored value after their concurrency checks through the shared `aura_advance_updated` policy ([migration](../migrations/20260725090000_initial_business_schema.sql)), never from transaction-start `now()`, application hosts, request/provider timestamps or a previously loaded aggregate. Its millisecond precision keeps each advance distinguishable in every representation consumers rely on. Per-entity monotonicity is not a global commit-order cursor; revisions and event fences stay separate concerns.

## Retention, deletion and expiry

Geographic provider evidence has purpose-specific retention and cache-isolation rights;
single-use or private evidence MUST NOT silently become reusable dealer data. The
[geography contract](geography.md#provider-terms-and-retention-gate) owns these rules.

- Enforce logical expiry when credentials, proofs or receipts are used, independently of physical cleanup. Cleanup is bounded and recoverable; unfinished work is not successful housekeeping.
- Retention windows must cover the documented replay/recovery horizon. Cleanup or owner deletion MUST NOT erase an independently required ordering, withdrawal, deletion or successful-command fence.
- Domain withdrawal, physical deletion and personal-data erasure have different contracts. Define reference, history and external-effect consequences before deletion; retained facts must not depend on accidental cascades.
- Store hashes, or inputs from which a secret is derivable only with a key held outside the database, rather than reusable bearer secrets. Where short-lived raw exchange material is unavoidable, restrict it to that exchange and exclude it from logs, the outbox and projections. Consume one-time credentials atomically, roll back failed exchanges and revoke related credentials on owner deletion.

## Users and email-marketing consent

Purpose/address consent, double opt-in, synchronization, provider webhooks, evidence and recovery are owned by [marketing consent](marketing-consent.md). Consent decisions remain authoritative locally; provider membership is separate external state. Do not duplicate that workflow contract here.

## ProductListing events and revisions

Aggregate concurrency, projection ordering and derived-content source revisions are distinct fences. The immutable semantic journal is not a generic outbox; raw capture and normalization evidence are not canonical domain events. [ProductListing](product-listing.md#persistence-contract) owns keys, revision semantics and source contracts; [event flow](events/flow.md) owns selected routes.

Provider-observation receipts enforce their logical replay window on use. Expiry/cleanup must not alter immutable raw revisions or erase independent source-order fences; delayed cleanup cannot extend deduplication guarantees.

## ProductListing ingestion command receipts

Successful execution and its receipt commit together. Matching commands replay without effects; conflicting verified semantics fail closed. Receipts are not admission or rejection history, have no TTL and survive listing/source deletion so an executed command cannot become executable again. They remain outside the outbox and public history; see [ingestion submission](product-listing.md#asynchronous-ingestion-submission).

## Historical facts and valuations

- Notification snapshots survive deletion of their referenced listing; separate delivery intent commits with creation. Historical eligibility uses immutable event time and the applicable active/notification interval, not only current watch state. Quota reconciliation and watch changes serialize against authoritative lifecycle/quota state.
- PostgreSQL owns complete validated immutable FX snapshots. Valuations use persisted snapshots, not live provider reads; sale history pins its exact observation basis. Search continuation preserves its initial valuation basis. Missing/partial snapshots fail instead of inventing rates; FX capture alone does not rewrite historical matches or trigger unrelated notifications.

## Evolution and operations

Schema changes and changes to the outbox trigger selection require compatibility, migration and activation review: a capture trigger and its dispatcher codec ship together. A migration is not proof that a route or cleanup job runs. [Event flow](events/flow.md) owns propagation contracts, the [worker runbook](durable-worker-runbook.md) owns custody/recovery, and [infrastructure](infra.md) owns deployment operations.
