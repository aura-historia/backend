# United States dealer discovery — owner review, 2026-11-28

Run `2026-11-28-us-par-*` (orchestrated, parallel sub-agents; nothing committed). Ledger: `countries/US/`. Policies: owner decisions B–G of the GB/FR/IT campaign applied to the US (majority pre-1970 stock, no new-goods mix > ~5% or dedicated section, living-artist works tolerated ≤ ~10%, auctions only when the business mainly is one, price on request fine if itemised, best-effort address/shipping/operator, web-form-only contact accepted, catalogues ≥ 300,000 are partner candidates). Paid-data spend: $0. Ingestion: every new source created empty.

**Follow-up of 2026-12-05:** the owner ordered the open questions closed (remove the five crawl-enabled dealers entirely, decide the weaker verdicts, the overrule candidates and the second storefronts; discovery stays paused). The decisions and what was executed are in [Follow-up decisions](#follow-up-decisions-2026-12-05); the tables and counts below are updated to the final state.

**Second pass of 2026-12-05 (human-remains scope and operator questions):** the owner ruled "skip ancientresource.com, lostnfoundrelics.com and radio-guy.com - we don't want them" and left the operator questions to the orchestrator. Result in [section 5](#5-human-remains-scope-and-operator-questions-second-pass); the tables and counts below include it.

**Continued discovery of 2026-12-05 (evening) to 2026-12-06:** the owner resumed discovery ("continue discovery, max out the 5h quota, stop afterwards"). It ran through eight harvest waves and 42 more qualifier chunks, then the owner delegated every open question (removals, hair/mummy scope, borderline deferrals) and the orchestrator decided them. The US ledger went from 460 to **978 live sources**, and discovery was then stopped on the owner's order (2026-12-06). Details, yields, the read-only audit of the new additions and the decisions are in [Continued discovery](#continued-discovery-2026-12-05-evening-to-2026-12-06); the headline table and the counts below include it unless a section says otherwise (the older sections describe the state they were written in).

## Result in one table

| | Before the run | After the run (2026-11-29) | After the follow-up (2026-12-05) | After continued discovery (2026-12-06) |
|---|---:|---:|---:|---:|
| ADDED (live listing sources) | 367 | 489 | 460 | **978** |
| DEFERRED | 202 | 288 | 284 | 506 |
| EXCLUDED | 50 | 830 | 866 | 3,867 |

Net of the run and its follow-up (state of 2026-12-05): **252 dealers added** (245 new dealers plus 7 decided in the follow-up), **159 existing dealers removed** (124 after the policy audit, 35 in the follow-up; radio-guy.com, added by this run and removed on the owner's instruction, is not counted among them). Continued discovery added **520 sources and removed 2** (ledger 460 → 978). The list of everything the run added is [us-added.tsv](us-added.tsv) (740 dealers: ADDED rows of the run `2026-11-28-us-par-*`; the other 238 live sources are the older dealers that passed the policy audit plus rows added under other run labels). Full live read-back (`verify.py`, FULL, run `2026-12-06-us-wave-full-3`) passed for all 978 sources (972 Parties, 1,062 locations, 523 logos; 9 sources with ingestion configured, the same count as before; every new source is empty); `api.py audit` rc 0; paid-data spend $0.

## Audit of the 367 dealers that were already live

The older US runs used a looser policy (art relevance, no majority-antique or new-goods check). Every live dealer was re-measured by a read-only agent (spread sample ≥ 40 current items or the shop's API), then 94 unsure or borderline verdicts were re-measured a second time (48 verdicts changed). Final verdicts: **201 KEEP, 163 REMOVE, 3 UNSURE**.

**Removed (124):** only REMOVE verdicts with confidence ≥ 0.85 and no owner-enabled ingestion, through the guarded flow (allowlist → `remove.py` → `purge.py orphans --with-shipping` → geo → crawler check → archive shredded). Reasons: NEW_GOODS_MIX 73, CONTEMPORARY_ART 32, OUTSIDE_SPECIALIST_ANTIQUES_SCOPE 8, POST_WAR_MODERN_ART 7, MARKETPLACE_ONLY_STOCK 3, NO_INSPECTABLE_STOCK 1. Removed sources: 124 deleted, 121 orphaned Parties, 141 locations, 58 shipping profiles, 141 geo resolutions, 10 crawler source rows; none had ingested product data. Every removal is a top-level EXCLUDED row with the measured basis in the ledger.

**Not removed in the first pass:** five crawl-enabled REMOVE verdicts, 34 weaker REMOVE verdicts (confidence below 0.85) and 3 UNSURE (site down or bot-challenged). All of them were decided in the follow-up of 2026-12-05, see below.

## Follow-up decisions (2026-12-05)

Owner instruction: *remove the five crawl-enabled candidates entirely (listing source, product listings, crawler, …); revisit the weaker verdicts, the overrules and the second storefronts and decide; keep further discovery paused.*

**The line I applied** (the owner had left it open): the owner's limits stay — majority pre-1970 (pre-1945 for modern art), living-artist works up to about 10%, newly made goods about 5% — and a clearly labelled merch/custom/apparel side section of at most about 4% of the items is tolerated in an otherwise strongly antique dealer when all newly made goods stay at about 5% or less. Anything above that, a retail line that makes up the only purchasable products, a stale catalogue (no item or edit for more than about 3 years) or a one-page brochure is out. The overrule candidates and second storefronts were re-measured on the live site on the day of the decision (fresh numbers turned two overrule candidates into "stays excluded"); the weaker verdicts rest on the audit measurements of 2026-11-28, except for the sites that were down, which were re-checked on 2026-12-05.

### 1. Five crawl-enabled dealers removed entirely (as ordered)

Guarded flow per source: ingestion switched off through the API → wait until the crawler server (running on the host) dropped the source from its scope → archive, then delete the product listings and raw streams in small chunks and replace the OpenSearch documents by the application's own tombstones → delete the listing source and Party through the API → orphan Party/locations/shipping history → geo resolutions → the crawler's own rows (sources, URLs, frontier, schemas, reviews) → shred of the backup archive.

| Dealer | Reason | Measured basis | Listings deleted |
|---|---|---|---:|
| averygalleries.com | CONTEMPORARY_ART | 38% of 69 sampled works post-1945 or by living artists | 1,361 |
| clockgallery.net | NEW_GOODS_MIX | 18 of 35 items are new quartz watches (51%) | 31 |
| lopezbooks.com | OUTSIDE_SPECIALIST_ANTIQUES_SCOPE | 8% of 216 sampled books pre-1970 (modern first editions); the Party stays, it also operates eecummingsart.com | 761 |
| michelebeiny.com | CONTEMPORARY_ART | living-artist ceramics 38–51% of the stock | 228 |
| mirviss.com | CONTEMPORARY_ART | 33 of 36 dated works from 1970 or later | 174 |

### 2. Weaker verdicts decided: 30 removed, 7 kept

Because "remove" means the same for every dealer, five of the removed 30 also carried the owner's `WEB_CRAWL` and ingested listings; they went through the same full flow (**10,141 listings and 10,506 raw streams** in total for the ten crawl-enabled dealers; the crawler's own rows removed for all 35 sources were 13 source rows with 20,770 URLs; nothing else touched). The other 25 had no listings.

Removed with ingested data:

| Dealer | Reason | Measured basis | Listings deleted |
|---|---|---|---:|
| adobegallery.com | CONTEMPORARY_ART | at least 15% living artists, about 41% post-1970; dateable pre-1970 only about 47% | 5,155 |
| salmonrarebooks.com | OUTSIDE_SPECIALIST_ANTIQUES_SCOPE | 45% of 1,805 items pre-1970 (modern fine-press and artists' books); about 99% of the catalogue is a sold archive | 1,928 |
| theantiquehaus.com | NEW_GOODS_MIX | 5 of 29 items in stock are new (easels, staircase, incense) | 200 |
| preservationco.com | NEW_GOODS_MIX | about 7% newly made furniture, mantels and hardware in dedicated sections | 186 |
| robertmorrissey.com | CONTEMPORARY_ART | 14.9% works by living artists in dedicated art categories | 117 |

Removed without ingested data (25):

| Dealer | Reason | Measured basis |
|---|---|---|
| dwigmore.com | POST_WAR_MODERN_ART | 51% of dated works from 1946 on; a dedicated Post-War section |
| kraushaargalleries.com | POST_WAR_MODERN_ART | 53% post-1945, living artists 17% |
| richardnortongallery.com | POST_WAR_MODERN_ART | 53–59% post-1945 |
| schoelkopfgallery.com | CONTEMPORARY_ART | 17% works by living artists (dedicated menu), 23% from 1970 |
| tmurrayarts.com | CONTEMPORARY_ART | 21% of the itemised stock by one living artist (dedicated page) |
| garveyrita.com | CONTEMPORARY_ART | site reachable again; its own About page says it specializes in contemporary American paintings |
| galeriehalf.com | NEW_GOODS_MIX | the only products with a cart are 8 new candles/sprays/book in a dedicated brand category (4%) |
| goldentriangle.biz | NEW_GOODS_MIX | about 10% newly made or custom items |
| judyfrankelantiques.com | NEW_GOODS_MIX | 6.3% newly made |
| landandseacollection.com | NEW_GOODS_MIX | at least 7.3% new or reproduction goods |
| modernantiquarian.com | NEW_GOODS_MIX | 9.2% newly made |
| morninggloryjewelry.com | NEW_GOODS_MIX | 6.1–6.5% contemporary-maker pieces in their own categories |
| mysisterandmevintage.com | NEW_GOODS_MIX | 9.5% new; newest item added October 2023 |
| rumbleseatmusic.com | NEW_GOODS_MIX | 45% pre-1970, merchandise category about 11% |
| trademarkantiques.com | NEW_GOODS_MIX | 6–7% newly made "Bespoke" conversion pieces in a labelled collection |
| turnofthecenturyantiques.com | NEW_GOODS_MIX | 28% new or non-stock listings; newest listing May 2023 |
| retroinferno.com | OUTSIDE_SPECIALIST_ANTIQUES_SCOPE | 38–47% pre-1970, about 7% new or living-artist |
| themodernvault.com | OUTSIDE_SPECIALIST_ANTIQUES_SCOPE | 6 items in stock, 5 of them from 1970 or later (re-add when it restocks) |
| urbanredeux.com | OUTSIDE_SPECIALIST_ANTIQUES_SCOPE | general vintage housewares, 35–40% pre-1970 |
| galleriesext.com | NO_RECENT_STOCK_ACTIVITY | newest post April 2022, last edit April 2025 |
| jewett-berdan.com | NO_RECENT_STOCK_ACTIVITY | identical 31-item list for 54 months |
| kangcollection.com | NO_RECENT_STOCK_ACTIVITY | nothing dated after March 2020 |
| relewis.com | NO_RECENT_STOCK_ACTIVITY | nothing newer than 2017 |
| warrenantiques.com | NO_RECENT_STOCK_ACTIVITY | nothing published since June 2019 (the shop still takes orders) |
| kahlerpayne.net | NO_INSPECTABLE_STOCK | one-page brochure with six spotlight lines |

Kept (live, unchanged) after review:

- **cityfoundry.com** — labelled "CF Signature" line 2.9%, all custom or newly built pieces 4.3%: inside the line.
- **jdorientalrugs.com** — labelled one-of-a-kind reproduction rug section 2.0% of 3,972 items.
- **ogtstore.com** — handmade and altered-antique sections about 1–2% of roughly 10,000 items (measured from the 2026-10-26 web archive copy; the live site now answers with a bot challenge, never bypassed).
- **oldprintshop.com** — living artists about 12% of a 611-item sample against a 10% tolerance, about 70% antique maps and prints, trading since 1898: within sampling error.
- **thebestthings.com** — two departments of new tools and cutlery (about 7%) that the dealer states it is liquidating; recheck about 2027-03 (the banner could not be re-read, the site now shows a different home page).
- **antiquemystique.com** (BigCommerce "Store Unavailable" HTTP 423, unchanged on 2026-12-05) and **greenwaldantiques.com** (Cloudflare challenge HTTP 403, not bypassed): not measurable, no closure notice; recheck about 2027-02-03.

### 3. Overrule candidates

Re-measured today. **Added:** thewarfront.com (the Sammie Marie merchandise section is about 0.3–0.4% of 3,145 products, all newly made goods 0.8%; 82% of the stock sample pre-1970; online auctions recorded as a side activity), rarity7.com (merch 0.9% of 226 items; all coins and notes dated 1794–1955) and rarebooksleuth.com (apparel 3.96%, all newly made goods 4.7%, 58.3% of 278 available items published before 1970; borderline, see the quality flags). **Stay excluded:** revivalantiques.com (the "Custom Lighting" section is 5.0% of 1,925 items, with other custom pieces 5.6%) and rockymountainquilts.com (33 newly made "Big Belly Bears" are 7.5% of 439 itemised items).

### 4. Second storefronts and related domains

- **hixenbaugh.net** — added as a second listing source under the existing Hixenbaugh Ancient Art Party (own WooCommerce catalogue, 115 products, 39 of them not on the .com shop, all antiquities).
- **americanfashionmagazines.com** — added as a second storefront under the Old Florida Book Shop Party, reusing its Fort Lauderdale location (92.2% of 320 dated magazines before 1970, about 790 items).
- **hellomanrong.com** — added as its own operator, Manrong Collectibles LLC (Bellevue NE): the site names a different LLC, founder and address than Cabbage Coins' operator, so it is not a second storefront (71% of its 31 in-stock banknote items before 1970).
- **akinsamericana.com** — deferred, review 2027-02-03: the host resolves but every connection fails ("No route to host"), so the stock could not be measured (it would join the Rebel Relics Party).
- **danishmodernsd.com** — excluded (NO_RECENT_STOCK_ACTIVITY): newest item image 2022-12-23; the sibling indiastreetantiques.com is already excluded. The Weebly publish stamps of 2026-05 show the site is still edited; the owner may overrule if the dealer confirms current stock.

### 5. Human-remains scope and operator questions (second pass)

**Human-remains scope (owner: "skip … we don't want them").** All three are now EXCLUDED with reason `OWNER_DECLINED_HUMAN_REMAINS_RISK`; none was shown to sell human body parts, the code records the owner's scope decision, not a finding:

- **ancientresource.com** — deferred before; now excluded. Genuine ancient coins and artifacts, but also bottled and loose mummy wrappings from human sarcophagi, mummy masks and animal mummies.
- **lostnfoundrelics.com** — deferred before; now excluded. Dug relics and tribal items; titles such as "HEADHUNTERS BONE MASK" and a monkey-skull hat could not be checked because the host stopped answering.
- **radio-guy.com** — was live, **removed from the backend** (listing source, Party, one location and one geo resolution; it had no ingestion, listings, shipping profile or crawler rows; archive shredded). It was a genuine antiques dealer (about 409 for-sale items, mostly 1800s–1930s); the only flagged item was a medical teaching slice, "Real Bone Cross Section" (species not stated), plus animal skulls. I read "we don't want them" as covering the already-live dealer; if that was not meant, re-onboarding is cheap from the earlier ledger row (the ledger row keeps the removed ids).

**Operator questions (decided by me, as delegated):**

- **William Reese Company** — stays its own operator. Since 2022 it is co-owned by James Cummins Bookseller and Peter Harrington, but it keeps its own name, premises (14 East 60th Street), phone, staff and shop, and the operator is the seller named on the site, not its shareholders. No change.
- **govirarebooks.com** — stays its own operator, Govi Rare Books LLC (Woodside NY). It names itself as operator and controller in its privacy policy and footer; the Italian Libreria Alberto Govi S.A.S. (libreriagovi.com) is a different legal entity with its own catalogue, recorded as a distinct Party at onboarding (`reconciledDistinctPartyIds`). No change.
- **oldguns.net** — **added** as one operator under its trading name, **OldGuns.net**, with no legal name asserted. The site names two sellers (Marc Wade as Stormy Mountain Sports L.C., P.O. Box in South Jordan UT; John Spangler selling from his personal collection, P.O. Box in Salt Lake City UT) but is run as one shop with one phone, one order flow and one set of purchase terms, and no single legal seller exists for the catalogue. Both P.O. boxes are recorded as correspondence locations (no street address or showroom is published), the phone is kept, and the contact form is the only e-mail channel. The earlier "11% / 89% by `SM` item prefix" split turned out to be unsupported: ten `SM`-numbered entries say they come from John's collection, so the basis asserts no per-seller split. Fresh census 2026-12-05: 2,353 distinct current priced items (10 sold excluded), category pages last updated between 2026-01-03 (military manuals) and 2026-12-05, 58% pre-1970 in a 294-item spread sample (95% interval 53–63%, undatable items counted against), newly made goods and modern firearms about 2.3%, no auctions. Ingestion is empty.

## Continued discovery (2026-12-05 evening to 2026-12-06)

Owner instruction: *continue discovery, use the 5h quota fully, stop afterwards, do not auto-continue when the quota is reached; the ceiling is much higher than 1,500.* The quota ran out three times; each time the agents killed by the limit were resumed with their work intact, and every finished chunk was merged before the next step. Policy update H (human remains out, side-section line, stale rule, operator rules) was added to the qualifier brief before the restart.

**Pipeline per wave:** harvest agents (Sonnet, niche frames only) → pool of new domains (de-duplicated against all ledgers) → script-only homepage triage (dead DNS and parked domains deferred without an agent) → chunks of 28 domains, antique-flagged domains first → Sonnet qualifier agents → batched merge (dry run, no conflicts, apply, `api.py audit`). Domains behind the Fastly 429 hold (about 329) were never bypassed.

| Wave (chunks) | Domains reviewed | ADDED | DEFERRED | EXCLUDED | Yield |
|---|---:|---:|---:|---:|---:|
| Leftover chunks and flagged pools 3a–3e (q-us-35…105, 60 chunks) | 1,585 | 217 | 252 | 1,116 | 13.7% |
| Re-check of earlier deferrals (rc-us-4…8) | 136 | 21 | 34 | 81 | 15.4% |
| Horology, jewellery, science (106–114) | 230 | 28 | 21 | 181 | 12.2% |
| Further niche pools (115–119) | 134 | 13 | 6 | 115 | 9.7% |
| antiquestoreatlas.com city pages (120–139) | 586 | 23 | 52 | 511 | 3.9% |
| Associations and shows (155–162) | 205 | 45 | 28 | 132 | 22.0% |
| Wave 4: hobby, arms, science collectors (163–175) | 317 | 62 | 42 | 213 | 19.6% |
| Wave 5: societies, shows, directories (176–188) | 326 | 50 | 23 | 253 | 15.3% |
| Crosslinks mined from added dealers' links pages (189–192) | 109 | 7 | 8 | 94 | 6.4% |
| Regional niche-by-place searches (208–210) | 72 | 7 | 7 | 58 | 9.7% |
| Trade-directory sections and niche searches (211–213) | 73 | 16 | 5 | 52 | 21.9% |
| Object-niche searches: fly rods, hi-fi, guitars, memorabilia, billiards, … (214–218) | 128 | 11 | 6 | 111 | 8.6% |
| **Total** | **3,901** | **500** | **484** | **2,917** | **12.8%** |

(The shard sum is 500 while the ledger grew by 495 from these chunks (461 up to the first round-end, 34 from chunks 208–218): q-us-37 and q-us-38, 3 + 2 ADDED, were already counted in the earlier rounds table below. Every one of the 500 is ADDED in the ledger; no domain was added twice.)

**Yield stop rule applied:** the atlas city pages produced about one ADDED per chunk (3.9%), the crosslink pool was about 85% non-dealers (6%) — both were stopped. **Not launched on purpose** (measured or expected yield below ~5%): atlas chunks 140–154, unflagged tails 89–94 and 101–105, unflagged crosslink chunks 193–207. These domains stay in the queue (`leads/queue/`), triaged but unreviewed, so the ceiling is not reached; the remaining angles are listed under open owner question 5.

**Stopped on the owner's order (2026-12-06, "finish all outstanding tasks and stop further discovery for now"):** the last harvester (rare-book specialties, `hv7-books`) was stopped mid-run and its partial lead files (`leads/harvest/hv7-books*` in the workspace) were not processed; no further harvest or qualifier chunks were launched. Object-niche searches were the weakest of the late pools (8.6%): most hits were makers, repairers, parts retailers and sellers of 1970s+ gear.

**Cross-country leads:** about 150 non-US dealers found while qualifying (GB 40, CA 32, AU 17, DE 11, NL 10, CH 8, FR 7, others) are queued for the other country campaigns in `leads/cross-country.jsonl` of the workspace; none was worked here.

### Read-only audit of the new additions

The new-goods keyword scan (`newgoods_scan.py`, hints only) flagged 39 of the 914 live dealers that had not been audited; with 23 qualifier-reported borderline additions, **62 new dealers were re-measured by read-only agents** (spread sample of at least 40 current items or the shop's API). Result: **59 KEEP, 2 REMOVE, 1 UNSURE.** The two REMOVE verdicts were executed on the owner's delegation (see the decisions below):

- **booksandtools.com** — REMOVE (OUTSIDE_SPECIALIST_ANTIQUES_SCOPE, confidence 0.8; removed): only 37.5% of 160 sampled items are certainly pre-1970 (63% if every undated item were old).
- **opamerica.com** — REMOVE (NO_RECENT_STOCK_ACTIVITY; removed): all 837 in-stock items were published between 2017 and January 2023.
- Weak KEEPs and the UNSURE (kept live, could be revisited): x20th.com (21-item store, about 51–58%), americanillustrators.com (dormant since January 2022), gfg.com (46% / 69–72% when undated items are excluded), whitebarnantiques.net (49% / 54%), tallpinesmotel-oldlures.com (44% / 78% of dateable items), tetsugendo.com (newest item 17 months old). ima-usa.com has only about 8% current stock among its listings and luxurylinerrow.com measured 58%.

The other roughly 400 additions of this continued run were not individually audited; they rest on the qualifier measurements.

### Decisions on the open questions (owner delegation of 2026-12-06)

Owner: *you decide all REMOVE verdicts; human hair and mummy stuff is fine; you decide all borderline deferrals.*

**REMOVE verdicts — both executed** through the guarded flow (allowlist → `remove.py` → orphan Party/locations/shipping → geo resolutions → crawler rows (none) → archive shredded; run `2026-12-06-us-owner-removal-4`): **booksandtools.com** (undated items counted against: 37.5% certainly pre-1970; books are 62% of the sample and only 30% of those are pre-1970) and **opamerica.com** (newest in-stock item 46 months old, so stale by the 3-year rule). Neither had listings, streams or crawler rows. The weak KEEPs above stay live.

**Human hair and mummy items are fine.** brendaginsberg.com, quartermastergeneralrelics.com and faccents.com stay ADDED; the scope ruling was added to the qualifier brief (hair mourning jewellery and mummy-related artefacts such as masks, cartonnage, coffins and amulets do not make a dealer ineligible; whole human mummies and bodies, skulls, bones, teeth and body parts other than hair stay out; animal remains are fine). Not changed: **danielschmidtantiques.com** (a human kneecap bead) and **lovedtodeath.com** (human tooth jewellery, and about 83% new goods) stay excluded; ancientresource.com, lostnfoundrelics.com and radio-guy.com stay out because the owner named them explicitly on 2026-12-05 (ask and I re-qualify ancientresource.com, whose reason was mummy wrappings). mansionhouseartandantiques.com was re-decided on its other merits and is EXCLUDED for new goods.

**Borderline deferrals — decided.** 123 DEFERRED domains whose reason was a judgement or an unconfirmed fact (not a dead site) were re-measured fresh by six decision agents (shards `dec-us-6…11`) and decided finally: **23 ADDED** (plus two canonical-host rows, shop.joesalter.com and antiqueorientalrugs.com), **93 EXCLUDED** (NO_RECENT_STOCK_ACTIVITY 28, OUTSIDE_SPECIALIST_ANTIQUES_SCOPE 25, HOME_COUNTRY_UNVERIFIED 16, NO_INSPECTABLE_STOCK 10, NEW_GOODS_MIX 7, ALIAS_OF_EXISTING_SOURCE 3, others 4) and **7 DEFERRED** because the site is still unreachable (review 2027-02-04; one of them, avintageshop.com, is a Canadian business routed as a lead). The strict reading applied: undated stock counts against, borderline numbers are not rounded up, a US home country needs first-party evidence. The domains you saw named:

- ADDED: lsrarecoins.com (own stock confirmed), southroadantiques.com (52.4% pre-1970), 8tiger.com (second storefront under the 2ezr.com Party), aradernyc.com (second storefront under the Arader Galleries Party, with a new New York location; the inventory assertion that the single-location policy had set on aradergalleries.com was cleared by the reconciler because the Party now has two locations).
- EXCLUDED: frazerfineart.com (POST_WAR_MODERN_ART: only about half of the 57 items are dated before 1945), nihontoart.com and notgeld.com (HOME_COUNTRY_UNVERIFIED), togishi.com (new goods 4.7–6.2%, one page unreadable), classicfacets.com, marylmartin.com, treasuresofojai.com (OUTSIDE_SPECIALIST_ANTIQUES_SCOPE), sarahstocking.com, vintagepostersnyc.com (NO_RECENT_STOCK_ACTIVITY), aubergineantiques.com (alias of the Crown & Colony catalogue).
- DEFERRED (site unreachable): wehrmacht-militaria.com.
- Unchanged by decision: westcoastdecoys.com stays EXCLUDED (28% post-1970 work by living carvers, limit about 10%); keilsantiques.com and mossantiques.com stay two Parties (related, not proven to be one legal operator).

## Rounds: frames, leads and yield

Leads were harvested from NEW frames (not keyword searches), deduplicated against every country ledger, triaged (liveness, flags), cut into 28-domain chunks and qualified by agents that measured the stock, then onboarded with empty ingestion.

| Frame group (harvest agent) | Dealer domains seen | Already ADDED | NEW leads | NEW reviewed | NEW ADDED |
|---|---:|---:|---:|---:|---:|
| hv-shows | 587 | 48 | 435 | 178 | 38 |
| hv-niche-ethno | 573 | 50 | 404 | 132 | 38 |
| hv-ne | 470 | 54 | 302 | 146 | 32 |
| hv-midwest-west | 444 | 99 | 314 | 205 | 51 |
| hv-coins-arms | 395 | 7 | 351 | 136 | 52 |
| hv-fairs-fine | 391 | 66 | 247 | 152 | 33 |
| hv-books | 371 | 14 | 344 | 192 | 50 |
| hv-south | 246 | 21 | 216 | 153 | 38 |
| **Total** (frames overlap) | 3477 | 359 | 2613 | 1294 | 332 |

Qualifier chunks (28 leads each; `q-us-*` new leads, `rc-us-*` re-check of earlier DEFERRED and auction-excluded dealers):

| Shard | Domains decided | ADDED | EXCLUDED | DEFERRED |
|---|---:|---:|---:|---:|
| q-us-1 | 28 | 9 | 18 | 1 |
| q-us-2 | 29 | 11 | 18 | 0 |
| q-us-3 | 28 | 7 | 18 | 3 |
| q-us-4 | 28 | 4 | 16 | 8 |
| q-us-5 | 29 | 10 | 12 | 7 |
| q-us-6 | 31 | 9 | 15 | 7 |
| q-us-7 | 17 | 3 | 11 | 3 |
| q-us-8 | 28 | 5 | 22 | 1 |
| q-us-9 | 27 | 9 | 17 | 1 |
| q-us-10 | 28 | 5 | 21 | 2 |
| q-us-11 | 29 | 8 | 19 | 2 |
| q-us-12 | 27 | 9 | 17 | 1 |
| q-us-13 | 27 | 7 | 18 | 2 |
| q-us-14 | 29 | 10 | 18 | 1 |
| q-us-15 | 28 | 4 | 20 | 4 |
| q-us-16 | 27 | 6 | 19 | 2 |
| q-us-17 | 27 | 8 | 17 | 2 |
| q-us-18 | 27 | 8 | 19 | 0 |
| q-us-19 | 29 | 7 | 18 | 4 |
| q-us-20 | 28 | 7 | 20 | 1 |
| q-us-21 | 29 | 6 | 20 | 3 |
| q-us-22 | 27 | 4 | 20 | 3 |
| q-us-23 | 29 | 9 | 19 | 1 |
| q-us-24 | 30 | 4 | 24 | 2 |
| q-us-25 | 29 | 6 | 21 | 2 |
| q-us-26 | 28 | 8 | 18 | 2 |
| q-us-27 | 29 | 8 | 20 | 1 |
| q-us-28 | 28 | 4 | 21 | 3 |
| q-us-29 | 28 | 3 | 22 | 3 |
| q-us-30 | 27 | 9 | 16 | 2 |
| q-us-31 | 27 | 9 | 13 | 5 |
| q-us-32 | 26 | 6 | 18 | 2 |
| q-us-33 | 28 | 5 | 22 | 1 |
| q-us-34 | 10 | 2 | 7 | 1 |
| q-us-37 | 3 | 3 | 0 | 0 |
| q-us-38 | 20 | 2 | 11 | 7 |
| rc-us-1 | 28 | 6 | 14 | 8 |
| rc-us-2 | 28 | 4 | 17 | 7 |
| rc-us-3 | 28 | 2 | 19 | 7 |
| **Total** | 1033 | 246 | 675 | 112 |

Dominant exclusion reasons in the new-lead shards: NO_INSPECTABLE_STOCK 182, OUTSIDE_SPECIALIST_ANTIQUES_SCOPE 145, NEW_GOODS_MIX 144, MARKETPLACE_ONLY_STOCK 48, NO_RECENT_STOCK_ACTIVITY 45, CONTEMPORARY_ART 27, MULTI_DEALER_MARKETPLACE 22, AUCTION_BUSINESS 21, ALIAS_OF_EXISTING_SOURCE 14.

Yield stayed at about 3–9 ADDED per 28-domain chunk through the last launched wave (rare-book and coin chunks lowest), so the stop rule (< ~3 per chunk for two waves) was not reached. **Discovery stopped on the owner's instruction, not because the ceiling was reached.**

## Coverage and ceiling (capture–recapture)

Method: for each frame, coverage = already-live qualifying dealers found in the frame / (those + new dealers from the frame that qualified after review). The numerator counts only dealers that were live before the run **and still qualify** under today's policy (the 124 removed ones are not counted); the ledger baseline is therefore **243 qualifying dealers** (367 − 124). Wilson 95% intervals. Frames disagree: search-based frames are biased towards well-indexed dealers; directory/fair frames reveal niches.

Correction for unreviewed leads: only about half of the NEW leads were reviewed before the run stopped, so the raw number of newly qualified dealers undercounts and overstates coverage. The adjusted row scales the new-dealer count by the reviewed fraction (assuming the unreviewed leads qualify at the same rate; the chunk order put antique-flagged leads first, so this is, if anything, conservative).

| Frame class | Already live & qualifying | NEW leads | reviewed | NEW qualified | Coverage (95%) | Ceiling estimate |
|---|---:|---:|---:|---:|---|---|
| All frames (raw) | 118 | 2030 | 965 | 228 | 34% (29%–39%) | 713 (619–829) |
| All frames (adjusted for unreviewed leads, reviewed fraction 48%) | 118 | | | 480 | 20% (17%–23%) | 1231 (1051–1452) |
| Directory / association / fair frames (raw) | 89 | 1495 | 666 | 139 | 39% (33%–45%) | 623 (534–738) |
| Directory / association / fair frames (adjusted for unreviewed leads, reviewed fraction 45%) | 89 | | | 312 | 22% (18%–27%) | 1095 (916–1321) |
| Search frames (raw) | 29 | 535 | 299 | 89 | 25% (18%–33%) | 989 (735–1374) |
| Search frames (adjusted for unreviewed leads, reviewed fraction 56%) | 29 | | | 159 | 15% (11%–21%) | 1577 (1142–2217) |

**Reading:** the US ledger holds roughly a third (raw) to a fifth (adjusted) of the qualifying dealers the frames reveal, i.e. an estimated ceiling of about **700–1,450 qualifying dealers** with search-based frames pointing even higher (about 1,000–2,200). The stop condition (about 90% coverage and fewer than ~10 new dealers per 30 chunks) is far from met; the best-covered frames are the fine-art trade associations (NAADAA 100%, Winter Show about 90%, AADLA about 80%, ADA about 80%, MapRecord about 90%), while rare-book, coin, militaria and regional-trail frames are mostly new (coverage 0–50%).

Per frame (frames with ≥ 25 dealer domains and ≥ 5 resolved dealers, baseline 243):

| Frame | Seen | Live & qualifying | New qualified | Coverage | 95% | Ceiling |
|---|---:|---:|---:|---:|---|---|
| ILAB US member search/https://ilab.org/page/affiliate-search-results?c | 263 | 7 | 31 | 0.18 | 0.09-0.33 | 1319 (727-2635) |
| Original Miami Beach Antique Show 2026 exhibitor directory | 198 | 2 | 7 | 0.22 | 0.06-0.55 | 1094 (444-3843) |
| ANA dealer directory | 148 | 0 | 10 | 0 | - | - |
| antiquestoreatlas.com city page | 129 | 0 | 12 | 0 | - | - |
| NYIABF New York International Antiquarian Book Fair 2026 exhibitors | 105 | 3 | 9 | 0.25 | 0.09-0.53 | 972 (457-2732) |
| Original Miami Beach Antique Show 2025 exhibitor directory | 91 | 3 | 6 | 0.33 | 0.12-0.65 | 729 (376-2015) |
| Ephemera Society dealer member websites/https://www.ephemerasociety.or | 88 | 5 | 11 | 0.31 | 0.14-0.56 | 778 (437-1716) |
| NHADA Find a Dealer | 87 | 10 | 11 | 0.48 | 0.28-0.68 | 510 (359-857) |
| NHADA Find a Dealer directory | 79 | 7 | 9 | 0.44 | 0.23-0.67 | 555 (364-1052) |
| Whitehawk Santa Fe exhibitors | 73 | 6 | 8 | 0.43 | 0.21-0.67 | 567 (360-1137) |
| CA Int Antiquarian Book Fair participants | 72 | 3 | 10 | 0.23 | 0.08-0.50 | 1053 (484-2971) |
| enemymilitaria.com dealer directory | 56 | 0 | 6 | 0 | - | - |
| ADA member directory | 53 | 9 | 8 | 0.53 | 0.31-0.74 | 459 (329-785) |
| The Winter Show | 47 | 14 | 1 | 0.93 | 0.70-0.99 | 260 (246-346) |
| MapRecord US map dealers | 46 | 9 | 1 | 0.90 | 0.60-0.98 | 270 (247-408) |
| Winter Show 2027 exhibitors | 42 | 7 | 1 | 0.88 | 0.53-0.98 | 278 (249-459) |
| The Winter Show NYC exhibitors | 41 | 9 | 1 | 0.90 | 0.60-0.98 | 270 (247-408) |
| Whitehawk Shows exhibitors | 40 | 6 | 6 | 0.50 | 0.25-0.75 | 486 (326-958) |
| AADLA Art & Antique Dealers League of America | 39 | 12 | 3 | 0.80 | 0.55-0.93 | 304 (261-443) |
| AADLA members | 37 | 10 | 3 | 0.77 | 0.50-0.92 | 316 (265-489) |
| civilwardealers.com directory | 33 | 0 | 13 | 0 | - | - |
| Washington Winter Show exhibitors 2026/2027 | 33 | 5 | 11 | 0.31 | 0.14-0.56 | 778 (437-1716) |

## Open owner questions

Closed on 2026-12-05 (see the follow-up decisions): the five crawl-enabled removals, the weaker verdicts and the UNSURE list, the overrule candidates, the second storefronts, the human-remains scope (the three dealers are out) and the operator questions (section 5). Closed on 2026-12-06 by the owner's delegation: the two audit REMOVE verdicts, the hair/mummy scope and all borderline deferrals (see the decisions above).

1. Decisions that rest on a judgement line and can be reversed cheaply: the tolerance for labelled side sections (about 4%, see the follow-up), the strict reading for deferrals (undated stock counts against; a US home country needs first-party evidence: 16 dealers were excluded as HOME_COUNTRY_UNVERIFIED although many are probably US businesses), danishmodernsd.com (excluded as stale although the site is still edited), cepuckett.com (excluded as dormant: 3,304 of 3,943 products are a sold archive and no in-stock item has a first-party date, although third-party captures suggest the shop still operates), the sold-archive and dormant-shop removals (warrenantiques.com, salmonrarebooks.com, themodernvault.com, opamerica.com), the dealers kept although not measurable now (antiquemystique.com, greenwaldantiques.com, thebestthings.com, ogtstore.com, oldprintshop.com), ancientresource.com (excluded because the owner named it, though the stated reason was mummy wrappings, now declared fine), radio-guy.com, oldguns.net, and the near-line additions listed under the quality flags.
2. Remaining discovery (stopped on your order of 2026-12-06, not because the ceiling is reached; yields were still 9–22% in the last pools): the unflagged queue chunks (about 1,100 triaged domains, expected yield below 5%), about 329 domains held because a shared Fastly service answers HTTP 429 to our IP (never bypassed; retry from another time or network; e.g. civilwardealers.com), 6 sites deferred as unreachable in the last wave (review 2027-02-04; for two of them a run from another network may settle it: huntersantiques.com, lebarn.com), and harvest angles not yet used (the interrupted rare-book-specialty harvest `hv7-books`, whose partial leads are in `leads/harvest/hv7-books*`; names-only fair lists, which need a web search per name; further object niches). akinsamericana.com (second storefront of Rebel Relics) is deferred until its host is reachable again (review 2027-02-03).

## Quality flags on added dealers (borderline calls, as reported by the qualifiers)

- Near the 50% line, measured by census or dated sample: roseobscurities.com (56%), historyinink.com (≥ 55%), meyerbos.com (58%), thefirstedition.com (58%), bomsey-autographs.com (~60%), lawrencejeffrey.com (53%), currencyquest.com (53%), jptimepieces.com (62–65%).
- Added in the follow-up and near a limit: rarebooksleuth.com (58.3% pre-1970; apparel 3.96%, all newly made goods 4.7%; its eight used 1990s "First Edition Library" facsimile volumes, 2.9%, were counted as non-vintage books, counted as reproductions the new-goods total would be 7.6%), hellomanrong.com (31 in-stock items only, 71% pre-1970, no phone published), oldguns.net (58% pre-1970, interval 53–63%, with undatable items counted against; used modern books are 34% of its 2,353 items and only 34 of 99 sampled books are pre-1970, so it passes on the whole catalogue but not on its books).
- Added in the continued run and near a limit (from the audit): x20th.com (21 items, about 51–58% pre-1970), whitebarnantiques.net (49% / 54%), gfg.com (46% / 69–72%), tallpinesmotel-oldlures.com (44% / 78% of dateable items), tetsugendo.com (newest item 17 months old), americanillustrators.com (dormant since January 2022), ima-usa.com (about 8% current stock), luxurylinerrow.com (58%). See the hair/funerary note under open question 3.
- Near the new-goods or living-artist limit: davidcondon.com (~5% reproductions and new-in-box guns), lmfantiques.com (4.5% newly made iron), kentantiquegallery.com (6.8% living-artist cuffs, within the 10% tolerance).
- Site-integrity notes: thebigchandelier.com carries one injected off-topic SEO link (business facts intact); several US sites show injected spam links, so qualifiers checked for tampering.
- Country-only or state-only locations (policy E): midwestcivilwarrelics.com, shafrancollectibles.com, sorensengallery.com, ericsson-street-antiques.com. Logos are omitted where the only asset was a GIF, a white-on-transparent PNG or an inline SVG.
- Auction side activity recorded in the basis, e.g. acstickley.com (quarterly auctions on a subdomain), shannaschmidt.com (auction partnership).

## Technical notes

- US subdivisions (`US-CA` style) are accepted by the API; the API stores bare-host source URLs with a trailing slash, so ledger URLs must carry it (one dealer needed a corrected row).
- Cloudflare/Fastly/GoDaddy edges rate-limit or challenge heavy sampling; ordinary-browser `curl` retry, WooCommerce Store API, Shopify `products.json`, Squarespace `?format=json`, sitemap `lastmod` and image `Last-Modified` headers were the cheap measurements; store APIs include sold archives, so only in-stock items were counted.
- The crawler server runs on the host: for a crawl-enabled source the sequence is ingestion off through the API, wait until the crawler's next scope refresh has set `crawl_enabled=false` and `in_crawl_scope=false` (5–12 minutes), only then delete the listings and streams, the source, the Party and finally the crawler's own rows.
- Workspace (outside the repo): `/tmp/aura-dealer-discovery/US-par/` (tools, briefs, shard ledgers, verdict files, `STATE.md`).
