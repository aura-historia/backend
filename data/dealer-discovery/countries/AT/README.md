# Austria dealer discovery

Country: Austria, ISO 3166-1 alpha-2 **AT**. Continuous research and API onboarding authorized from 2026-11-03 until stopped or country coverage is confidently exhausted.

[Ledger](dealers.jsonl) holds reviewed evidence and mutation checkpoints, [index](index.tsv) lists all owned components, [frontier](frontier.jsonl) holds leads and follow-ups, and [searches](searches.jsonl) records coverage. The full [verification](verification.json) for [checkpoint `2026-12-17-at-03`](checkpoint.json) passed for **159 Austrian-ledger sources**, **158 Parties**, **193 locations**, and **99 shipping profiles**. Eighteen sources have empty ingestion. The previous [verification exceptions](verification-exceptions.json) are historical. Paid-data spend **$0**.

Write only this directory. Read every ledger, including nested hosted ledgers, before claiming identities. Existing Austrian identities in Germany’s ledger stay owned there. Queue proposed enrichment here for that owner. Assign new dealers by verified business home country. Work through public research and the Aura Historia admin API without merchant contact, paid research tools, dealer accounts or crawling.

Pass every component ledger explicitly to onboarding, audit/index and verification. Native observations use `dealers.jsonl` with `verification-root.json`; hosted merchant observations use `hosted/<merchant>/dealers.jsonl` with their own explicit `verification.json` output. Country `verification.json` and `index.tsv` aggregate all owned components and require current matching runs, observation digests and unique resource IDs. The index retains its original columns and adds catalogue URL, ledger path and scope. Raw pages, API snapshots and logo previews stay under `/tmp/aura-dealer-discovery/AT/`. Credentials stay in the existing external owner-only file.

Dealer-specific evidence, identities, omissions, returned IDs, decisions and dated follow-ups belong in the append-only ledgers and frontier. This note keeps the rules needed to resume safely; earlier batch narratives remain in those records and the external research checkpoint.

The historical hosted components record previous ownership and their exclusion decisions:

- [Schrattenecker](hosted/schrattenecker/dealers.jsonl): exact Willhaben merchant account 22130443.
- [Nostalgie Antik](hosted/nostalgie-antik/dealers.jsonl): exact Willhaben merchant account 28711750.
- [Mayrhofer](hosted/mayrhofer/dealers.jsonl): exact ZVAB merchant account 57166617.
- [Stefan Müllner](hosted/stefan-muellner/dealers.jsonl): exact KUNST-ONLINE artist catalogue `/collections/stefan-mullner`; related native site remains evidence, not a second source or platform-host claim.
- [Christian Aspermayr](hosted/christian-aspermayr/dealers.jsonl): exact KUNST-ONLINE artist catalogue `/collections/christian-aspermayr`; related Wix portfolio supplies provider and matching-work evidence only.
- [Bettina Greslehner](hosted/bettina-greslehner/dealers.jsonl): exact KUNST-ONLINE artist catalogue `/collections/bettina-greslehner`; native portfolio verifies the provider, and its separate shop retains an access hold.
- [Corinna Sadleder](hosted/corinna-sadleder/dealers.jsonl): exact KUNST-ONLINE artist catalogue `/collections/corinna-sadleder`; native Werke mit Stil verifies the Austrian proprietor and original ink-art practice.
- [Gabriele Ehmann](hosted/gabriele-ehmann/dealers.jsonl): exact KUNST-ONLINE artist catalogue `/collections/gabriele-ehmann`; native Kreativpinsel verifies the provider and original acrylic practice.

A shared host is never a dealer-owned domain. A verified-account badge or abbreviated seller label does not resolve the full contracting operator. General terms naming the platform’s majority seller and shared family surnames do not identify a particular account. Compare the account and catalogue scope, including alternate merchant-profile URLs; unrelated accounts remain separate. No hosted component may copy a Party already owned elsewhere. A native brochure link to a hosted shop is identity evidence to review, not an alias or permission to claim the platform root.

Keep distinct own catalogues under one verified operator where supported. Szaal, Retro Möbel/Deco50 and Anzenberger demonstrate source reuse: retain the existing Party's live primary contacts and confirmed location IDs, preserve original location evidence, and give each source its own platform and policies. Other-ledger ownership always takes precedence over Austrian geography. Related foreign businesses and proposed enrichment stay in this frontier for the owning country.

Current user scope is direct art and antiques relevance only: verify original fine/decorative art, period antiques or period furniture/decorative objects. General recent secondhand fashion, music retail, electronics and other collectible categories without direct art/antique stock do not qualify for further onboarding. Earlier broader-scope records retain their ownership/IDs and require an explicit scope review before any enrichment; narrowing discovery does not authorize automatic deletion.

Import only current first-party facts assessed strictly above 0.95 confidence. Directories, fair lists and association geography supply leads. A domain suffix, currency, language, display venue or delivery country does not establish legal business home. An externally referenced legal disclosure must name the same provider; a wrong company link cannot establish the artist’s address or business home. An artist’s birthplace or a platform place badge is also insufficient; require a current provider business-home declaration. Current legal operators control over historical founders, staff, shareholders and old association names. Distinct companies at the same gallery address must not be merged. Contradictory proprietor labels or VAT identities remain deferred; malformed identifiers and incomplete contacts are omitted rather than repaired.

Qualification needs an individually inspectable current original-stock offer. A priced purchase offer or a specific sales inquiry on the dealer’s own site can establish it. Exhibition history, museum collections, sold items, generic restoration photos, new reproductions and old PDFs alone do not. A deceased artist’s memorial portfolio requires a separately verified current estate seller; historical contact details and stale hosted prices do not establish that operator. Check a page's actual item state: a visible price or a copyright date does not establish availability. An explicit unavailable notice overrides conflicting InStock metadata and category filters. A current closure notice also overrides stale opening hours and click-and-collect copy; premises closure does not establish legal-entity dissolution. Object manufacture/edition dates stay distinct from subject dates, prototype dates and fragrance or model launch years. Original period furniture can qualify when later reupholstery is disclosed; newly made goods using vintage materials do not acquire the material’s age. Preserve qualified attributions and disclosed digital/AI presentation without authenticating provenance independently. Do not repair contradictory product copy; qualify against a separate clear current offer when available.

Exclude auction-led dealers and shops that are the retail corner of an auction house. A dealer with an inspectable independent fixed-price catalogue stays eligible when auctions are a side activity. Record the role and defer when the first-party evidence is insufficient to establish which business predominates. Auction expertise, buying at auction, generic platform navigation and unfilled template clauses do not establish an auction-led operation.

Accessible native HTML can omit an active catalogue. Inspect actual nested links, image-map targets, lightbox captions, structured item data and native runtime fingerprints before concluding stock is absent. A free isolated browser can render public pages; ordinary read-only catalogue handlers may be inspected without cart, order, account, contact, booking or consent actions. Failed fetches, warning-laden empty objects, unfilled template products and generic success flags are not stock evidence. Hidden availability templates require rendered-state review; an actual embedded catalogue controls over stale fallback markup. An HTTP or certificate failure does not establish closure, and TLS verification is not bypassed.

Use the actual complete commerce platform when independently identifiable. Underlying CMS generators, CDN domains and developer credits alone do not establish it. Keep platform metadata separate from ingestion, which remains empty. Native original logos require decoded media type, intrinsic dimensions and visual inspection; display size, upscaled CDN transforms, artwork photos, favicons, payment marks and trust badges are not substitutes. Text-only or uncertain branding stays omitted with its asset review date.

Keep legal addresses, public premises, offices, storage, inventory, dispatch and purchased collection separate. An imprint establishes no showroom or stock. Retain native address precision without guessed house numbers, coordinates or unit occupancy. An address shared by multiple businesses is not evidence of a shared operator. Town-only collection or storage observations do not supply an invented warehouse street. Source business association does not establish inventory inheritance.

Shipping observations retain their actual item, customer and geographic scope. Worldwide coverage requires an explicit worldwide statement. Unspecified foreign regions remain unresolved; partial evidence stays partial, and unknown eligibility, rates, currency and times stay unknown. Normalize long destination tables only where the country label is unambiguous; obsolete or ambiguous labels and island exceptions remain qualified. A country selector, currency selector, import boilerplate, customer nationality or a related storefront's policy is not delivery evidence.

Do not invent crawler classes for oversized, fragile, weight-dependent or exotic-material items. Basket weight is not listing quantity. Where destination coverage is known but necessary item inputs are unassigned, keep eligibility null and preserve restrictions textually. Edle Zeitmesser's non-EU strap omission is a cargo modification, not an unrestricted whole-item delivery promise or a blanket prohibition. Ambiguous temporary destination restrictions must not become categorical permanent bans.

A quoted lower price supports FROM, not a fixed or free rate. Price-on-request requires explicit price wording. A price quote alone does not make delivery availability conditional. A current destination restriction controls over broader legacy product templates; preserve unnamed allowed destinations without inventing a complete country list. Free-delivery thresholds need seller-order scope and an unknown-price fallback so an unknown basket does not erase advertised availability. Consumer/dealer tariffs, net/gross amounts, additional customs work, return postage and combined-print discounts must not be generalized. A B2B-only shipment promise must not become an unconditional consumer offer; retain unrepresentable customer scope in the owning evidence. Packing/shipping cost allocation alone does not establish destination coverage or outbound insurance; optional cover and limited loss-only cover remain qualified.

Collection is independent of shipment. Gallery viewing hours or visit appointments do not establish purchased collection. Explicit purchased appointment wording can support BY_APPOINTMENT; required contact without an agreed appointment remains CONTACT_TO_ARRANGE. Bind a collection site only when that exact place is advertised. Item-only collection restrictions and explicit no-collection statements override generic assumptions.

Time components must be faithful: distinguish handling, transit and arrival; do not use clock movement duration, cleaning time, appointment notice, loss investigations or withdrawal periods as delivery promises. Omit ambiguous clocks instead of manufacturing bounds or triggers. Ordinary payment/prior-sale conditions are not universal shipping eligibility restrictions.

Before every mutation, refresh live source and Party identities and read all current country ledgers recursively. If another owner’s readable ledger uses a native domain with a hosted catalogue URL that this helper rejects, scan its raw JSONL literally for domains, aliases, identities and catalogue scope; preserve ownership and leave that ledger unchanged. Own ledgers still require normal strict audits. Journal the reviewed observation first, checkpoint each returned ID immediately, and reconcile an uncertain write before retrying. Read back resources and selected defaults. Preserve revisions and existing IDs during enrichment; a representation or ordering mismatch does not justify recreation.

After each batch, audit every owned component, regenerate the country index, verify explicitly into the matching component outputs, and checkpoint notes/frontier. Incremental verification still refreshes every managed Party/source; perform full resource readback regularly, normally every fifth batch. Aggregate reports require matching runs and reviewed digests across every component. Actual verification dates are preserved; do not claim an old resource was freshly rechecked.

The first pass of all 31 proposed Austrian VÖM member names is reviewed. Retain its five provisional foreign leads and dated qualification follow-ups. The 23-name HVB antiquarian member list is reconciled to existing ledger owners and dated deferrals, including three frontier-only holds. Directory-only foreign targets remain provisional until current legal home is verified. The current qualification rules require each new dealer to have its own inspectable catalogue.

Respect dated reviews and avoid repeatedly fetching unchanged uncertain material. Search the latest frontier by both domain and lead ID before a fetch, including frontier-only access holds that have no root dealer row. Bernd's current ordering pause is reviewed on 2027-01-02; Meindl & Sulzmann's announced spring retirement is reviewed on 2027-03-01. Other stock, identity, auction-role, shipping and asset review dates are held with the owning observation. Future notices are not present closure and never authorize automatic backend deletion.

The Die Galerien association index dated 2026-11-04 (batch 119) covers the national and eight regional pages: 85 unique linked hosts, with 22 exact existing ledger matches and 63 unmatched hosts at indexing. These are website leads, not 63 qualified dealers. Shared directory profiles and institutions remain distinct, existing dated holds are preserved, and Galerie Welz remains owned by Germany. As of batch 138, all 82 native-host leads and three exactly scoped institution/directory profiles have routing or review decisions. The Polish Institute profile remains deferred for access and retail qualification, V&V resolves to its native legal/stock deferral, and Galerie am Stein retains its 17 November hold. Dated qualification gaps, existing owners and foreign routing remain open. This association pass does not exhaust Austria; regional and specialist discovery continues.

Unresolved shipping-area assertions have a 255-character API limit. Keep complete native destination lists and tariff brackets in reviewed ledger evidence, with short faithful area summaries. Reconcile any rejected profile request by listing profiles and checking the default before correcting input or resuming; retain created source, Party and location IDs.

For subdomain leads, scan the parent registered host and gallery/trader name before the first fetch. A parent-domain decision may already own the identity or its dated hold; a related subdomain is not automatically an alias or a separate legal operator.

## 2026-11-25 DACH parallel run (AT)

Runs `2026-11-25-at-par-*`: **+32 dealers ADDED (169 now)**, 255 EXCLUDED (100 `CONTEMPORARY_ART`) and 161 DEFERRED decisions, read back live with empty ingestion. Paid-data spend: $0.

- The earlier AT deferrals were mostly galleries of living artists (now excluded) and brochure-only dealers. Fresh leads from Herold/WKO category pages and from blocked-domain niche web searches converted best (about 15-25%);
  later niche rounds fell below 20% and cross-link pages gave nothing, so AT looks close to saturated for free sources.
- Hosted subdomain shops use the subdomain as the canonical domain; the apex is an alias only when it has no record of its own.
- Open owner decisions: see [the owner review](../../owner-review-2026-11-25/README.md). Deferred hosts are due again 2027-01-09, 2027-02-25 and 2027-05-25.

## 2026-11-26 owner decisions and treg search follow-up (AT)
- Owner rules applied (no vintage/new mixes, no contemporary/post-war art mixes; see the owner-review README).
- 20 live dealers were removed from the backend; 13 more had ingested ProductListings, so the API could not delete them; the owner authorised direct database deletion and they were removed afterwards (`removal-blocked-has-listings.tsv`): 33 AT dealers removed in total.
- 2 dealers were added from treg.to searches (erlach.shop, antike-kacheloefen.at); the 4 deferred `MODERN_ART_OWNER_DECISION` galleries were re-checked and excluded.
- Austrian search yield is near saturation (3 rounds: 2 additions from about 22 leads).

### 2026-11-26 follow-up: marketplace-only dealers removed, orphan cleanup
- Owner ruling: dealers whose stock exists only on third-party marketplaces are removed. 4 deferrals (`MARKETPLACE_ONLY_STOCK_OWNER_DECISION`) are now `EXCLUDED` (`MARKETPLACE_ONLY_STOCK`).
- Orphan Parties/locations of the dealers removed on 2026-11-26 were cleaned up where nothing references them (`../../owner-review-2026-11-25/README.md`). The 13 AT dealers that held ingested listings were removed later the same day: their listings and raw streams were deleted in the database, their search documents were replaced by the application's own tombstones, then the sources and orphan Parties were deleted. Live ledger count after the removal: AT 138 `ADDED`.
- Second round of owner decisions (2026-11-26, later): 4 deferred dealers with an unresolved auction role are `EXCLUDED` (`AUCTION_ROLE_OWNER_DECISION`); katharina-vintage.com removed from the backend (scope). Operator Parties held by shipping history were erased with their shipping (see `../../owner-review-2026-11-25/README.md`). Live ledger count: AT 137 `ADDED`.
- Rule B on auctions (owner, 2026-11-26): 21 AT dealers were re-read live; 2 added (vetter-antiquitaeten.at, salzburger-muenzhandlung.at), see `../../owner-review-2026-11-25/rule-b-added.tsv`. Live ledger count: AT 139 `ADDED`.

## 2026-12-15 market estimate and discovery close

The published estimate stayed at **205 eligible dealers** after each of three rounds, with a working range of **190–225**. The baseline count of 175 included 174 sources with Austrian geography and Apfel-Antik, whose Austrian warehouse had no location default. The prior estimate corrects the freeze count to 168 and uses a pooled recapture factor of 0.823. The new targeted searches support retaining the estimate. Their convenience samples include overlapping names and disproportionately visible businesses.

| Round | Added | Excluded | Deferred | Main discovery pools |
| --- | ---: | ---: | ---: | --- |
| 1 | 4 | 18 | 19 | Herold and WKO, WIKAM Palais Ferstel, Salzburg ART&ANTIQUE, local specialist shops and original ephemera |
| 2 | 1 | 15 | 16 | Hofburg and Munich fair rosters, eastern directory pagination, regional art and furniture, Vienna district searches |
| 3 | 0 | 1 | 2 | Recent shop openings, seller-to-domain checks and vintage décor catalogues |

These are new ledger decisions. The [frontier](frontier.jsonl) holds name-only leads, dated evidence gaps and one foreign routing. The western lane found zero eligible among 26 fresh prospects across two rounds and recaptured 19 known eligible dealers. Round 3 yielded zero new verified dealers. Fresh broad paid searches were unnecessary at this yield. Future returns are most likely from a dated evidence change, a newly opened merchant-owned catalogue, or a seller who has moved beyond a marketplace-only presence.

The five additions were ArtLiving, BeyondThePast, Irenaeus Kraus, Kunsthandel Dr. Christian Steeb and Hans Miedler Fine Art. ArtLiving advertises worldwide delivery with a €5,000 seller-order threshold for free EU delivery and appointment pickup. BeyondThePast lists 29 delivery markets with checkout pricing. Hans Miedler explicitly offers international freight and packing, with individual destinations unlisted. The other two dealers' shipping remains unknown. Three new sources received premises-precision points. ArtLiving's atelier and Apfel-Antik's warehouse retain their verified Vienna-area geography. BeyondThePast has Vienna correspondence geography and unresolved street evidence.

At close the live catalogue counted **180 sources located in Austria**, about **88%** of the estimate. The public coverage map counted **172 monitored sources**, about **84%**. The eight with empty ingestion were the five new sources and the three historical hosted catalogues. The full Austrian-ledger readback covers its 149 owned sources. The public country count also includes Austrian sources under other ledgers or outside this ledger.

## 2026-12-16 follow-up

The owner revised the estimate from 205 to **200** after removing the remaining three Austrian marketplace-only sources. The same 0.823 recapture factor applied to the corrected base of 165 gives about 200. This round brought the live country-located count from **177 to 180 (90%)**, with **172 monitored (86%)**. The official estimate remains 200.

The round added Grätzl Møbler, Möbelnest and Philatelie Karl Schmied. Four addresses and two premises points were verified. Möbelnest offers quoted delivery to Austria, Germany and Switzerland, with collection available after ordering. Philatelie Karl Schmied publishes worldwide tracked and insured postal coverage. Its first-party pages differ on when postage is included, so the profile leaves the rate unknown. Grätzl Møbler's outbound delivery and collection terms remain unknown.

The [search log](searches.jsonl) records 10 exclusions, four deferrals and one lead routed to Hungary. Regional and trader-to-domain searches mostly encountered already known sellers, marketplace-only catalogues or inventory outside scope. The [frontier](frontier.jsonl) holds the Artheum operator change and Antik Grandits relocation for follow-up. Paid-data spend was $0.


## 2026-12-16 independent furniture and film ephemera follow-up

The estimated ceiling remains **200** eligible dealers (working range 190–225). The live country count rose from **180 to 183 (91.5%)**. The map counts **172 monitored (86%)**. The estimate note preserves the owner's marketplace correction and records the new yield.

- Supersuite+ publishes worldwide insured delivery from Vienna. Its legally registered address is verified. The published dispatch origin is city-level.
- MMØBEL has verified showroom and purchased collection at its Vienna address. Free delivery covers Vienna. Most pieces can ship worldwide, with checkout rates or quotes according to the item, basket and destination.
- Wolfgang Siska has a verified Vienna shop and purchased collection at any order value. Its worldwide postal profile records published order rates and the EUR 12 postal minimum. Dated catalogue-series counts support predominant original period stock despite disclosed individual reprints.

All three addresses have selected geocoding points at premises precision. Two are verified shops and collection sites. The searches recorded five deferred leads, three exclusions and two foreign referrals. Regional and specialist follow-ups mostly yielded already-known dealers, mixed assortments or catalogues without verifiable current period offers. The decision to close near saturation leaves dated follow-ups for dealers that may publish clearer stock evidence.


## 2026-12-16 historical postcards and teaching charts

The estimated ceiling remains **200** eligible dealers. The live country count rose from **183 to 185 sources (92.5% of the estimate)**, with **172 monitored (86%)**. These two additions represent one dealer.

Kartenland e.U. operates separate native catalogues for historic postcards and original teaching charts. The live read-only item detail views confirmed fixed prices and available period stock in both. The postcards sampled date from 1899–1965. Ten of the thirteen teaching charts are explicitly dated before 1970. Both sources use the same verified registered address in Ziersdorf, Lower Austria. The geocoding candidates did not establish a unique premises match.

The postcards ship by Austrian Post. The teaching-chart terms separately name Austrian Post or Hermes. Both profiles preserve unresolved destination coverage. Each shop's published rates or charging rules retain their own scope. Purchased collection and dispatch addresses remain unverified.

The remaining review produced three deferrals, two exclusions and one referral to Germany. Boris Wilnitsky Fine Arts has current sale listings, but its imprint still names the deceased founder. The frontier records the published shipping and Vienna collection terms for use once the contracting seller is verified.


## 2026-12-16 regional and architectural antiques follow-up

The estimated ceiling remains **200** eligible dealers. The live country count rose from **185 to 186 sources (93% of the estimate)**, with **172 monitored (86%)**. Three of the reviewed businesses already had monitored sources in the baseline. Their identity and stock findings are recorded for the existing listings.

Antique Parquet provides item-specific quotes for original historic flooring and publishes worldwide delivery, with insured delivery to US projects. The registered address in Vienna and the main warehouse in Kleinneusiedl have different roles. The warehouse record uses town and postal code because the dealer describes it relative to a neighbouring property. The registered-address geocode is ambiguous. Source inventory resolves to Austria, with no premises pin. Delivery fees, dispatch origin and purchased collection remain unverified.

Five candidates were deferred and four excluded. The regional and specialist follow-up largely recaptured known dealers or uncovered marketplace-dependent, modern or unavailable stock. The active offer checks for Halbedel Numismatik showed that a category availability count can disagree with directly inspected item pages.


## 2026-12-16 specialist books and original ephemera follow-up

The estimated ceiling remains **200** eligible dealers. The live country count rose from **186 to 187 sources (93.5% of the estimate)**, with **172 monitored (86%)**.

Bücher Ernst's itemized catalogue contains original historical newspapers and framed maps. The active offer checks confirmed prices, availability and checkout controls for examples from 1916, 1955 and 1969. Edition details in the map images establish a period-stock majority. The operator's older descriptive site is recorded under the same business, with the separate itemized Odoo shop as the source.

Both Vienna branches have verified premises points. Purchases from this source can be collected at the Gumpendorfer Straße main shop. The dealer advertises delivery, with country coverage and fees unresolved in the current terms. Newspaper charges from its legacy by-date ordering page were kept in that separate scope.

The remaining review yielded two ledger deferrals, two exclusions and several frontier notes. Regional and trade-directory probes mainly returned known sources, unrelated new stock or sellers with insufficient native evidence. The round closed near saturation with no paid research.


## 2026-12-16 antique toys and model railways follow-up

The estimated ceiling remains **200** eligible dealers (working range 190–225). The live country count rose from **187 to 188 sources (94% of the estimate)**, with **172 monitored (86%)**.

World of Toy offers original tinplate toys, model railways and construction sets through its own Jimdo shop. At least 21 of the 25 available catalogue entries are documented as original pieces made before 1970. The trade registry corroborates Karin Kanzler as the mail-order operator.

The Salzburg registered address has a verified premises point. The Wals-Siezenheim address is recorded as correspondence. The native checkout policy lists free standard delivery in Austria and collection by telephone appointment. The policy leaves the exact pickup address and dispatch origin unverified, and publishes no confirmed foreign destinations.

The follow-up recorded two exclusions and two deferrals. The remaining probes largely found managed sellers, mixed new and old offerings or sellers without a current native catalogue. Paid research cost $0.


## 2026-12-16 trade directory and specialist follow-up

The estimated ceiling remains **200** eligible dealers (working range 190–225). The live country count is **188 located sources (94% of the estimate)**, with **172 monitored (86%)**. A 50-profile sample of the Vienna trade directory, marketplace seller lookups and regional and specialist searches produced five ledger deferrals, two exclusions and one foreign referral. No new dealer qualified this round. Paid research cost $0.

The Austrian trade register corroborated Galerie Sternat’s operator. The gallery’s item pages have insufficient current sale evidence. Design 1900–2000 has a priced site and a dated liquidation notice, with ongoing trading unverified. Der Vintage Laden has priced period pieces and a substantial record assortment from later decades. Its pre-1970 stock share remains unresolved. Shipping and address evidence for these holds is recorded in the ledger where published.


## 2026-12-17 national coverage check and close

Austria's discovery pass is complete. The estimate is **200 eligible dealers** with a working range of 190–225. Austria has **189 located listing sources (94.5% of the estimate)** and **172 monitored (86%)**. These coverage counts use public sources. The Austrian ledger separately verifies the resources it owns.

The [OpenStreetMap Austria extract](https://download.geofabrik.de/europe/austria/index.html) supplied 421 relevant shop records after filtering the explicit non-Austrian entry. Of 205 records tagged as antique shops, 60 had website links and 53 of those matched live or ledger domains before the run. The remaining linked shops, promising shop names and trade-directory leads produced one qualified addition. A bounded recheck of 70 previously inaccessible domains produced no further eligible sources. The search log records four exclusions, four deferrals and the basis for closing. Dated frontier holds document the specific evidence needed to revisit them as stock and ownership change.

Design Store Vienna's catalogue has an established original period majority and a separate sold archive. The Vienna showroom and the registered Purkersdorf address both have verified premises points. The active shipping profile records insured dispatch in three to five business days after payment, with the carrier chosen and paid by the buyer. Destinations, dispatch origin and purchased collection are unresolved. Paid research cost $0.


## 2026-12-17 specialist coverage check and close

Austria has **190 located sources (95% of the 200-dealer estimate)** and **172 monitored (86%)**. The working estimate range remains 190–225. Austria's independent discovery is complete at the observed marginal yield.

A second national map pass covered 49 specialist book, vintage and restoration records. Of 24 linked sites, 17 already matched the live catalogue or a ledger. The remaining links and promising name-only records yielded no qualifying addition. Focused watch searches produced one independent Vienna dealer. The subsequent searches primarily returned workshops without online stock, already-known dealers and shops focused on newer watches. The search log records four exclusions, four evidence-specific holds and one lead for Poland.

Vintage Portfolio's native stock establishes the original period majority. Its Vienna appointment showroom and pickup station has a verified premises point. The separate bank-vault storage has no public location and the source default carries only a business association. The active delivery profile retains worldwide coverage and insured tracking with item-level eligibility unresolved. Watch-specific rates, lead times and the collection-only clock exception are documented in the ledger. Paid research cost $0.


The [specialist directory](https://www.findart.cc/sitemap.xml) follow-up reviewed 79 profiles, including 33 with Austrian addresses. Sixteen already matched a live or ledger domain. Follow-up on the others and parallel searches for period radios, lighting and carpets yielded zero eligible additions, four exclusions and six dated holds. The Austrian register records deletion of the Bad Aussee operator tied to an otherwise reachable legacy catalogue. Both priced SuperSonic Vienna products were out of stock. The country estimate and verified public source counts above stand. Paid research cost $0.
