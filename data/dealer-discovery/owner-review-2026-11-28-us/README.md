# United States dealer discovery — owner review, 2026-11-28

Run `2026-11-28-us-par-*` (orchestrated, parallel sub-agents; nothing committed). Ledger: `countries/US/`. Policies: owner decisions B–G of the GB/FR/IT campaign applied to the US (majority pre-1970 stock, no new-goods mix > ~5% or dedicated section, living-artist works tolerated ≤ ~10%, auctions only when the business mainly is one, price on request fine if itemised, best-effort address/shipping/operator, web-form-only contact accepted, catalogues ≥ 300,000 are partner candidates). Paid-data spend: $0. Ingestion: every new source created empty.

## Result in one table

| | Before | After |
|---|---:|---:|
| ADDED (live listing sources) | 367 | **489** |
| DEFERRED | 202 | 288 |
| EXCLUDED | 50 | 830 |

Net of this run: **246 dealers added** (list: [us-added.tsv](us-added.tsv)), **124 existing dealers removed** after the policy audit. Full live read-back (`verify.py`, FULL) passed for all 489 sources; `api.py audit` rc 0.

## Audit of the 367 dealers that were already live

The older US runs used a looser policy (art relevance, no majority-antique or new-goods check). Every live dealer was re-measured by a read-only agent (spread sample ≥ 40 current items or the shop's API), then 94 unsure or borderline verdicts were re-measured a second time (48 verdicts changed). Final verdicts: **201 KEEP, 163 REMOVE, 3 UNSURE**.

**Removed (124):** only REMOVE verdicts with confidence ≥ 0.85 and no owner-enabled ingestion, through the guarded flow (allowlist → `remove.py` → `purge.py orphans --with-shipping` → geo → crawler check → archive shredded). Reasons: NEW_GOODS_MIX 73, CONTEMPORARY_ART 32, OUTSIDE_SPECIALIST_ANTIQUES_SCOPE 8, POST_WAR_MODERN_ART 7, MARKETPLACE_ONLY_STOCK 3, NO_INSPECTABLE_STOCK 1. Removed sources: 124 deleted, 121 orphaned Parties, 141 locations, 58 shipping profiles, 141 geo resolutions, 10 crawler source rows; none had ingested product data. Every removal is a top-level EXCLUDED row with the measured basis in the ledger.

**Not removed (owner questions):**
- Five REMOVE verdicts whose ingestion the owner had switched on (`WEB_CRAWL`): averygalleries.com, clockgallery.net, lopezbooks.com, michelebeiny.com, mirviss.com. Removing them needs deletion of ingested data (`purge.py` ingestion-off/delete phases), which this brief did not authorise.
- 39 further REMOVE verdicts below 0.85 confidence stay live (`shards/audit/final.tsv` in the workspace). Typical: a dedicated reproduction/custom section of 1–9%, living-artist share 12–16%, dormant but still purchasable shops. Weakest, as flagged by the auditors: themodernvault.com (6 live items), warrenantiques.com (dormant since 2019), jewett-berdan.com, jdorientalrugs.com (1.5% reproduction section), goldentriangle.biz, trademarkantiques.com, morninggloryjewelry.com.
- 3 UNSURE (site down or bot-challenged): antiquemystique.com, garveyrita.com, greenwaldantiques.com.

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

1. The five crawl-enabled REMOVE dealers above (data-bearing removal needs an explicit instruction).
2. The weaker REMOVE verdicts and the UNSURE list: decide the line for tiny labelled reproduction/custom sections (< ~4%) and for dormant but purchasable shops.
3. Strong dealers excluded over a tiny dedicated new-goods section (overrule candidates): thewarfront.com (about 3,100 WWII items, 0.7% merchandise/reproductions), rarity7.com (1.7%), rarebooksleuth.com (3.8%), revivalantiques.com (2.6%), rockymountainquilts.com.
4. Human-remains scope: ancientresource.com (mummy wrappings and animal mummies) deferred; lostnfoundrelics.com deferred (bone-mask check unfinished); radio-guy.com added with one medical teaching slice ("Real Bone Cross Section", species unstated) flagged in its basis.
5. Operator questions: William Reese Company was added as its own operator although James Cummins Bookseller (already live) co-owns it since 2022; govirarebooks.com is the separate US LLC of an Italian Party already live (libreriagovi.com); oldguns.net deferred (89% of items belong to a second seller).
6. Second storefronts of live dealers still to onboard through the existing-operator flow: akinsamericana.com (reuse Rebel Relics Party), hixenbaugh.net, americanfashionmagazines.com (operator of oldfloridabookshop.com), danishmodernsd.com (sister of India Street Antiques), hellomanrong.com (sister of Cabbage Coins).
7. Remaining discovery (not run): queue chunks 39–52 (about 400 leads), the 5 remaining re-check chunks (`rc-us-4` to `rc-us-8`, about 137 deferred dealers) and about 235 domains held because a shared Fastly service answers HTTP 429 to our IP (never bypassed; retry from another time or network).

## Quality flags on added dealers (borderline calls, as reported by the qualifiers)

- Near the 50% line, measured by census or dated sample: roseobscurities.com (56%), historyinink.com (≥ 55%), meyerbos.com (58%), thefirstedition.com (58%), bomsey-autographs.com (~60%), lawrencejeffrey.com (53%), currencyquest.com (53%), jptimepieces.com (62–65%).
- Near the new-goods or living-artist limit: davidcondon.com (~5% reproductions and new-in-box guns), lmfantiques.com (4.5% newly made iron), kentantiquegallery.com (6.8% living-artist cuffs, within the 10% tolerance).
- Site-integrity notes: thebigchandelier.com carries one injected off-topic SEO link (business facts intact); several US sites show injected spam links, so qualifiers checked for tampering.
- Country-only or state-only locations (policy E): midwestcivilwarrelics.com, shafrancollectibles.com, sorensengallery.com, ericsson-street-antiques.com. Logos are omitted where the only asset was a GIF, a white-on-transparent PNG or an inline SVG.
- Auction side activity recorded in the basis, e.g. acstickley.com (quarterly auctions on a subdomain), shannaschmidt.com (auction partnership).

## Technical notes

- US subdivisions (`US-CA` style) are accepted by the API; the API stores bare-host source URLs with a trailing slash, so ledger URLs must carry it (one dealer needed a corrected row).
- Cloudflare/Fastly/GoDaddy edges rate-limit or challenge heavy sampling; ordinary-browser `curl` retry, WooCommerce Store API, Shopify `products.json`, Squarespace `?format=json`, sitemap `lastmod` and image `Last-Modified` headers were the cheap measurements; store APIs include sold archives, so only in-stock items were counted.
- Workspace (outside the repo): `/tmp/aura-dealer-discovery/US-par/` (tools, briefs, shard ledgers, verdict files, `STATE.md`).
