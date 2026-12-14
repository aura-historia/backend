# Listing sources: withdrawal and reinstatement

A ListingSource (a shop, auction house or marketplace) is `ACTIVE` or `WITHDRAWN`. Withdrawing
takes a provider off Aura Historia without deleting anything: the source is hidden publicly,
every ingestion path refuses it, and a background job withdraws its listings. Reinstating lists
it again with its configuration unchanged and restores the listings the withdrawal withdrew.
Deletion (`DELETE /v1/admin/listing-sources/{id}`) is unchanged and still refuses a source with
listings. The [OpenAPI document](swagger.yaml) owns the request and error contract.

## Lifecycle

- **Withdrawal record.** A withdrawal records its reason, `ADMIN` or `CONTENT_NOTICE` with the
  notice ID, its time and the deciding administrator's user ID. Like the
  [targets of content notices](content-notices.md#targets-and-snapshots), the notice ID and the
  user ID are plain identifiers without foreign keys. Reinstating clears the record;
  withdrawing a withdrawn source keeps the first one.
- **Commands.** `POST /v1/admin/listing-sources/{id}/withdraw` (reason `ADMIN`) and
  `/reinstate` take `expectedVersion`, the version of the administrator detail. They require
  the `ADMIN` role and `listing-sources:write`, and a user must decide: internal principals
  have no administrator to record and are refused. A stale version returns `409`, even when
  the source is already in the requested state; with the current version that state is a
  no-op (`UNCHANGED`) that schedules nothing. A content notice decision withdraws through
  `change_listing_source_lifecycle` inside its own transaction, with reason `CONTENT_NOTICE`.
- **Configuration is kept.** Ingestion methods, Shopify and WooCommerce configuration
  (including the webhook secret) and partnership grants stay as they are, so reinstating needs
  no reconfiguration.
- **Serialization.** A lifecycle change locks the source row exclusively. Every ingestion and
  partner write reads the lifecycle under a key-share lock in its own transaction, so a write
  that read `ACTIVE` commits before the withdrawal, whose job then finds it, and every later
  write sees `WITHDRAWN`.

## Hidden publicly

A withdrawn source answers every public read as if it did not exist (`404`, or absent from a
collection): its profile by slug (with its map point), the directory search (items and
`total`), the by-IDs read behind saved searches, coverage, the public overview counts and the
MCP tools built on them. The auctions of a withdrawn auction house are hidden from the
directory, the auction detail and its catalogue the same way.

- The public overview is a stored calculation; the withdrawal shows there after its next
  refresh.
- An anonymous profile response is shared-cacheable and may stay at the CDN until it expires.
- Its listings stay public until the [listings job](#listings-job) has withdrawn them.
- Administrator search-filter views read source names through the same by-IDs read, so they
  omit a withdrawn source like an unknown one.
- Public Party location discovery is Party-level and unchanged.

Administrator reads show the source with its `lifecycle`, `withdrawal`, `version` and the
progress of its listings job, and the administrator search filters by `lifecycle`.

## Ingestion refused

A withdrawn source is refused by every ingestion path. A refusal is a final skip: never
retried, never parked in failure custody and never counted as a rejection, because every
withdrawal leaves commands in flight.

- **Ingestion worker.** Before it looks up or applies any command, the worker locks the source's
  lifecycle in the command's transaction. A command of a withdrawn source completes without
  effect or receipt (`skipped_withdrawn_source`), also when it is redelivered after it was
  applied. This covers asynchronous partner writes and the crawler's, Shopify's and
  WooCommerce's commands, whenever they were submitted.
- **Raw normalization.** A revision of a withdrawn source's stream, captured before the
  withdrawal, completes as `IGNORED` and changes no listing; reapplication skips the stream
  (`LISTING_SOURCE_WITHDRAWN`).
- **Partner and administrator writes.** Synchronous partner writes, delivery changes included,
  are refused with `403`, by the same check that requires the partner's grant; partner and
  administrator reads, delivery reads included, keep working. Every such write also locks the
  lifecycle in its own transaction, so a withdrawal that commits after the check still refuses
  it. No listing of a withdrawn source is restored, by an administrator either (`409
  LISTING_SOURCE_WITHDRAWN`), before the source is reinstated.
- **Shopify and WooCommerce webhooks.** A Shopify webhook finds no source to ingest into and is
  acknowledged without effect. A signed WooCommerce delivery is acknowledged without effect, so
  WooCommerce neither retries it nor disables the webhook a reinstatement relies on.
- **Crawler.** The crawler's scope refresh requests `ACTIVE` sources only, and a source that
  left the scope is no longer crawled. Observations already in flight for it are discarded
  unsubmitted; the ingestion worker covers the time until the next refresh.

## Listings job

Each lifecycle change restarts the source's one job row (`listing_source_listing_jobs`) in the
transaction that commits the change, so the job is durable from the moment the change is. Every
worker that consumes `product-listing-ingestion` runs it in paced rounds: one bounded batch of
listings per transaction, which commits the listing writes, the record of withdrawn listings and
the job's progress together, then a pause. Withdrawing and restoring a listing reprojects it and
churns the search index's vector cache, so the pause bounds that rate; the batch size and pauses
are constants of the [worker](../src/aura-historia-worker/src/listing_source_listing_jobs.rs).
A batch interrupted by a restart commits nothing and is repeated.

- **Withdrawal.** The job of a withdrawn source withdraws its `ACTIVE` listings in ID order
  through the ordinary withdraw change: a change event, a search tombstone and no watchlist
  notification, as for any withdrawal. It records each listing with the version the withdrawal
  left it at (`listing_source_withdrawn_listings`).
- **Reinstatement.** The job of a reinstated source visits the recorded listings and restores a
  listing only while it is still `WITHDRAWN` at its recorded version and not taken down. A
  listing that changed since stays as it is, and so does every listing the withdrawal did not
  withdraw. A [takedown](product-listing.md#takedown) removes the listing's record in its own
  transaction, so the job never visits it. Withdrawing a recorded listing again, while the source is withdrawn or before the
  job reaches it, by a provider's removal, a partner or an administrator, removes its record in
  that write's transaction, so the listing stays withdrawn; the job consumes each record before
  it restores the listing, so exactly one of the two wins. A restored listing starts with unknown
  availability, like any restore, and notifies no watcher.
- **Facts after reinstatement.** Nothing refused while the source was withdrawn is replayed. A
  restored listing gets its availability, and any other change, from its next changed
  observation: the crawler captures a page again when it finds it changed or removed, a webhook
  provider's listing with its next webhook or sync. An observation that did not change since the
  last one applied before the withdrawal leaves the availability unknown. A removal the crawler
  captured between the withdrawal and its next scope refresh, or a deletion webhook acknowledged
  while the source was withdrawn, is not sent again, so its listing is restored although the
  provider removed it.
- **Convergence.** The job follows the source's current lifecycle, so withdrawing during a
  reinstatement's job withdraws the listings it already restored again, and the records of the
  others stay for the next reinstatement.
- **Fairness and failures.** Every batch moves its job behind the other due jobs, so a large
  source does not hold back a later withdrawal. A failed batch commits nothing; its job records
  the failure class and is postponed by a minute for every batch that failed in a row, up to
  half an hour, while the other jobs go on. A successful batch clears the count.
- **Progress.** The first batch counts the listings to visit; the administrator detail shows
  them with the visited and changed counts and the failed batches in a row, as `PENDING`,
  `RUNNING` or `COMPLETED`. A restore can complete having visited fewer listings than it
  counted, when some were withdrawn again before it reached them.
- **Diagnosis.** The worker logs every batch as `listing_source.listing_job.batch` and every
  failure as `listing_source.listing_job.batch_failed`, both with the source's ID; a failure
  carries its class and `failure_record`: `recorded`, `superseded` when the job moved on since
  the batch was claimed (another batch, a restart or its end), whose record stays as it is, or
  `unrecorded` with the `recording_failure_class` of the store or transaction failure. A job whose
  `failedAttempts` keeps growing needs its cause repaired, such as a listing that cannot be
  read; the job then continues where it stopped.

## No duplicate sources

Creating a ListingSource, by an administrator or by approving a partnership application that
proposes a new source, is refused with `409 LISTING_SOURCE_WITHDRAWN` when a withdrawn source
lists the same site: the same host of `url`, compared without case, a trailing dot or a
leading `www.`. Bringing the provider back is a reinstatement of that source.

## Partners

A withdrawn partner source refuses partner writes and keeps its partnership grants. A statement
of reasons to the partner (DSA Art. 17) is out of scope.
