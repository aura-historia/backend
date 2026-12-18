# Geography contract

This guide owns geographic meaning, evidence, provider rights and privacy. Exact API
shapes belong in [OpenAPI](swagger.yaml); schema and codecs belong in migrations and
adapters. [Event flow](events/flow.md#geography-dependency-invalidation) owns propagation;
the [worker runbook](durable-worker-runbook.md#geographic-resolution-recovery) owns activation,
rebuild and recovery. [Shipping](shipping.md) owns destination eligibility and delivery assessment.

## Assertions and evidence

- Geographic descriptions are partial values: optional verbatim address text, ISO country,
  subdivision and postal assertions. Missing facts remain absent; present blank, oversized,
  incompatible or invalid values fail through constructors. Subdivision-only evidence
  retains its country association without inventing a submitted country assertion.
- Submitted assertions and provider-derived evidence remain distinct. Provider vocabulary,
  unsupported components and processing state never become invented geographic truth.
  Preserve original Unicode, punctuation, spacing and leading zeros. Comparison keys do
  not rewrite observations or establish postal deliverability.
- Postal comparison is conservative: ASCII case and a conventional separator space may
  be folded for recognized GB/CA shapes; other inputs retain exact comparison. The rules
  follow [UK postcode guidance](https://assets.publishing.service.gov.uk/government/uploads/system/uploads/attachment_data/file/257329/additional-validation.pdf)
  and [Canada Post's PCCF reference](https://www.canadapost-postescanada.ca/cpc/assets/cpc/uploads/files/marketing/2017-postal-code-conversion-file-reference-guide-en.pdf).
- Positions are validated WGS 84 latitude/longitude in degrees with explicit precision.
  Nonfinite/out-of-range values fail; `(0,0)` is valid. Accuracy, when supplied, is
  nonnegative metres; decimal places never imply accuracy. A locality centroid is not
  premises evidence, and a premises point does not establish inventory custody.
- Address equality, shared coordinates or a future Place match never merge PartyLocation,
  UserAddress or Party identities. Business association, advertised inventory, dispatch,
  collection and object provenance are separate assertions.

## Reference release and interpretation

Validation uses the immutable Debian **iso-codes 4.20.1** snapshot, upstream tag `v4.20.1`,
commit `74623235ae99f6e835e1e465017ce4c544ae6b53` from the
[upstream repository](https://salsa.debian.org/iso-codes-team/iso-codes/-/tree/v4.20.1).
The [vendored sources](../src/geo/reference/iso-codes-4.20.1) retain attribution to
2016 Dr. Tobias Quathamer and the LGPL-2.1-or-later license. Redistribute the notices,
license and corresponding data source with generated tables; retain the license's
source and modification obligations.

Country parsing accepts exact uppercase ISO alpha-2 codes; subdivisions require complete
codes in the pinned release. No aliases, private/provider codes or customs zones are
inferred. Persist the release with codes; unknown releases fail. Withdrawn-country lookup
preserves historical interpretation without making withdrawn codes current destinations
or guessing successors. Existing releases remain immutable and supported after updates.

`python3 src/geo/scripts/generate_reference.py --check` verifies pinned source hashes and
deterministic tables offline. A new release requires a separate snapshot, provenance,
hashes and explicit decoding; review code reassignment and retain prior interpretations.
Do not replace a snapshot or blindly update the reused country enum.

Continent is the derived **Aura country grouping v1**, not an ISO field or a writable
address fact. It abstains for transcontinental/dispersed cases where one grouping would
mislead, and groups territories independently. It does not locate a particular address
on a physical continent. Shipping and customs groups have separate policy vocabularies.

## Party locations (#1999)

A PartyLocation is an independently identified association between one Party and a site.
A Party can own several sites; roles describe business use and establish no inventory,
dispatch or collection claims. Partial and unresolved locations are valid. Acquisition
of addresses, website fetching and agentic extraction are outside this feature.

Same-site correction retains identity. Relocation creates a new site and retires the old
one atomically. Retirement excludes current public/inherited geography; restoration is
explicit. Neither operation chooses another source default. Retained locations and grants
block Party deletion. Historical facts are not rewritten by current location changes.

### Authorization and public geography

Trusted internal callers and current unsuspended administrators may manage locations.
Other unsuspended users need an explicit Party-location grant or membership in the Party's
active partnership. Grants and partnership authority are independent; revoking one does
not revoke the other. Only administrator/internal callers manage explicit grants.
Delegated callers also need the corresponding `parties:read` or `parties:write` scope.
Authority and invariant-critical policy are checked in the operation transaction under
the owner Party lock, with current-user authority held through completion.

The administrator location-manager directory reports explicit grants and active Partnership
membership independently, with one row per current unsuspended user. Access filters select
users while preserving both reasons. Revocation removes only the explicit reason; dissolved
Partnerships and deleted users confer no directory access. Identity is limited to the
administrator-visible email and optional names; grants have no stored timestamp. Exact
filters, stable pagination and error contracts belong in [OpenAPI](swagger.yaml).

Users discover the Parties they may manage from their own managed-Party list, which reports
the same partnership and explicit-grant authority per Party with both reasons preserved.
Administrator authority is not enumerated. The list is navigation context: it is rechecked
on every page but grants nothing, and the protected location operations stay authoritative.

Active PartyLocations permit exact public geography; there is no disclosure setting.
Retired sites are ineligible. Exact eligibility does not upgrade coarse geocoding evidence.
Public views describe a site by its structured roles; free-text labels are management
context, written without review as public copy, and never public. Public geography derived
from provider evidence carries that provider's attribution. Management reads, raw
addresses, applicability evidence and revision tokens remain protected; private UserAddresses and origins never become public locations. Caller
references establish neither verified facts nor caller authority and are never fetched
by ordinary writes. Geographic content and evidence must not enter diagnostic logs.

### Retry, revision and persistence guarantees

Ordinary creation always assigns a new identity, including for equal content. These
interactive management operations are explicit [keyless retry exceptions](command-retries.md).
Relocation still retires the old location and creates its replacement atomically under the
old expected revision. Repeating a committed relocation with that revision conflicts and
creates no second replacement.

Protected mutations require the current CAS revision, including no-ops. Changed state
advances it once; identical current-revision commands emit no write or signal. Geography,
position or evidence changes also advance input revision; label, role and lifecycle
changes do not rewrite geographic inputs. Exhaustion rejects changes but permits no-ops.
This explicit management CAS is a narrow exception to ordinarily hidden storage versions.
Minimal committed revision signals carry no address, point or evidence. Lists use bounded
keyset traversal and reevaluate authority on every page.

### Subdivisions from postal codes (#3187)

The geocoder derives subdivisions only for reviewed region codes, only in new resolutions,
and never for GB or IT (see [Geocoding capability](#geocoding-capability)). Operator tooling
therefore asserts them. Each covered country uses one level, the top-level ISO 3166-2
code: German Länder, Austrian states, Swiss cantons, Dutch provinces, Belgian regions, French
regions (Corsica is `FR-20R`), Italian regions, Spanish autonomous communities, the UK
countries and US states. Search matches codes exactly, so a finer code such as `FR-75C` is
replaced by its top-level parent (`FR-IDF`).

The [subdivision reconciler](../.agents/skills/discover-antique-dealers/scripts/subdivisions.py)
derives the code from the submitted postal code. Without one, it uses the postal codes of the
location's geocoding candidates in the same country, but only when they all agree. It skips
postcodes listed under several subdivisions and never overwrites an asserted code. It writes
through the location-management API, so revision checks, listing geography and search apply as
for any correction. Dealer onboarding adds the same derived code when it creates a location.
Changing an assertion starts a new paid geocoding resolution. The reconciler then re-applies a
reviewed candidate selection to the candidate at the same position.

The derivation table is generated from [GeoNames postal codes](https://download.geonames.org/export/zip/)
(CC BY 4.0, attribution to GeoNames; GB data contains Royal Mail data), downloaded
2026-11-29. Its metadata records the release, the source files and their hashes.

## ListingSource location defaults (#2000)

A source selects zero or one explicit operator-owned PartyLocation. There is no Party
fallback, automatic site selection or separate default per role. Associated business and
advertised inventory each need their own scoped evidence on that reference. Legal or shop
addresses alone do not establish inventory, seller identity, pickup or dispatch.

Advertised inventory has a granularity. `SITE` places the stock at the selected site.
`SUBDIVISION` and `COUNTRY` assert only that the stock is within that site's subdivision or
country: listing geography then keeps the facts true at that level and never the site's point,
so such listings match country and subdivision filters but never proximity (#3189).

The API never derives inventory. One operator policy asserts it for `DEALER` sources, with the
reference `aura-historia:policy/dealer-inventory/v2`. It counts the operator Party's active
locations that can hold stock, which are all except those whose only role is `CORRESPONDENCE`
(a PO box or mail address establishes no stock), and requires the source's active default to
select one of them:

- **One such site:** inventory at `SITE`. A dealer with a single address almost always sells
  its stock from there.
- **Several, all in one subdivision:** inventory at `SUBDIVISION`; **all in one country:**
  at `COUNTRY`. Every site's submitted country (and subdivision) must be known. Which site
  holds an object is unknown, but every object is within the shared region.
- **Sites in several countries, or none that can hold stock:** no policy assertion. Only
  first-party evidence, such as a dealer stating that all stock is at one showroom, can then
  assert inventory.

`aura-historia:policy/single-location-dealer-inventory/v1` assertions (one active location of
any role) remain valid where v2 asserts the same `SITE` inventory. A policy assertion is
ordinary evidence written through the default API and labelled `SOURCE_DEFAULT_DERIVED` in
public geography; it establishes no seller identity, pickup or dispatch. First-party inventory
evidence takes precedence. Dealer onboarding applies the policy when it creates the default,
selecting a site that can hold stock; auction house onboarding asserts inventory only from
first-party evidence. The
[reconciler](../.agents/skills/discover-antique-dealers/scripts/inventory.py) keeps policy
assertions current as locations change: it adds, coarsens, refines or removes only policy
assertions, and moves a default that selects a correspondence-only site to a site that can
hold stock, keeping its business evidence, except for a partner's default. The default of a
non-partner operator's only source also moves to the operator's only `BUSINESS_PREMISES` site
once geocoding has given that site a point, when the policy asserts inventory and no first-party
evidence does, so the profile shows where the dealer sells (#3352).

Current unsuspended administrators/internal callers may manage defaults; other users need
active operator-partnership membership and the exact source grant. Delegated credentials
add the corresponding listing-source scope. Admin routes require administrator authority.
Defaults confer no location-editing rights. Authority, source ownership and active location
eligibility are checked together, following Party → source → user/policy → default/location
lock order. Protected reads retain retired references for traceability without returning
location content; public inheritance excludes them.

A source's public profile shows where the source is located: the public geography and roles
of the active site its default selects, once the default asserts either meaning there; a
selection without evidence establishes nothing. Eligibility is public discovery's. A profile
pins a point only at premises precision, and only for a `BUSINESS_PREMISES` site or, for a
`DEALER`, a site with any role other than `CORRESPONDENCE`. A dealer sells
from the address it publishes, usually its imprint (legal notice) address, which it already
makes public. A profile never puts a correspondence address, another source type's warehouse
or registered address, or an approximate point on a map; attribution follows the values
actually returned.

Assignment, applicability changes and clear require the current independent CAS revision.
No-ops are silent; clear retains a revision tombstone. Assignment and applicability changes
require an active site, while clear remains possible after retirement. Minimal invalidation
signals commit with changes and survive source deletion. Fan-out is asynchronous.

Future listing assertions replace inheritance **as a whole**, even when partial; suppression
blocks fallback and differs from clearing an assertion. Never combine a listing country
with an inherited street. Override writes, marketplace actors, canonical Places and
structured international addresses remain deferred issues.

## Geocoding capability

The service capability accepts validated address text plus explicit optional assertions,
constraints, ranking hint and language, or a picked place reference from
[address suggestions](#address-suggestions). Assertions do not silently become provider
filters. The consuming service owns authorization, purpose, acceptance and reuse scope; the
provider adapter owns protocol, credentials, bounded I/O and mapping. No provider call occurs
in an ordinary location/address write, listing write or search request; suggestions are their
own explicit request.

An explicit empty response is no match. Every returned alternative counts toward ambiguity,
including unsupported candidates; a limit-truncated single result is not proof of uniqueness.
Scores describe matching, not probability. Unknown precision, contradictory components,
unverified constraints and technical failures remain distinguishable.

The initial adapter uses [Amazon Location Places v2 Geocode](https://docs.aws.amazon.com/location/latest/APIReference/API_geoplaces_Geocode.html),
[GetPlace](https://docs.aws.amazon.com/location/latest/APIReference/API_geoplaces_GetPlace.html) for picked
places and [Autocomplete](https://docs.aws.amazon.com/location/latest/APIReference/API_geoplaces_Autocomplete.html)
for suggestions, with SigV4 and the reviewed Frankfurt profile. GetPlace answers an unknown,
stale or malformed reference with a validation error or not found; that is an ordinary lookup
outcome, never a configuration failure. AWS longitude/latitude arrays are explicitly
mapped; invalid coordinates fail. Point addresses map to premises; interpolated addresses
to street; estimated/inferred addresses and POIs remain broader evidence. Provider region
abbreviations are not ISO subdivisions. Only codes in the reviewed
[region table](../src/geo-amazon-location/src/regions.rs) map, one-to-one to the top-level
code of AT, BE, CA, CH, DE, ES, FR, NL and US. The provider returns no region code for GB, IT
or JP, so no subdivision is derived there. Unlisted codes derive none and never get a country
prefix. Further mappings require the same sampled review. External PlaceIds stay provider
references. Interpretation profiles are immutable and changes require deliberate cache
invalidation. A region mapping that only fills previously absent subdivisions keeps the
profile: retained evidence without them stays valid, only less complete, and is never
re-resolved for it. Synthetic adapter tests establish protocol behavior, not worldwide accuracy.

### Provider terms and retention gate

The reviewed profile is **Amazon Location Places v2 / default data / eu-central-1 /
October 2026**, extended in November 2026 by Autocomplete (`SingleUse`, Label pricing bucket)
and GetPlace (`Storage`). Geocoding with retained resolution is always on: the profile has no runtime
switch, storage flag, database-held call budget or concurrency limit; parallelism follows the
resolution worker's deployed concurrency. Account/source terms, intended reuse, private-input
purpose, attribution and expected cost are reviewed with the code change that introduces or
changes a provider profile, not at runtime. The profile records default data rather than
claiming a specific underlying supplier.

[AWS Service Terms §82](https://aws.amazon.com/service-terms/#82._Amazon_Location_Service)
and the [intended-use contract](https://docs.aws.amazon.com/location/latest/developerguide/places-intended-use.html)
govern retention. Retained requests explicitly declare `IntendedUse=Storage`; single-use
results cannot be persisted or cached, including their derived components. Section 82.4.a(ii)
sets no time limit on retaining geocoding results requested for storage. Storage is the
API value; **Stored** is the [pricing category](https://docs.aws.amazon.com/location/latest/developerguide/places-pricing.html).
Storage permission does not grant unrestricted resale, bulk collection, public geocoding
or waiver of personal-data erasure. Review [current pricing](https://aws.amazon.com/location/pricing/)
when approving paid evaluation or production volume.

The adapter conservatively applies the HERE Japan storage prohibition to all default data:
Japan-constrained retained requests fail before I/O. A returned candidate whose country is
Japanese or unverifiable (missing, malformed, unrecognized or contradictory) is withheld: it
remains a returned alternative, but nothing derived from it is retained. A result without a
retainable candidate fails storage. Other providers/products/regions need separate review.
Supplier processing may occur outside the AWS region; endpoint region alone is not a
data-residency guarantee.

Persistence owners retain only results whose provider retention permits storage and preserve
reference release, provenance, attribution and profile. Private reuse stays isolated to its owner and purpose;
address equality or hashes never authorize cross-user or public reuse. If retention rights
cease, a reviewed release must stop provider calls and purge the retained evidence; there is
no runtime switch. End-user terms/product documentation must conspicuously link the
[AWS attribution page](https://docs.aws.amazon.com/location/latest/developerguide/data-attribution.html)
(§82.10 passes attribution through "via your application or its product documentation"), and
no copyright or proprietary notice attached to Location Data may be removed, modified or
obscured. The API's `attribution` fields carry that link; clients satisfy §82.10 through
their terms and need not show it beside the geography.

Stored results may be shown on a map, including another provider's: §82 restricts layering
only for HERE routes, not geocodes. Display adds only the attribution rule above and §82.4.f,
which forbids company marks and third-party advertising on or in the Location Data. Still
reviewed separately: map tiles or any other map product from Amazon Location (Maps feature,
separate provider terms) and the privacy/consent review of an embedded third-party map,
which belongs to the client.

Logs exclude queries, private coordinates, provider identifiers/messages/payloads and
credentials. A withheld candidate logs only its reason and any well-formed country code the
reference release lacks. Public diagnostics are redacted; original causes remain available
for controlled diagnosis and must not be dumped into logs. Keep SDK HTTP/body tracing
disabled.

## Durable resolution and Party integration (#2002)

PostgreSQL coalesces exact eligible inputs within explicit scope and purpose. Fingerprints
include original bytes, assertions, constraints, hints, language, reference release,
acceptance policy and provider profile. Party reuse defaults to the owning Party; user
reuse is private to the owner. No shared cache follows from matching addresses.

Creation/correction commits binding and durable work together. Caller points take precedence
and detach derived bindings; country-only or unresolved inputs remain useful without a
provider. Retirement detaches work; restoration explicitly reestablishes it. Input changes
fence old replies; presentation-only changes update guards without paying again.

Business policy **PRECISION_FIRST_V1** automatically accepts only administrative geography
from a unique compatible candidate; a picked place follows
[SELECTED_PLACE_V1](#address-suggestions) instead. Administrator API operations can request, inspect, retry or
select a compatible candidate using current location revision and resolution generation; a
review queue lists unreviewed `AMBIGUOUS`, `BLOCKED` and `FAILED` locations across Parties.
Responses expose normalized candidate geography and attribution only, never provider record
references.
Explicit point selection requires premises evidence. A selected candidate applies only to its
binding, not other locations reusing the result; submitted assertions always retain precedence.

Operators select points by one rule instead of reviewing each dealer site (#3352). The
[point reconciler](../.agents/skills/discover-antique-dealers/scripts/points.py) selects a
candidate for an unreviewed, active site of a non-partner `DEALER` or `AUCTION_HOUSE` operator
that can hold stock, when that candidate is the only one carrying the submitted postal code (a
US ZIP+4 counts as its ZIP) and it is acceptable at premises precision. A site without a submitted
postal code, or with several such candidates, stays for review. Selection reuses the retained evidence and costs no provider call; dealer and
auction house onboarding run the same rule once the new sites' resolutions settle.

Evidence has no time limit, since the [provider terms](#provider-terms-and-retention-gate)
impose none: time alone never causes another paid call or a repeated review. Only changed
input, forced Retry, erasure or losing every binding replace or purge evidence and its
selections.

Claims lease work before I/O and retain no transaction during the call. Completion rechecks
lease, generation and current bindings, then commits valid evidence and a minimal signal.
Reads suppress stale evidence immediately. Database coordination follows
provider → resolution → binding lock order.
Read-only repeatable snapshots use the same eligibility rules without
acquiring mutation locks; [shipping assessment](shipping.md#shipping-on-listing-reads)
uses these current facts instead of the listing-geography projection.

Retries are bounded per resolution, with backoff and a circuit for provider health failures.
Unsupported input remains an input
failure; errors never become no-match. A paid-call/commit crash can incur another call after
lease expiry. Attempt counts and stale reply fences survive invalidation; exactly-once
charging is not promised. Orphan purges are bounded and run even while the circuit
is open; lost-delivery requeue resumes once it closes.
The [worker runbook](durable-worker-runbook.md#geographic-resolution-recovery) owns recovery.

## Effective listing geography (#2003)

The backend retains source business association and advertised-inventory applicability
separately. Public listing `geography` uses eligible advertised inventory, reduced to its
granularity: a business-only association supplies none. Listing detail reads, including the
detail-shaped listings of collections, name only its country and subdivision, and omit a
dimension known only by coordinates: they have no search origin, and coordinates stay off the
publicly cached detail. Source-derived basis is labelled
`SOURCE_DEFAULT_DERIVED`; it never claims individually verified custody. Submitted geography
precedes current permitted resolution. Missing, retired or wholly unresolved sites supply
absence. Granularity limits only listing geography: the source's own location (profile, search
and coverage below) stays that of its selected site. The public overview's
`countries` aggregate also reads the business dimension (inventory country, otherwise business
country) to state where sources are located; it never claims where an object is held.
The administrator ListingSource `country` filter, the public ListingSource search's
`country`/`subdivision` filters and card location, and the public ListingSource coverage apply
the same derivation per fact to the source itself, so a source matches by its default even
before it has listings. The coverage counts a subdivision only within its derived country, as
the `country` filter would.

Compact projections contain location identity, basis, ISO release/codes and point/precision,
never raw addresses, postal text, applicability evidence or provider payloads. Dependency
markers cover listing, assignment, location, resolution and policy revisions. They are
internal equality guards; monotonic projection versions fence external writes.

Committed dependency changes establish coalesced, paginated work with leased claims and
transactional checkpoints. Newer changes reset cursors and fence old claims. Listing events
also establish work so concurrent creation cannot escape a source traversal. Only changed
derived values emit geography enrichment and advance [listing freshness](product-listing.md#freshness)
in the same transaction; canonical revision and public history remain unchanged. No per-listing geocoding or per-result Party hydration occurs.

### Eventual projection consistency

Listing search and geographic filter matching use available projections while durable
invalidation catches up. Retirement and restrictive applicability
can briefly leave earlier geography in results, ordering, counts and continuation. There is
no global query gate. Writers reread current authority; versions/tombstones fence stale
writes. PostgreSQL is authoritative; OpenSearch is a rebuildable, eventually consistent read
projection. Projector acknowledgment means a write was accepted or safely fenced as stale;
search visibility follows the normal OpenSearch refresh cycle. Public Party-location
discovery reads PostgreSQL eligibility independently. See [listing recovery](durable-worker-runbook.md#listing-geography-recovery).

## Geographic discovery (#2004)

Listing searches and saved filters accept one `geography` predicate. Country/subdivision
sets use OR within a set; different predicates use AND. Missing facts never match. Radius
and distance order require an explicit numeric origin; addresses, IP, bookmarks and browsing
preferences do not implicitly resolve one. Text/saved-address origins remain future work.

Radius is positive, bounded to the equivalent of 20000 km, and preserves supplied units.
Strict proximity requires premises precision; approximate mode also admits street/locality/
representative evidence. Arc distance is inclusive and uses the same point for filtering
and ordering, with deterministic listing-ID ties. It is not journey distance. Display rounds
to 0.1 km for premises, 1 km for streets and 10 km for broader evidence. Distance ordering
conflicts with ordinary sort and uses lexical text matching. Continuation retains existing
FX/sort state and requires the same query.

Public Party-location discovery returns each matching active location with its Party and
asserted/derived basis, using bounded keyset pages and batched resolution reads. Several
sites of one Party remain separate results. Public views omit management evidence and
revisions. Geographic HTTP responses are `private, no-store`, including anonymous searches.

Saved geographic predicates contain private, release-pinned coordinate snapshots. Replacing
the predicate replaces its origin; unrelated patches or address/preference edits never move
it. Owner authorization and account erasure apply. [Periodic matching](events/flow.md#periodic-saved-filter-matching)
evaluates saved geographic predicates through ProductListing search, subject to its
projection lag; geography events do not directly match saved filters.
[OpenAPI](swagger.yaml) owns field shapes and errors.

## Private user address books and browsing destinations (#2005)

A UserAddress is a named editable bookmark with a server-generated identity. Each ordinary
create assigns a new ID; equal content can represent distinct bookmarks. Creation follows
the [keyless retry exceptions](command-retries.md). Deletion retains an ID tombstone until
account erasure, independently of creation. Replacements/deletion require current CAS;
label changes do not repeat resolution. Protected views expose status, eligible derived
geography and attribution, with batched resolution for lists.

Each user has at most one browsing destination: none, an owned address, or explicit
country/postal assertions. Selection/clear is atomic under preference CAS; deleting the
selected entry clears it without choosing another. An explicit request choice, including
none, takes precedence over preference. Neither preference nor language/currency/IP proves
residence, billing, nationality, tax domicile or deliverability.

Private policy **AUTOMATIC_USER_BROWSING_V1** accepts a point only from exactly one usable
compatible premises candidate, with a requested candidate limit of at least two. Submitted
country/subdivision/postal assertions must not be contradicted. A submitted country, and for
private browsing a submitted postal code, must be derived and equal; a submitted subdivision is
contradicted only by a known, different one, since a provider may derive none. Unsupported
alternatives count toward ambiguity. A unique coarse result can supply administrative facts only. Users avoid
uncertain results by picking an [address suggestion](#address-suggestions) and correct them
through ordinary replacement; no candidate-selection/retry API exists. Provider failures retry
under bounded policy. A picked place is browsing enrichment, not a verified backend fact.

Only current unsuspended owners may access addresses/preferences; delegated callers require
the corresponding user scope. Success and errors are `no-store`. Content remains outside
public indexes, logs, the outbox and jobs; only compact resolution wake-ups leave storage.

### Deletion, erasure and retained snapshots

Deletion erases label/submitted geography and detaches resolution. Replacement also detaches
the prior input; deletion of the last private binding erases provider input/evidence and
pending wake-ups while preserving a content-free worker fence and outstanding reservation.
An in-flight request cannot be recalled, but its reply cannot restore erased content.
Account deletion cascades through addresses, preferences and saved filters; database hooks
ensure erasure also runs for direct deletion. No old address revisions remain as history.

Address edits/deletion do not move or erase independently retained saved-filter snapshots;
users manage those separately and account erasure removes them. Future orders must likewise
snapshot accepted destinations. Active-database erasure does not instantly erase retained
backups or provider records: operators manage snapshot expiry, and restores must replay
erasures before serving data or enabling resolution. Provider retention follows its terms.

## Address suggestions

`POST /v1/address-suggestions` returns at most five search-as-you-type suggestions for
partly typed text, worldwide, in the requested language. It serves signed-in people entering
an address themselves: delegated credentials, including MCP agents, are refused. Each suggestion
carries the provider's place reference as an opaque `placeId`, a display label and a kind that
tells a complete address from a street or town still missing details.

Autocomplete supports only `SingleUse`: suggestions are display-only, never stored, cached or
logged, and responses are `no-store`. Requests use the Label pricing bucket and one bounded
attempt, since the next keystroke is the retry. Every request is billed, so each person may
make 60 per minute and 600 per UTC day; only those two window counters are stored, and refused
requests are not counted. A route throttle caps all callers together. Clients debounce typing,
cancel superseded requests and stop after a complete pick; on refusal or outage they fall back
to typing the address.

Address and Party-location writes accept a picked `placeId` beside the address text, which
stays the caller's verbatim assertion. The write makes no provider call; durable resolution
holds the reference as part of its private input and the worker redeems it with one GetPlace
(`Storage`) call, the same retained pricing tier as a Geocode. AWS documents passing an
Autocomplete PlaceId to GetPlace after a typeahead pick; the reference is input until the
`Storage` response, which is the evidence that is retained. A reference the provider no longer
knows falls back to searching the address text under the purpose's own policy.

Policy **SELECTED_PLACE_V1** applies to every purpose: the caller chose the place, so its one
usable candidate compatible with the submitted assertions is accepted. A point is accepted only
at precise premises precision with a known country; a coarser pick supplies administrative
geography only. A contradicting pick stays `AMBIGUOUS`. Accepting a picked point for a
PartyLocation grants nothing new, since location managers may already assert a point.

A pick different from the current one advances the input revision even when the text is
unchanged; re-sending the current pick is no change. Without one, the pick is kept while the
input revision is unchanged, through label, role and lifecycle edits, and a changed input
(address, or for PartyLocations position or evidence) is resolved from its text again. Retirement detaches resolution, so a restored
location resolves from its text. Equal picks for equal text in the same private scope reuse
their evidence without another paid call. Agent tools keep their existing address inputs.

