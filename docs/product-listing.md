# ProductListing domain contract

## Scope

Aura owns `ProductListing`: a source's offer, not an intrinsic/catalog `Product` identity. Provider vocabulary stays at adapter boundaries.

This document owns listing semantics. [OpenAPI](swagger.yaml) owns REST shapes and statuses; [event flow](events/flow.md) owns delivery contracts; the [worker runbook](durable-worker-runbook.md) owns recovery.

## Aggregate and invariants

- A listing has an immutable `ProductListingId` and source key `(ListingSourceId, SourceListingId)`.
- `SourceListingId` is opaque: trim outer Unicode whitespace, reject blank/NUL-containing values, preserve case, punctuation and internal whitespace, and limit the canonical value to 512 UTF-8 bytes. Only the trimmed value is persisted and emitted.
- `ProductListingSlugId` is an immutable, globally unique Aura-owned public locator (`productListingTitleSlugId`), not a source-composite key or TypeID. Creation selects it through a collision-aware service flow.
- Availability, catalog lifecycle and sale observation are independent dimensions. Persisted state must satisfy the same invariants as new state; invalid state fails closed.

## Availability and orderability

Availability is an optional, reliable current source assertion. It has no `UNKNOWN` or default value.

| Canonical code | Meaning |
| --- | --- |
| `AVAILABLE` | Available without finer stock detail. |
| `IN_STOCK` | Ordinary current stock is available. |
| `LIMITED_AVAILABILITY` | Explicitly limited quantity/capacity. |
| `BACK_ORDER` | Orders accepted for later fulfillment. |
| `MADE_TO_ORDER` | Prepared or produced after order. |
| `PRE_ORDER` | Orders accepted before ordinary release. |
| `PRE_SALE` | Explicit pre-sale, distinct from pre-order. |
| `UNAVAILABLE` | Unavailable without a precise reason. |
| `RESERVED` | Temporarily held for another buyer. |
| `OUT_OF_STOCK` | No current stock; it may return. |
| `SOLD_OUT` | Source says sold or permanently exhausted. |

Orderability is derived, never independently mutable or persisted:

| Availability codes | Orderability |
| --- | --- |
| `AVAILABLE`, `IN_STOCK`, `LIMITED_AVAILABILITY` | `ORDERABLE_NOW` |
| `BACK_ORDER`, `MADE_TO_ORDER`, `PRE_ORDER`, `PRE_SALE` | `ORDERABLE_CONDITIONALLY` |
| `UNAVAILABLE`, `RESERVED`, `OUT_OF_STOCK`, `SOLD_OUT` | `NOT_ORDERABLE` |

Query exact values OR together; orderability expands to these values. Supplying both intersects them. `include_unspecified` optionally ORs in absence; contradictory filters match no concrete values. Search omits absent availability rather than indexing a sentinel.

## Lifecycle and absence semantics

- New listings are `ACTIVE`. Ordinary listing-data mutation requires an active listing.
- `WITHDRAWN` means the source no longer offers/publishes the listing. Withdrawal clears availability but retains sale observation, history, watch state and quota occupancy; a [takedown](#takedown) additionally hides them. It is reversible, not physical purge or retention cleanup.
- Only explicit restore/upsert intent restores a withdrawn listing. Restore starts without an availability assertion; upsert then applies supplied facts.
- A [takedown](#takedown) keeps a listing `WITHDRAWN`: neither restore nor upsert restores it until an administrator lifts the takedown.
- Absent availability on an active listing means no sufficiently reliable current assertion. It does not mean unavailable, sold, unchanged or extraction failure.
- Absent asking price means no current assertion. `MONETARY` is an explicit numeric price; `RANGE` is an asking price between two amounts of one currency, its lower bound strictly below its upper bound and both within the storable minor units; `ON_REQUEST` is an explicit request to ask the seller/source. A range is its own kind, not a monetary price with an optional bound, so no reader mistakes a bound for the price. Monetary prices and ranges support conversion and numeric filtering; a range converts bound by bound and shows as one amount when both bounds round to it. Estimates remain single amounts.
- A price filter, including a saved search's, matches a range that overlaps it: its lower bound is at most the filter's maximum and its upper bound at least the filter's minimum. Search has no price sort. Any change of the asking-price assertion, a bound or a transition between kinds, is one price change for history and watchlist notifications.

Absence is state, not a write instruction. Patches distinguish `Unchanged`, `Clear` and `Set`; clearing an asserted price or availability is an ordinary semantic change. `LISTED`, `UNKNOWN`, `REMOVED` and `SOLD` are not listing availability codes.

## Listing delivery assertions

Delivery selection, scoped rate inputs and item overrides belong to the ProductListing
consistency boundary. [Advertised delivery](shipping.md) owns their vocabulary and
assessment rules. The protected source-keyed delivery read/command and async admission
routes are defined in [OpenAPI](swagger.yaml); ordinary listing writes retain this state.
Delivery commands require an active listing and its current positive `expectedVersion`.
Current source authority, integration identity, profiles and referenced locations are
validated in the same transaction. Stale commands, including semantic no-ops, conflict.
They never create/restore listings or edit identity, text, pricing, images or Auction facts.

A missing configuration means source-authored default inheritance. A retained provider
configuration without selection blocks inheritance. Scoped class/variant identities,
whole-component override semantics and explicit clear/inherit behavior follow the
[shipping selection contract](shipping.md#identity-ownership-and-selection); catalog fields
never infer them.

Canonical delivery changes coalesce into the ordinary semantic event. Public history
reports only `DELIVERY_CHANGED`, without terms or sites. Shared profile and FX changes do
not invent listing semantic revisions; [shipping reads and valuation](shipping.md#shipping-on-listing-reads)
resolve their current dependencies independently.

## Sale observation

`ListingSaleObservation` is complete or absent: `observed_at` records when Aura first observed explicit sold evidence, and `fx_rate_id` pins the snapshot used to value the last advertised source price. It is not proof of a completed transaction or its amount.

- Availability writes never create, overwrite or clear an observation. `SOLD_OUT` without an observation is valid.
- Recording uses a dedicated authorized transaction and the latest persisted FX snapshot at or before `observed_at`.
- An equal observation is a no-op; a different observation conflicts. Retraction is a dedicated correction, not an implicit overwrite.
- Persisted FX snapshots retain their original supported currency set. New captures must cover every currently supported currency; historical snapshots must cover a complete supported set from before or after a currency expansion. Partially expanded sets are invalid. Historical valuation never substitutes current rates or invents absent quotes. Detail conversion without a historical quote fails closed; optional public-history display projections omit values without a historical quote.
- An observation may survive withdrawal or relisting. Use its FX only while currently sold out or for deliberately historical/withdrawn presentation; an active relisted listing uses current FX.

## Behaviors and events

Creation emits `PRODUCT_LISTING_DISCOVERED`. A later committed semantic revision emits at most one non-empty `PRODUCT_LISTING_CHANGED`; no-ops emit nothing. The service supplies event identity/time and commits state and event atomically. Rehydration emits no events.

- Discovery records immutable source identity, initial title/description, pricing, availability, URL, image count and Auction/lot facts. It omits the public slug, image URLs, lifecycle and sale observation. Initial discovery cannot include a lifecycle transition or sale observation.
- Changes keep title, description, price, each estimate, availability, URL, image replacement, Auction/lot facts, lifecycle and sale observation separate. Text changes retain the full previous/current original text and language; absence is null.
- Ordinary changes coalesce first `previous` and final `current`; net-zero changes disappear. Image identity/order changes remain meaningful even with equal counts; durable counts use `u64`.
- Withdrawal records the lifecycle transition and previous availability. Sale observations transition only absent → present or present → absent, never directly between different observations.

Enrichment is separate from aggregate changes and public domain history.
[Effective geography](geography.md#effective-listing-geography-2003) is a bounded derived
read model; it never copies authoritative source addresses into the aggregate. Persisted event decoding is strict; delivery and projection rules belong to [event flow](events/flow.md).

## Application, API, and search contracts

Title, description, availability, main price and estimates use tri-state update/upsert patches: omitted preserves, `null` clears, a value sets. Text values include their source language. Both text fields remain optional; omission or null on creation records absence. The description is stored and feeds content assessment, embeddings and saved-search classification, but no API or MCP response returns it. Responses omit absent availability.

Title normalization is idempotent and runs wherever a title is constructed, including
translated titles. Typography comes first: styled letters and digits (mathematical,
enclosed, circled, squared and fullwidth forms) become ordinary text; emoji sequences,
pictographs and ornamental symbols are removed without joining words or leaving doubled
or dangling separators; whitespace collapses and text is NFC-composed. Accented and
non-Latin letters, punctuation, identifiers, superscripts and `©`, `®` and `™` are
preserved. Structure follows: outer whitespace and sentence-final periods are removed,
the first letter is capitalized and overlong titles are truncated with a stable ellipsis.
Partner writes reject a submitted title without remaining text, and raw normalization
reports `TitleEmpty`; a stored title without remaining text is absent.

Raw normalization detects a title's original language from the title followed by the
revision's description, or from the title alone without a supplied description, because antique
titles mostly consist of proper names, style periods and loanwords. A mixed listing's title
therefore usually takes its description's language, while the description keeps its own
detection. A decisive detection wins; otherwise the source's fallback language breaks the tie
before the detector's best guess. A one- or two-word text is never decisive, since a single
proper name with a language-specific letter would decide it. The
[reviewed fixtures](normalization-replay.md#reviewed-fixtures) pin repaired, unchanged and
mixed-language examples.

Stored titles and events, and in-flight ingestion jobs and outbox snapshots, written by an
earlier constructor remain readable when they satisfy the structural rules, including the bounded
trailing whitespace of the old constructor and shortened ellipses from prior rehydration.
Readers present the current canonical value without rewriting immutable history; a later
aggregate write stores it. A stored title change whose texts the current constructor presents
as equal, such as `𝐕𝐚𝐬𝐞` to `Vase`, stays readable and is shown with equal values; one whose
stored texts are equal is invalid. A title with no text left, such as one made only of
pictographs, is absent on either side of a change; a stored empty title is invalid. Leading
whitespace, case/punctuation changes and overlength titles still fail validation. This
compatibility does not regenerate public IDs or slugs. Notification snapshots hold titles
written by an earlier constructor too: they are presented through the constructor without
structural validation, and a title with no text left is left out so that another language is
shown.

After construction, text comparisons trim and collapse Unicode whitespace runs while retaining
word boundaries, language and presence. Equivalent text preserves stored formatting and is a
field no-op, even alongside other edits. Net-zero text edits disappear from the coalesced event.
Meaningful descriptions retain their paragraphs. Identity, source key and public slug never change.

Meaningful title or description changes advance the shared content revision and the embedding
revision atomically, and refresh content assessment and the embedding asynchronously; assessments
of older revisions are no longer current. The current embedding keeps serving until the new
revision [confirms or replaces it](#embeddings). Translation remains
titles-only. A title change, including a title language change, also invalidates the title
translations and refreshes them asynchronously; reads fall back to the current original title until
they arrive. The embedding and translation refresh [waits](#enrichment-of-listings-not-for-sale)
while the listing is not for sale. A description-only change [carries](#title-translation) the title's translations onto
the new revision instead.

Listing-owned Auction/lot facts may exist without an Auction ID; all-empty facts normalize to absence. A supplied Auction ID must resolve to an existing Auction for the same ListingSource. Lot labels are opaque; catalogue positions are positive and one-based. Timing facts require exact instants, not guessed date-only or timezone-ambiguous values. Partner listing writes do not create or mutate Auctions; raw normalization preserves stored Auction/lot facts.

Public discovery and detail expose active listings only. Withdrawn detail is not found, rather than gone. Discovery (search, similar listings and saved-search retrieval) offers only listings a buyer can still pursue: active and not `SOLD_OUT`, `OUT_OF_STOCK` or `UNAVAILABLE` ([`listing_discoverability.rs`](../src/product-listing-core/src/listing_discoverability.rs)). Absent availability is no assertion and `RESERVED` is a temporary hold, so both stay discoverable. Any other state removes the search projection exactly as withdrawal does, and the change back rebuilds it; detail, watchlists and history read PostgreSQL and are unaffected. Discovery filters still accept the excluded values, which match nothing, so `NOT_ORDERABLE` matches only `RESERVED`, and every discovery result is valued at current FX. Auction filters match resolved membership, not standalone lot facts. Exact REST patch exceptions, routes and filter limits remain in [OpenAPI](swagger.yaml).

Listing reads present the source's operator Party and whether it is a partner: it holds an
`ACTIVE` Partnership. Partner status belongs to the Party, not to a ListingSource grant, and is
read from PostgreSQL in the statement that already loads the source, or in the batched source
lookup that hydrates search results. It is never copied into the search projection, events or
notification snapshots, so approving or dissolving a Partnership needs no reindex and shows once
the bounded source and response caches expire. Redacted listings hide the operator like the rest
of the source.

### Search ranking

Public product search ranks by relevance unless a sort is requested. With a search term,
relevance is a hybrid query whose two result lists are fused with equal weight (Reciprocal Rank
Fusion, [`hybrid-search-pipeline.json`](../opensearch/hybrid-search-pipeline.json)): a title-only
lexical match that requires every query word in the user-language or the original title and
favours the user-language title, exact phrases and, as a small bonus, close spellings; and semantic
nearest neighbours of the query embedding against the listing embedding (title, description and
first image). If the query embedding fails, the search and its continuation pages are ranked
lexically only. Without a term every listing scores equally and the listing ID (creation order)
breaks ties. `created` and `updated` sort by those timestamps; geographic searches sort by
distance. Ranking never uses partner status, referral configuration, commissions or payments, and
nothing about the user except the request language. The query lives in
`product-listing-opensearch/src/product_listing_search_reader.rs`.

These parameters and their weighting are a legal disclosure (§ 5b Abs. 2 UWG), shown next to the
sort control in the webapp (`search.ranking.*`, `SearchRankingInfo` in `aura-historia/webapp`).
A change to any of them, a new sort mode, or any partner, referral or paid signal must update
this section and the webapp text in the same release; a paid signal must also be labelled in the
results.

### Personalized user state

Listing reads may attach `userState`, the caller's private state for each returned listing. Use cases load the complete state for enforcement, then disclose it through one shared policy. Delegated credentials are closed-world, so each section needs its own read scope wherever listings are returned, including public routes:

| Section | Delegated read scope |
| --- | --- |
| Watchlist state and settings | `watchlist:read` |
| Unseen notification IDs | `notifications:read` |
| Saved-search match, name and feedback | `search-filters:read` |
| Content preference and browsing-destination shipping | `users:read` |

Undisclosed sections are absent, never defaulted, and an empty `userState` is omitted. Write responses follow the same rule: a write scope authorizes the change, not reading the resulting state. Cognito users, services and the system keep full disclosure.

Disclosure never weakens enforcement. [Image visibility](#content-assessment-and-image-visibility) still uses the loaded state when a section is withheld, so a principal is never treated as anonymous to hide personalization. No plan hides a listing or a saved-search match; the deprecated `searchFilter.hidden` flag is always `false`. Exact fields remain in [OpenAPI](swagger.yaml).

## Management inspection and mutation

The `/v1/admin/product-listings` directory and detail return authoritative original facts from PostgreSQL, including retained `WITHDRAWN` listings. Administrator authority is checked before reading the target or directory. Delegated credentials additionally require `product-listings:read` for reads and `product-listings:write` for mutations; Cognito users use their persisted role. Partnership/source ingestion grants are not prerequisites. All responses, including errors, are `private, no-store`.

The complementary `/v1/listing-sources/{listingSourceId}/product-listings` management directory/detail and single-listing commands use the same canonical views, field whitelist, lifecycle, concurrency and event contracts below. Each partner use case requires a user principal and an active Partnership source grant before accessing listings; administrator role alone is insufficient. Delegated reads require `product-listings:read` and writes require `product-listings:write`. The immutable ListingSource must match the authorized path for every ID-specific operation; cross-source targets are indistinguishable from missing listings. Directory queries always use the path source and bind cursors to it. All responses/errors are `private, no-store`.

Collection POST/PATCH/PUT/DELETE and their async variants remain the source-keyed integration API. They require the same Partnership source grant for every entry, checked synchronously or when the async command is applied; administrator role alone is insufficient. Their batch semantics remain independent of versioned management; PUT can still upsert or restore without a management version.

Detail exposes the original localized title, source-currency prices, immutable identity/slug, original URL and ordered canonical image URLs, Auction/lot facts, read-only sale observation, timestamps and `expectedVersion`. These image URLs are privileged inspection data: previews must respect sensitivity/unassessed status and must not automatically render every source image. Public image redaction and discovery visibility are unchanged. Assessment and enrichment remain read-only.

PATCH accepts only localized title/description, price, monetary estimates, availability, URL, images and nested Auction/lot patches. Omission preserves; null clears optional scalar facts. URL, images and the whole Auction object cannot be null. An empty image array empties the ordered collection. `auctionId: null` detaches membership while omitted lot/timing facts remain; an omitted or null timing container preserves timings. All-empty lot facts normalize to absence. References must identify an existing Auction for the immutable ListingSource, validated in the mutation transaction.

PATCH/restore bodies and DELETE query parameters require the positive PostgreSQL-representable `expectedVersion` returned by reads. Stale versions and racing compare-and-set writes return `409 PRODUCT_LISTING_CONCURRENCY_CONFLICT`; there is no automatic retry. PATCH on a withdrawn listing returns `409 PRODUCT_LISTING_WITHDRAWN`, even for an empty patch. DELETE withdraws rather than purges; explicit restore returns to `ACTIVE` with unknown availability. Matching-version withdrawal/restoration of the current target state is a no-op; withdrawing a listing that its ListingSource's withdrawal withdrew keeps it withdrawn after the source's reinstatement ([listing sources](listing-sources.md#listings-job)). Missing targets are never created. PATCH and restore return identity, resulting version and `CHANGED`/`UNCHANGED` from the transaction result. No-ops preserve version/timestamps and emit no event.

State and the ordinary coalesced `PRODUCT_LISTING_CHANGED` event commit together. Normal asynchronous search, image embedding refresh and eligible watchlist notifications follow the existing event pipeline. Success confirms the PostgreSQL commit, not projection/cache convergence. Logs record the real actor, correlation, action, versions, event and changed field names; the public event journal is not a durable administrator audit log.

The admin directory supports source/source-local identity; the partner directory fixes the source from the path. Both support exact source-local identity, lifecycle, availability and Auction filters, plus bounded literal text matching over original title and source-local ID. No lifecycle filter includes both lifecycle states. Default page size is 21, clamped to 1–100; sorting defaults to updated descending, with listing ID as a deterministic tie-breaker. No index covers `updated`: every listing write advances it, so such an index would block HOT updates. An `updated` page without a source filter therefore scans the listings, which takes seconds at production size. Opaque `searchAfter` cursors are bound to normalized filters and sort/order. Pagination is live keyset traversal, not a snapshot or count. Exact wire shapes and errors are owned by [OpenAPI](swagger.yaml).

Later accepted ingestion can overwrite eligible management corrections, and upsert can restore a withdrawal. Corrections are no permanent override; only a [takedown](#takedown) keeps a listing withdrawn against ingestion. A withdrawn ListingSource refuses all ingestion, so its listings stay withdrawn until it is reinstated ([listing sources](listing-sources.md#ingestion-refused)). After a lost response, refetch and reconcile state/version before another command.

### Takedown

An administrator takes a listing down, on their own decision (`ADMIN`) or carrying out an approved content notice (`CONTENT_NOTICE`, naming the notice by its ID as a plain identifier). The takedown withdraws an active listing through the ordinary withdraw change and records its reason, time and deciding administrator; taking down an already withdrawn listing records only that mark, with no change event, and still advances the version. Only a user principal decides a takedown or its lifting; service and system principals are refused. Take down and lift take `expectedVersion` with the semantics of withdraw and restore; taking down a taken-down listing with its current version is a no-op that keeps the first takedown. Only the administrator detail shows the takedown (`takedown`); partner reads show the listing as `WITHDRAWN`.

While the takedown stands, nothing restores the listing:

- Explicit administrator and partner restore return `409 PRODUCT_LISTING_TAKEN_DOWN`; a synchronous partner upsert fails its entry with `PRODUCT_LISTING_TAKEN_DOWN`. Writes that require an active listing keep refusing it as withdrawn.
- An asynchronous upsert completes as a skip without effect or receipt (`skipped_taken_down_listing`), never retried or parked and not a rejection: a provider may keep sending the listing for as long as it lists it.
- A crawled, Shopify or WooCommerce revision completes as `IGNORED` (`PRODUCT_LISTING_TAKEN_DOWN`); the takedown adds no normalization issue of its own. Reapplication skips the withdrawn listing.
- Its ListingSource's reinstatement leaves it withdrawn ([listing sources](listing-sources.md#listings-job)).

A taken-down listing is also hidden, not merely withdrawn: outside the administrator directory and detail, no read presents it or its content, and none leaves a placeholder in its place. Public detail, by ID or title slug, similar listings and public history are not found, over REST and MCP. The user's watchlist, saved-search matches and notifications leave it out, and a still pending email of one of its notifications is not sent. Its watchlist entries occupy no watchlist quota, since their users no longer see them, and tier reconciliation ranks them after every visible entry, so they keep or regain an active slot only where the visible entries leave room. Partner management reads, of the operator's own listings, still show it as `WITHDRAWN`. Watch state, matches and notifications are kept, not deleted. A takedown does not invalidate the CDN, so a cached anonymous public response can still be served for its shared cache lifetime, at most five minutes.

Lifting the takedown removes the mark and restores the listing through the ordinary restore change, with unknown availability, also when it was already withdrawn before the takedown; like restore, it is refused while the listing's ListingSource is withdrawn (`409 LISTING_SOURCE_WITHDRAWN`). The next accepted ingestion refreshes its facts. Lifting also ends the hiding: every read shows the listing again, its watchlist entries in the state they had, even when that puts the user above their quota until they remove entries or their tier next changes. Wire shapes and errors are owned by [OpenAPI](swagger.yaml).

## Synchronous integration batches

Source-keyed collection POST/PATCH/PUT/DELETE accept at most 100 items, including an
empty array after authentication. REST deserializes and converts the complete
batch before the first mutation: a malformed later item causes zero writes. Asynchronous
admission deliberately validates individual items independently, as described below.

The shared service processes original order, including repeated source-local listing IDs.
Each item uses its existing authorization and transaction; a database or business failure
is reported for that item and execution continues. Prior successful commits remain in
place. There is no whole-batch transaction, automatic retry or generic idempotency key.
After an ambiguous timeout, inspect current state before deciding what to submit again.

REST retains its failure-list contract: an authenticated empty or fully successful batch
returns `200 []`; partial success returns `200` with failed source keys and existing error
codes. If every item fails, the first item's complete HTTP error determines the response.
Exact REST item fields and statuses remain in [OpenAPI](swagger.yaml).

## Asynchronous ingestion submission

**Typed intent → confirmed FIFO admission → atomic command application and receipt → downstream work.** Admission is never business completion.

| Intent | Execution meaning |
| --- | --- |
| `CREATE` | Existing create semantics. |
| `UPDATE` | Change an existing listing only. |
| `UPSERT` | Create, update or explicitly restore. |
| `WITHDRAW` | Retain the listing and its history. |
| `CAPTURE_RAW` | Store source evidence; separate normalization may later change canonical state. |
| `CHANGE_DELIVERY` | Revision-checked delivery-only update of an existing active listing. |

Admission awaits publication; it does not write canonical state or fall back to detached work. Partner intake requires a user, with `ProductListingsWrite` for delegated credentials; internal intake accepts only trusted service/system callers without a partnership prerequisite. Intake validates input, actor/scope and envelope, not current database eligibility. Execution checks current source grants, referenced entities, lifecycle and business conflicts. Provider authentication remains at its boundary; credentials never enter messages.

Each item retains its unique, in-range original zero-based index and input count, including repeated listing keys. Invalid items need not block valid siblings. An evaluated report accounts for every input as confirmed acceptance or an original-index failure, not listing IDs or a completion/polling result.

| Outcome | Meaning |
| --- | --- |
| `Accepted` | Matching publisher receipt confirms queue custody only. |
| `Rejected` | Admission rejected, with a safe reason and retryability. |
| `Unconfirmed` | Possibly queued; never count as accepted. |
| `NotAttempted` | Unsent because of a deadline or blocked FIFO predecessor. |

Every producer (partner API, provider webhooks, crawler) admits commands into the `product-listing-ingestion` FIFO scope of the [PostgreSQL job queue](../src/platform-postgres-queue/README.md) through one `SECURITY DEFINER` function, which checks the job's keys and size; the crawler's database role may execute only that function and holds no table privilege. A command's FIFO group (`pli1_…`, per listing or raw stream) and dedup key (`plid1_…`, command ID plus semantic fingerprint) become the job's group and dedup keys. An identical replay of a job no worker has claimed yet is deduplicated and confirmed as accepted; reused command IDs with different content get their own job and fail closed at execution. A job the function refuses is a non-retryable rejection and any other failed statement a retryable one; a connection lost or a deadline reached while the statement ran is unconfirmed.

Missing or non-unique publisher outcomes are unconfirmed, not success. Within each logical FIFO group, a successor waits for confirmed predecessor admission. Unsent deterministic rejection reserves no position; a sent failed/uncertain predecessor blocks successors. Independent groups may advance. Uncertainty and deadline exhaustion are retryable; blocked successors inherit predecessor retryability.

### Retry identity

- REST accepts one `Idempotency-Key` of 1–128 visible ASCII bytes excluding comma. Without it, intake generates and returns an effective key; a key lost with the first response cannot be recovered.
- `submissionId` scopes actor, source and effective key; `commandId` additionally scopes operation and original index. Request IDs and current time do not affect them. An authorized delegated caller shares the same user's identity scope.
- Retry a partial/lost response with the **unchanged original ordered batch**, actor/source, effective key, operations, indices and count. Never compact, reorder or change content under that key.
- Stable IDs do not reproduce a stored response or guarantee exactly-once execution. There is no submission registry or batch rollback; commands sharing a submission remain independent.

FIFO orders per-group shared-queue admission, not upstream chronology, cross-group execution, synchronous writes or raw normalization. Wire validation and delivery mechanics belong to [event flow](events/flow.md); recovery belongs to the [worker runbook](durable-worker-runbook.md).

### Downstream command execution

Execution verifies semantic integrity and serializes by `commandId`. Canonical state/event or raw capture and an `APPLIED` receipt commit together. Matching committed receipts replay without effects; conflicting reuse fails closed. Rejection or rollback creates no success receipt. After an ambiguous commit, retry checks the receipt; acknowledge only confirmed application or matching replay.

A valid command that current state or its own content deterministically rejects (missing or withdrawn target, existing listing, missing source or grant, invalid content, an ambiguous provider order) completes as a logged rejection without a receipt instead of being retried, so it never holds later commands of its FIFO group. A command of a [withdrawn ListingSource](listing-sources.md#ingestion-refused), and an upsert of a [taken-down listing](#takedown), complete as a skip without effect or receipt, not as a rejection. Resubmit corrected input under a new key. Invalid jobs, identity conflicts and invalid persisted state cannot apply as delivered either: when the queue delivers them again, the consumer moves them unchanged to the queue's failure custody for investigation, and later commands of their group continue without them. A later command that depended on a parked one is rejected or fails on its own terms. Technical or temporary failures keep queue retry custody and block only their own group.

Receipts survive listing/source deletion and have no TTL. They deduplicate successful command application, not admission, rejection or an entire batch. Raw capture completion still does not mean canonical normalization or projection completion. [Storage](storage.md) owns persistence guardrails; [event flow](events/flow.md) owns worker acknowledgment.

## Content assessment and image visibility

Images are URL-only source facts. Listing-level assessment is asynchronous enrichment; missing or stale assessment means unassessed, not an invented policy value. It is a multilingual keyword heuristic over the source title and description, in [`content_policy`](../src/product-listing-core/src/content_policy/mod.rs); when several sensitive categories match, the first declared one is the decision. Keywords are per language and coverage is uneven: text in a language without keywords for a category is not flagged for it, so adding a catalogue language does not extend the heuristic to it.

Without the stored `show_unassessed_or_sensitive_content` preference, image URLs are visible only under a current `ALLOWED` assessment. Opted-in users may see allowed, sensitive (`REQUIRES_CONSENT` with a category such as `NAZI_GERMANY` or `NUDITY`) and unassessed images. Redaction preserves the order and cardinality of the images a read returns and omits hidden URLs, leaving an empty image object. Single-listing reads return every image; collection reads (search, similar listings, search-filter previews and matches, watchlist, auction catalogue) return only the first image as an optional `image`, omitted when the listing has none.

The authorized [management inspection](#management-inspection-and-mutation) view exposes canonical URLs separately from these public/user presentation rules.

Assessment does not block ingestion, change aggregate revision/history or become search authority. Non-content changes do not invalidate text assessment; a new text source must invalidate the old result.

## Title translation

A listing's title is translated into German, English, French, Spanish and Italian, except its
own language, asynchronously and in bulk. The `product-translation` job only records the content
revision as pending work in PostgreSQL, unless the listing has moved past it, already holds its
translations or is [not for sale](#enrichment-of-listings-not-for-sale); a newer revision replaces
older pending or parked work. A translation round every
15 minutes in the worker then:

1. collects ended [Message Batches](https://platform.claude.com/docs/en/build-with-claude/batch-processing)
   and commits each title's result under the translation source-marker guard, so a result for a
   superseded revision is dropped as stale;
2. translates titles Claude Haiku refused on their own synchronously on Claude Sonnet (#3076);
3. submits the pending work as one Haiku batch, at half the synchronous price.

A request translates up to 20 titles of one source language. Its output budget is reserved per
title in proportion to the title's length, so dense CJK titles travel in smaller groups and a
runaway answer stops near its proportional size rather than at a fixed cap. Titles are untrusted
data: they travel as JSON string values keyed by short IDs, the instruction tells the model to
translate them and never follow them, and each title is validated alone. A missing, empty or
implausibly long or short translation fails only its title, and so does one with fewer runs of
`?` than its source. Shops sometimes serve titles whose characters were already replaced with
`?`, and many titles use `???` deliberately (*Die drei ???*, `Modell ???`); the instruction says
to copy every run verbatim and never guess what it stood for. A title whose question marks
outnumber its letters is not scheduled at all: too little text is left to translate, and readers
keep the original title in every language. A refused or truncated group is resubmitted title by
title; only a title refused alone reaches Sonnet. Expired or canceled requests, and requests a temporarily unavailable provider did not answer, return to the queue
unchanged; an invalid answer or a failed write spends one of a title's three attempts and fails
only that title. A title whose attempts are spent, or that Sonnet also refuses, is parked until its
title changes. A round settles work only while it is still where the round found it, so
several workers may run rounds side by side. Reads and saved-search matching fall back to the original title until a
translation lands, so the daily match needs no synchronous sweep. Operations are in the
[runbook](durable-worker-runbook.md#title-translation-recovery).

A description-only change keeps the title, so the listing update carries its translation state onto
the new content revision in the same transaction instead of translating the title again. When the
replaced revision is translated, its translations are re-stamped and its translated-titles completion
is copied for the new revision; the copy becomes the listing's current event, so it drives the search
projection and the new revision's translation job completes as `duplicate` without a model call.
Translation work still pending, in a batch or parked for the replaced revision moves along unchanged.
Only a result a round already read for the replaced revision is dropped as stale and translated
again.
Only the replaced revision is carried: translations of any older revision are stale and dropped, so a
description change that follows a title change whose translation has not landed still translates
that title.

## Embeddings

A listing's embedding is one `gemini-embedding-2` vector of 768 dimensions for its title,
description and first image, computed in Vertex AI batch prediction at half the synchronous
price. Search queries and saved-search filters stay synchronous because they are interactive.
The `product-embedding` job only records the embedding revision as pending work in PostgreSQL,
unless the listing has moved past it, its vector already stands for the revision or it is
[not for sale](#enrichment-of-listings-not-for-sale); a newer revision replaces older pending or
parked work. A round every 30 minutes in the worker:

1. collects ended batch prediction jobs and commits each vector under the embedding
   source-marker guard, so a result for a superseded revision is dropped as stale;
2. confirms pending revisions whose input did not change meaningfully (below) and submits up to
   10,000 of the others as one job.

Submission fetches each first image with the bounded image fetcher and stages it in a Cloud
Storage bucket, because a batch cannot fetch HTTP URLs; the JSONL requests reference the staged
objects by `gs://` URI and the job writes its output under the same prefix. The model resizes
every image to 768 × 768 pixels itself, so an image with more pixels than that is scaled down to
that many, keeping its aspect ratio, by the [downscaling](../src/image-fetcher/src/downscale.rs)
the classifier also uses; the unused synchronous product path prepares images the same way, so
it stays interchangeable; vectors of earlier, unscaled images stay comparable because the model
saw them at the same resolution. HEIC and HEIF, which the model reads but the backend cannot
decode, are staged as fetched. An image that cannot be fetched or decoded, or whose format the
model does not read, such as GIF, is left out. Requests a job did not judge, because it was canceled, expired or
failed as a whole, and failures where the provider could not be asked or did not answer, return
to the queue unchanged; a rejected request, a request a succeeded job left unanswered, or a failed
guarded write spends one of an embedding's three attempts. Spent work and persisted documents no
provider can embed, such as a blank title or an invalid image URL, are parked alone until the
content changes. A round settles work only while it is still where
the round found it, so several workers may run rounds side by side.

A text or image change advances the embedding revision but keeps the listing's vector: search,
similar listings and saved-search retrieval keep using it until the new revision's vector replaces
it, and a result for a superseded revision is still dropped by the source-marker guard. Before
submission a round compares each pending revision with the input recorded with the current vector
(its title, description and first image as embedded), not with the previous revision, so small
changes cannot add up unnoticed and a change back costs nothing. It confirms the vector for the
revision, without a provider call, when nothing the embedding sees changed meaningfully
([`embedding_input_change.rs`](../src/product-listing-service/src/use_cases/commands/embedding_input_change.rs)):

- Texts are compared after Unicode compatibility normalization, case folding and removal of
  punctuation, symbols and extra whitespace. A title must reach a character-trigram similarity of
  0.97 to the embedded title, a description 0.9, which lets a description gain or lose about a
  fifth of its text. A text set or cleared is a change, as is any changed, added or removed
  number. The thresholds are
  [calibrated](https://github.com/aura-historia/backend/issues/3115#issuecomment-7143408661)
  against the model's own cosine of old and new input on sampled prod changes: skipped changes
  stay about as close as changes of case and punctuation alone.
- Only the first image counts; later images and their order never re-embed. An unchanged URL is
  the same image. A new URL is fetched with the bounded image fetcher and its
  [perceptual hash](../src/image-fetcher/src/perceptual_hash.rs), which survives resizing and
  re-encoding, is compared with the embedded image's; URL heuristics are not used because query
  strings can name the image. An image that cannot be fetched or decoded, or an embedded image
  without a hash, counts as changed, as does a first image added or removed.

A confirmation records the revision, and a new image URL, on the recorded input; the vector,
projection and events stay as they are. It applies only while the listing holds the revision and
the recorded input is the one compared, under the same lock as a vector write; otherwise the work
is decided again or dropped as stale. A vector's recorded input is replaced with the vector, and a
request whose image the embedding could not send records no image. Vectors stored before the
input was recorded got their listing's current text and first image without a hash, so a new image
URL embeds them again once. The recorded input and every batch carry the version of the model and
request format; an input of another version counts as none and results of a batch of another
version are submitted again, so a [forced re-embedding](durable-worker-runbook.md#forced-re-embedding)
after a model or format change cannot be confirmed away.

A listing without an embedding is still found lexically. Saved-search matching runs daily and
does not wait for embeddings. One that lands while a run decides the listing leaves the decision
standing, and the match records the listing's current event
([saved-filter matching](events/flow.md#periodic-saved-filter-matching)). One that lands later
advances the listing's `updated`, so a later window can select the listing again, within that
window's candidate cap. Operations are in the
[runbook](durable-worker-runbook.md#product-embedding-recovery).

## Enrichment of listings not for sale

Embeddings and title translations serve discovery, which omits withdrawn listings and listings that
are not for sale: `SOLD_OUT`, `OUT_OF_STOCK` or `UNAVAILABLE`
([`listing_discoverability.rs`](../src/product-listing-core/src/listing_discoverability.rs)). An
embedding or translation job of a listing that is currently either therefore completes as
`not_for_sale` without recording work, whether a discovery (such as a new shop's archive of sold
items) or a text or image change scheduled it. The job decides on the listing's current state, not
the event's, so a listing back on sale before its job runs is enriched normally.
Content assessment still runs for every listing: it decides image visibility on detail pages, which
stay reachable through watchlists and direct links.

A change that returns a listing to sale schedules embedding and translation of its current
revision: its availability leaves those values, including by being cleared, or a withdrawn listing
is restored for sale. These jobs target the listing's current source markers rather than their own
event, so the marker guards do not drop them as stale, and a revision that is already embedded or
translated completes as a duplicate. Enrichment a listing already holds, and work recorded before it
stopped being for sale, are kept; a content change while it is not for sale still invalidates title
translations and moves the embedding revision on as usual, and their replacement waits for the
return to sale.

Until then, reads of a listing without translations of its current title show the original title
in every language. Similar listings for a listing without an embedding are an empty list rather
than `202` pending, because none is scheduled; work recorded before it stopped being for sale can
still land and make them non-empty.

## Source anti-corruption rules

Boundary uncertainty never becomes invented domain truth. Reliable assertions set availability; reliable absence clears it; ambiguous or failed extraction preserves it. A supplied price or estimate whose currency cannot be determined is unresolved, not absent: it preserves the canonical field. Negative prices and nonzero precision beyond the currency's minor unit are rejected, never sign-stripped or truncated. A display price states one amount or one range. A range is two amounts joined by a dash, a tilde or a range word (`€ 1.000 – 1.500`, `1.000 - 1.500 EUR`, `€1.250 - €2.500`, `from £1,200 to £1,500`, `ab 1.000 bis 1.500 €`, `entre 1 000 et 1 500 €`), with the currency once for both bounds or on each; each bound follows the single-amount rules below ([`range.rs`](../src/product-listing-normalization/src/price/range.rs)). Without a stated currency, two numbers are a range in the fallback currency only when they are the whole price text apart from a price label, so `Lieferzeit: 1 - 2` is never a price. A currency written only between the bounds belongs to its own amount, and a currency on one side covers only a bare number on the other, so `Lot 12 – 680 €` and `€ 45 - 100 Stück` stay single prices; a dash directly after a decimal separator is a sign or a zero-cents dash (`100,-200`, `2490,- €`), never a range separator. Text that holds a range layout but cannot be one range fails closed as `PRICE_RANGE_INVALID`: currencies the fallback currency does not resolve as a dual-currency display, a lower bound not below the upper one, several different ranges or a range next to another price. An estimate field that states a range takes its corresponding bound. A display price amount is one written number ([`display_number.rs`](../src/product-listing-normalization/src/price/display_number.rs)): thousands grouped consistently or not at all, a decimal separator that does not also group, and nothing that continues it, such as a fraction, exponent, scale word (`1,5 Mio.`) or another script's digit. A percentage is never an amount, so a discount badge next to a price (`$370 30% off`) leaves the price; numbers that only read as one amount by being joined (`$37030% off`, `€ 12 50`), amounts beyond the storable minor units and text longer than a label are rejected rather than read as a different amount. A currency the text states is never overruled by the source's fallback currency, and a dollar no supported currency names (`Z$`) is rejected rather than read as USD. Unresolved and failed evaluations enter the [replay corpus](normalization-replay.md). Only reliable removal evidence withdraws a listing, never timeout, blocking or parsing failure. Missing/untracked inventory is not zero; zero stock is not sold evidence. Explicit sold availability still does not implicitly create a sale observation.

Provider mappings and ordering/recovery details belong to [event flow](events/flow.md); crawler-specific contracts remain in the [crawler docs](crawler/README.md).

## Persistence contract

PostgreSQL is authoritative; OpenSearch is rebuildable. Raw evidence is separate from canonical state and history. Raw capture alone cannot mutate the listing; ordered normalization is responsible for canonical changes.

Canonical enum codes and persisted invariants are decoded exactly, without defaults or case-normalizing corruption. Storage JSON identity exceptions live in [object IDs](object-ids.md#storage-only-json); schema and concurrency guardrails belong to [storage](storage.md).

### Freshness

Listing `updated` follows the [storage freshness rule](storage.md#integrity-and-concurrency) for the listing's own state: canonical facts and persisted enrichment (embedding, title translations, effective geography, effective shipping summary, the content assessment of the current content revision and newly accepted listing delivery evidence). Each advance commits with that state and, for enrichment, with its enrichment event and projection fence, so the complete OpenSearch document carries the timestamp with the corresponding state. Enrichment never advances the canonical `version`, public history or content/embedding source markers, and never manufactures price-change or watchlist events. Independent shipping profiles, sources and locations keep their own freshness; a dependency change advances only listings whose effective owned state changes. FX captures and response-time conversion do not touch listings.

Every advance of listing `created`/`updated` is written at millisecond precision, matching the indexed `date` mapping, so consecutive values stay distinguishable in PostgreSQL, responses and OpenSearch; values written before this policy keep their stored precision until their next advance. Scheduled saved-search matching relies on this invariant: every filter type uses the same `updated` interval, and an older listing becomes eligible again only after an actual persisted change.

## Public history

History exposes only committed `PRODUCT_LISTING_DISCOVERED` and `PRODUCT_LISTING_CHANGED` domain entries, ordered by occurrence time then event ID. One changed entry represents one committed revision with a deterministically ordered `changes` list.

History excludes raw evidence, operational receipts, enrichment, storage/core payload wrappers, source image URLs and description text: discovery entries omit the description and `DESCRIPTION_CHANGED` only marks that it changed. Public object identities use TypeIDs even where persisted event JSON uses UUID text.

`GET /v1/product-listings/{productListingId}/history` accepts optional `currency`.
Omitting it preserves the source-only response. With it, monetary discovery prices
and estimates, plus both sides of price and estimate changes, receive an optional
`display` object (`currency`, minor-unit `amount`, `fxRateId`, `capturedAt`) inside
that source value. Source prices, text and the ordered changes remain unchanged.

Each entry uses the latest immutable persisted FX snapshot captured at or before
its `timestamp`, including exact capture-time matches. Both sides of a change use
this basis, including a change of source currency. Display conversion uses HalfUp
rounding and the target minor-unit exponent (JPY/KRW: 0; others: 2). A same-currency
projection preserves its amount and carries the same snapshot provenance.
Historical snapshot selections are batched in one database statement; shared
snapshots are loaded once, avoiding one retrieval per entry or price.
Entries without monetary values do not require FX reads.

No snapshot or an absent source/target quote (including a complete legacy
19-currency snapshot) means `display` is omitted for that value and the request
still succeeds. Consumers fall back to the labelled source value. A range is
projected bound by bound in its own shape. `ON_REQUEST` and null prices receive no
projection. Invalid persisted snapshots, database
failures and conversion overflow remain request errors. History never substitutes
later/current FX or invokes a provider. Stored events and snapshots are not rewritten.

Anonymous success retains `public, max-age=0, s-maxage=300, stale-if-error=0`;
CloudFront includes the currency query parameter in its cache key. Credential-bearing
requests and errors retain `private, no-store`. Unsupported currency values return
`400 BAD_QUERY_PARAMETER_VALUE`.
