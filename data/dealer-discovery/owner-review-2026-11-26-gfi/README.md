# UK / France / Italy discovery campaign (2026-11-26)

The owner delegated the continuation: DACH stopped (measured coverage 94%), discovery restarted for the United Kingdom, France and Italy with the current policy. The earlier country runs
(2026-11-01..03) used an older policy, so the campaign has three parts: audit the live dealers against the current policy, re-qualify the exclusions, discover new dealers.
Ledgers: `countries/GB`, `countries/FR`, `countries/IT` (hosted-merchant ledgers untouched). Orchestrator workspace (not in the repo): `/tmp/aura-dealer-discovery/GFI-par/`.

## Policies applied (all in the skill and in the orchestration brief)
- No contemporary art; no vintage/new mixes (dedicated new-goods section or more than about 5% new items); auctions only out when the business mainly is an auction business; marketplace-only out;
  stock predominantly (more than half) antique or vintage (before about 1970); no catalogue of 300,000 or more listings (partner candidate, `CATALOGUE_TOO_LARGE_PARTNER_CANDIDATE`).
- **Policy D (decided by the orchestrator on the owner's delegation):** an itemised catalogue of identifiable antique items qualifies even when every price is "on request", matching the platform's own
  crawler contract. Sites without itemised stock (photo galleries without item data, business cards, exhibition-only) stay out. Earlier price-related exclusions were re-reviewed.

## Audit of the existing live dealers
Triage flags (auction, contemporary, new-goods wording) selected 367 of the 1,078 live dealers; 12 read-only audit agents checked each against the current policy: **227 keep, 107 out of policy, 33 unsure**
(UK 93 audited: 23 out; FR 195: 63 out, 26 of them not antique majority; IT 79: 20 out; plus troc29.fr, closing at year end). The 81 clear cases (confidence 0.8 or higher; UK 19, FR 50, IT 12) were removed: 71 sources without listings through the guarded tool, 10 with
35,683 listings (crawl switched off, listings deleted, search documents tombstoned), 79 orphan Parties erased with their shipping profiles (63), 102 locations and 102 geo resolutions deleted, row archive shredded.
Not removed: 25 weaker OUT verdicts and 33 unsure ones stay live (listed in the orchestrator workspace `reports/audit-decision.json`). troc29.fr closes on 31 December 2026 and stays until then.

## Coverage of the earlier ledgers (capture-recapture on fresh frames)
Share of the qualifying dealers found in each frame that were already in the ledgers before this campaign:

| Frame | GB | FR | IT |
| --- | --- | --- | --- |
| 96 fresh product-led web searches | 44% (26 of 59) | 62% (24 of 39) | 75% (30 of 40) |
| Association frames (LAPADA/PBFA; French SLAM/Carré Rive Gauche; Italian AAI/ALAI/ILAB) | 54% (60 of 111) | - (3 dealers) | 91% (75 of 82) |

So the UK was the thinnest ledger, then France, then Italy. The new dealers listed below close part of that gap.

## Re-review under Policy D (2026-11-27)
The 67 exclusions that only lacked published prices (UK 24, FR 22, IT 21) went back through the re-check flow: **41 qualified** (UK 12, FR 13, IT 16). Several "no prices" findings were simply wrong (prices are on view at
Antique Karen, Clive Payne, Denton, Métais, Ythurbide). Two French galleries (galeriedelalande.fr, ratton-ladriere.com) stay deferred because they sell their own new books in a dedicated section.

## State after the re-review (live and verified)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Added dealers (live) | 365 | 441 | 354 |
| Before the campaign | 286 | 460 | 332 |
| Removed as out of policy | 19 | 50 | 12 |
| New dealers from leads (wave 1) | 86 | 18 | 18 |
| Re-qualified under Policy D | 12 | 13 | 16 |

Running next: qualification of 372 further leads from OpenStreetMap (UK 208, FR 124, IT 40). Weaker audit verdicts (25 out, 33 unsure) stay live for now.

## OpenStreetMap leads (2026-11-27)
372 triaged OSM leads (UK 208, FR 124, IT 40) went to 11 qualifier agents: **70 dealers added** (UK 45, FR 15, IT 10), about 19% of the leads (UK 22%, FR 12%, IT 25%), much better than in DACH (4%) because the UK and French ledgers
were thin. Typical misses: multi-dealer antique centres, shops that only show an Instagram feed, brochure sites, new-goods retail.

| | UK | France | Italy |
| --- | --- | --- | --- |
| Added dealers (live, verified) | 410 | 456 | 364 |

Quality flags to keep in mind (all recorded in the ledgers): many UK and French dealers publish no operator or imprint (operator = trading name, confirmed by Companies House/SIRENE when possible); a number of
added dealers have price-on-request catalogues (Policy D) or only locality-level locations.

## Town-led searches and coverage after three waves (2026-11-27)
96 fresh town-led queries (UK 32, FR 32, IT 32; "antiquaire <ville> vente en ligne ... mentions légales" and equivalents) found 387 dealer-like websites; 166 live NEW leads went to 5 qualifier agents: **20 dealers added** (UK 8, FR 7, IT 5).

Coverage of the qualifying dealers in that independent sample, measured after the earlier waves (association/OSM/search) but before these 20 were added:

| | UK | France | Italy |
| --- | --- | --- | --- |
| Before the campaign (96 product-led searches, association frames) | 44-54% | 62% | 75-91% |
| After waves 1-2 (town-led sample) | 73% (22 of 30, CI 56-86%) | 79% (27 of 34, CI 63-90%) | 91% (49 of 54, CI 80-96%) |

Added dealers now (live, verified): **UK 418, France 463, Italy 369**. Italy is close to the level reached in DACH; UK and France still show gaps, so further rounds there are worthwhile, with diminishing yield
(this round: 8 of 84 UK leads, 7 of 75 FR leads; many leads were buying services, US sellers, multi-dealer centres or Instagram-only sites).

## Niche-by-region searches (round four, 2026-11-27)
64 queries "<niche> <region> dealer online shop ..." for the UK and France (clocks Kent, pewter, arms, maps Scotland, faïence Bretagne, horlogerie Jura ...) found 172 NEW leads; 140 live ones went to 4 qualifier agents:
**40 dealers added** (UK 24, FR 16). The UK yield was the best of any search round (24 of 77 leads).

Coverage of the qualifying dealers in this sample, measured before these 40 were added: **UK 48% (21 of 44, CI 34-62%), France 58% (22 of 38, CI 42-72%)**. Specialist niches were thinly covered even though
the town-led sample had suggested 73-79%. A fifth round with new niche and region combinations (all three countries) is running.

| | UK | France | Italy |
| --- | --- | --- | --- |
| Added dealers (live, verified) after round four | 442 | 479 | 369 |

## Round five (niche x region, all three countries, 2026-11-27)
96 new niche-by-region queries (UK 32, FR 32, IT 32; barometers, snuff boxes, Quimper, comtoises, presepi, Deruta ...) found 188 NEW leads; 170 live ones went to 4 qualifier agents: **25 dealers added** (UK 12, FR 7, IT 6).

Coverage of the qualifying dealers in this sample, measured before these 25 were added: **UK 54% (14 of 26, CI 35-71%), France 70% (16 of 23, CI 49-84%), Italy 86% (36 of 42, CI 72-93%)**.
Summary of the independent samples (share of the qualifying dealers found that were already added):

| Sample | UK | France | Italy |
| --- | --- | --- | --- |
| Before the campaign (product-led searches, association frames) | 44-54% | 62% | 75-91% |
| Town-led searches, after waves 1-2 | 73% | 79% | 91% |
| Niche x region searches, rounds 4+5 | 50% (35 of 70) | 62% (38 of 61) | 86% (36 of 42) |

Reading: Italy is nearly saturated; France is mid-way; the UK keeps showing specialist dealers (clocks, arms, tools, maps, silver, jewellery) that no earlier frame reached, so UK coverage of all eligible shops is
probably still around 55-65% and more niche rounds there pay off (about one qualifying dealer per 4-5 leads).

| | UK | France | Italy |
| --- | --- | --- | --- |
| Added dealers (live, verified) after round five | 454 | 486 | 375 |

Tooling note: the UK service code in the shard builder had a space ("UNITED KINGDOM_DELIVERY"); fixed to `UNITED_KINGDOM` in the orchestrator's `mk.py` (no shard contained the bad code).

## Round six (niche x region, UK and France, 2026-11-27)
80 new niche-by-region queries (UK 48, FR 32) found 147 NEW leads; 108 live ones went to 3 qualifier agents: **26 dealers added** (UK 21, FR 5).
Coverage of the qualifying dealers in these samples, measured before these 26 were added: **UK 57% (28 of 49, CI 43-70%), France 83% (24 of 29, CI 65-92%)**.

Trend of the niche-sample recapture (share of qualifying dealers found that were already added):

| Round | UK | France | Italy |
| --- | --- | --- | --- |
| 4 | 48% | 58% | - |
| 5 | 54% | 70% | 86% |
| 6 | 57% | 83% | - |

France is close to the level reached in DACH; Italy is nearly saturated. The UK improves slowly (about 20-25 new dealers per round), so it is still far from complete. Added dealers (live, verified) after round six:
**UK 475, France 491, Italy 375**.

## Round seven (UK niche x region, 2026-11-27)
48 more UK niche queries found 112 NEW leads; 81 live ones went to 2 qualifier agents: **15 dealers added** (7 + 8). About 40% of the leads were US or other foreign sellers.
Recapture on this sample, before the 15 were added: **UK 67% (31 of 46, CI 53-79%)**. UK trend: 48% (round 4), 54%, 57%, 67%. Added dealers (live, verified): **UK 490**, France 491, Italy 375.

## Round eight and closing state (UK, 2026-11-27)
48 more UK niche queries (clocks, furniture, garden/industrial/ephemera) found 106 NEW leads; 81 live ones went to 2 qualifier agents: **12 dealers added**. Recapture on this sample, before those 12: **UK 72% (26 of 36, CI 56-84%)**.
UK trend: 48%, 54%, 57%, 67%, 72%. The campaign stops here: the stop rule (about 75% coverage or fewer than about ten new dealers per round) is nearly met, and each further UK round brings about 10-12 dealers.

### Final numbers (live and verified against the backend)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Added before the campaign | 286 | 460 | 332 |
| Removed as out of policy (audit) | 19 | 50 | 12 |
| Added by the campaign | 235 | 81 | 55 |
| **Added now** | **502** | **491** | **375** |
| Coverage of qualifying dealers (latest niche sample, share already added before that round) | 72% | 83% | 86% |

All 371 dealers added by the campaign are listed with their listing-source ids in `gfi-added.tsv`. Every source was created with empty ingestion; no ingestion was enabled.

### What is open
(State after round eight; the audit leftovers and second-storefront items below were resolved in the second wave at the end of this file.)
- **Borderline additions:** many added dealers carry quality flags in the orchestrator's shard notes (price on request under Policy D, locality-only locations, operator = trading name, antique share only estimated at 55-70%). None was removed beyond the audit's clear cases.
- **Audit leftovers:** 25 weaker out-of-policy verdicts and 33 unsure ones from the policy audit stay live (list in the orchestrator workspace, `reports/audit-decision.json`); troc29.fr closes on 31 December 2026.
- **Second storefronts:** a number of dealers were deferred because they are further storefronts of operators that are already live (e.g. athey, antichitabarberia, vendoantiquariato); they need the `existingOperator` flow, not done yet.
- **Deferred pools:** about 170 UK, 470 French and 130 Italian dealers are DEFERRED (no address, no imprint, operator ceased, unreadable site); re-check dates run from 2027-01 to 2027-05.
- **Two French galleries** (galeriedelalande.fr, ratton-ladriere.com) are deferred over their own-publication sections.

## Second wave: open items resolved and rounds nine to fifteen (2026-11-27)
The owner asked to resolve the open items and to run more rounds. Both were done.

### Open items
- **Audit leftovers (58 verdicts).** Six agents re-judged the 25 weaker out-of-policy and 33 unsure verdicts with deeper samples (at least 40 items spread across each catalogue, shop APIs and the sites' own date filters). **48 were removed** (25 outside the majority-antique scope, 20 new-goods mixes, 1 contemporary art, 1 marketplace-only, 1 without itemised stock) and **10 stay**. Sites without an itemised catalogue were removed under Policy D; a dedicated new-goods section counted even when small, as the owner's "no vintage/new mixes" rule says.
- **Cleanup of the 48:** four of them had crawled listings (4,917 in total: luciusbooks.com 3,441, bijouxbaume.com 774, lacocotteenpapier.fr 617, echodestemps.fr 85); ingestion was switched off first, the listings were tombstoned in the search index and deleted, then the sources. The 48 Parties, 64 locations, 36 shipping profiles, 64 geo resolutions and the crawler's own rows for 20 removed sources were erased; the archive was shredded.
- **Further removals:** a mini-audit of dealers flagged by qualifiers removed antiquitedeco.com ("Meubles neufs" 19.6%) and gioielleriapennisi.com (dedicated new-goods collection, 2.8%); alpes-collections.com stays. A deeper check of 13 borderline recent additions removed dronfieldantiques.co.uk (reproductions 9-11%), proper-shop.co.uk (dedicated new-prints category) and atticstation.co.uk (Hornby model-railway section 5.7%). **Total removed in this wave: 53 (UK 10, France 29, Italy 14).**
- **Second storefronts (existingOperator).** Six were onboarded under their existing Parties: garretandhurst.com, antichitabarberia.com, antique-ship-in-a-bottle.com, ancient-art.co.uk, knightsantiques.co.uk, ukantiquesilver.com. About fifteen others were excluded (mirrors of the owner's catalogue, new goods, no stock, a different legal entity) or deferred (see open questions).

### New rounds (new frames, not more of the same queries)
| Round | Frame | Usable leads | Added |
| --- | --- | --- | --- |
| 9 | county / département / province-led searches | 186 | 27 |
| 10 | UK trade associations (ABA booksellers, BNTA, BADA via CINOA) | 263 | 85 |
| 11-12 | French and Italian directories and fairs (CNES, SLAM, Fine Arts Paris, Paris flea-market dealers, artedelmobileantico.com, Apart Fair, BIAF) plus crosslinks of live dealers | about 610 | 92 |
| 13 | client list of a UK web designer for antiques dealers | 60 | 25 |
| 14 | PBFA member profiles, fairs, society lists | 202 | 47 |
| 15 | LoveAntiques UK dealer directory | 381 | 60 |

**Added in this wave: 340 dealers (UK 244, France 69, Italy 27), listed with their listing-source ids in `gfi-added-2.tsv`.** Best frames by yield: the web designer's client list (about 40%), trade-association member lists (about 30%), French antiquarian booksellers. Weak frames: crosslinks of live dealers' link pages (mostly societies, museums and parked domains), the LoveAntiques directory (about 15%, most failures are missing addresses or dead sites), Italian directories (the Italian ledger is close to saturated).

### Coverage
Recapture on the county/département/province-led searches (share of qualifying dealers already in the ledger before the round): **UK 62% (31 of 50, CI 48-74%), France 86% (25 of 29), Italy 91% (42 of 46)**. The UK figure is lower than the niche-sample figure (72%) because the new frames (trade lists, designer portfolios, directories) reached about 200 dealers that web searches did not surface. France and Italy are close to saturated. The LAPADA member directory (about 410 profiles) produced no new domain: it was already fully covered.

### Final numbers (live and verified against the backend, incremental read-back of every managed dealer)
| | UK | France | Italy |
| --- | --- | --- | --- |
| After the first campaign | 502 | 491 | 375 |
| Removed in this wave | 10 | 29 | 14 |
| Added in this wave | 244 | 69 | 27 |
| **Added now (listing sources)** | **739** | **531** | **388** |

Every source was created with empty ingestion, apart from those where the owner had already enabled crawling (76 UK and 47 French sources, untouched). Nothing is committed.

### Open questions for the owner
(Questions 1-5 were answered by the owner on 2026-11-28 and resolved; see "Third wave" below. Questions 6-8 remain open.)
1. **Address rule.** About 90 UK dealers (and 3 Italian) qualify on stock but publish only a town or no postal address at all, so they are DEFERRED (`ADDRESS_UNPUBLISHED`, review 2027-02-25). Agents treated "town only" inconsistently: some onboarded such dealers with a locality-only location (as the ledger already does for earlier dealers), others deferred them. A clear rule (accept a first-party town or city as the location, or require a street address) would settle this and could add most of the 90.
2. **Bosley's group.** Coldstream Military Antiques (live) and five sister shops (dearoldblighty.com, regimentalbadges.com, buywyze.com, regimentalbrooches.com, sallybosleysbadgeshop.com) are listed as "shops" on the website of the military auction house bosleys.co.uk, with one shared phone and no legal entity named. The shops qualify on stock; whether auctions or shops are the main business cannot be told, so the five new ones are deferred (`AUCTION_SHARE_AMBIGUOUS`) and Coldstream stays live pending your decision.
3. **seidelcastello.com** (Italian, qualifies, 96% pre-1970) is blocked: the live location of its operator has no roles, which the onboarding tooling rejects for a reused location; a fix needs the owner's location edited, not a new location.
4. **legraantiques.co.uk:** taxidermy including human bones sold as "medical specimens"; deferred for a ruling (its only address has a non-existent postcode).
5. **Stale operator address:** newarkantiques.com now shows a different unit than the one stored for its Party.
6. **Quaritch** (own publications) and several own-publication or consignment cases remain deferred as owner decisions.
7. **Quality flags** on added dealers (recorded in each ledger basis): narrow majorities (memoiredudroit.fr 51.6% on an exact census, other bookshops at 53-58%), 6-8% living-artist shares at three art dealers, PO-box-only locations (the single-location policy then asserts inventory there), no legal entity named, a white-on-transparent logo recorded for one dealer, contact details only as images at antique-swords.com, and an invalid VIES result for the VAT number of militariainroma.com.
8. **Deferred pools** now hold about 480 UK, 540 French and 170 Italian dealers; re-check dates run from 2027-01-11 to 2027-05-25. troc29.fr closes on 31 December 2026. A hosted Antiques Atlas catalogue (hohobird.com) needs the hosted-merchant handling.

## Third wave: owner rulings applied and the address pass (2026-11-28)
The owner answered the open questions: a best-effort address is enough (town and country, even country only), missing shipping data is never a reason to leave a dealer out, the Bosley's group is an auction business, sensible default roles may be set, and the rest was left to the orchestrator.

### Rulings applied
- **Address and shipping are best-effort (Policy E).** A dealer is no longer deferred or excluded because it publishes no street address or no shipping terms. Location order of preference: street address as published, town/region plus country as published, the registered office of the company the site itself names (Companies House, SIRENE, Registro Imprese), country only. Roles: `BUSINESS_PREMISES` when the site says the dealer trades or is based there, `REGISTERED_ADDRESS` for an imprint or registry address, `CORRESPONDENCE` only for a PO box. Country-only locations (no `addressText`, no postcode) are accepted by the live API. No email and no phone is still `CONTACT_UNPUBLISHED`. The rule is in the skill and in the orchestration brief.
- **Address pass.** All 126 dealers deferred over an unpublished address, location or operator name were re-verified fresh (stock, new-goods share, home country, human remains) by 8 qualifier agents: **100 added** (UK 96, France 1, Italy 3), 16 excluded, 11 deferred (no email or phone published: 4; UK home country not evidenced: 4; stock unconfirmed: 2; new-goods share unclear: 1). Locations used for the added dealers: street or registry address about 15, town or region only about 50, country only about 35 (some dealers have two). The earlier "no address" verdicts had often missed addresses in footers, privacy policies and FAQ pages, which is where most street addresses came from.
- **Bosley's group = auction business.** The five sister shops are `EXCLUDED AUCTION_BUSINESS` and the live Coldstream Military Antiques source was removed (it had no listings; Party, location, shipping and geo rows erased, archive shredded).
- **seidelcastello.com** was onboarded as a second storefront of its Piacenza operator (`ls_01m8gys3rpe8cr1xetcawhpq27`, hosted ledger `IT/hosted/sei-del-castello`) after the owner's location got the default role `REGISTERED_ADDRESS`. The registered office in VIES (Via Sant'Eufemia 24) differs from the stored footer address (Via Mazzini 23).
- **legraantiques.co.uk** is excluded (`HUMAN_REMAINS_FOR_SALE`: real human bones in its taxidermy category). The new rule excludes human remains regardless of age; its sister antiqurio.co.uk was checked item by item (1,750 products) and added. A second dealer (thehouseofantiques.co.uk, human skulls) was excluded under the same rule.
- **newarkantiques.com:** the dealer's own contact page now names Container 5, James Watt Road (NG24 2FU). The Party got that location by relocation and the source's default was re-pointed. Its sister storefront ukantiquesilver.com still publishes the Kelham Road showroom, so the Party keeps both locations active; with two locations the single-location inventory policy no longer applies, so Newark cites its own contact page as inventory evidence and ukantiquesilver.com carries no inventory assertion. The same correction was needed for antiquities.co.uk (two active locations after its second storefront).
- **Living-artist works (clarification of the contemporary-art rule).** In a dealer whose stock is predominantly antique, works by living artists are tolerated up to about 10% of items, even in a dedicated category; the 5% limit applies to newly made furniture, objects, reproductions and designer pieces. This keeps the earlier 6-8% cases and reinstated rogers-forghani.com (a full census gave 5.1% living-artist works, antique share 80%).
- Kept excluded: antikobjet.fr (dedicated section of new 1/43 models, 0.9% of items; the rule counts a dedicated new-goods section even when tiny), violetgrey.co.uk and lucy-johnson.com (new goods).

### Progress (listing sources in the country ledgers, live and verified; full read-back of every managed dealer on 2026-11-28)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (existing ledgers, 2026-11-26) | 286 | 460 | 332 |
| After the first campaign (audit removals, re-reviews, rounds 1-8) | 502 | 491 | 375 |
| After the second wave (rounds 9-15, 53 removals) | 739 | 531 | 388 |
| **Now (third wave)** | **834** | **532** | **391** (+1 in a hosted ledger) |
| Change since the start | +548 (2.9 times) | +72 (+16%) | +59 (+18%) |
| Added by the whole campaign / removed as out of policy | 578 / 30 | 151 / 79 | 85 / 26 |
| Excluded in the ledger / still deferred | 1,096 / 369 | 727 / 534 | 323 / 164 |

The France and Italy ledgers were already large before the campaign, so most of their effort went into the policy audit (79 and 26 removals) rather than growth. All 100 dealers of the address pass are listed in `gfi-added-3.tsv`; `gfi-added-2.tsv` lists the dealers of rounds 9-15 that are still live.

### Distance to the ceiling
The ceiling is an estimate: the number of eligible dealers with a findable website, taken as the ledger size divided by the share of qualifying dealers that fresh, independent frames found already in the ledger.
- **Search-based frames** (county, département and province searches, round 9; ledgers then about 492, 462, 361 after the audit removals): coverage UK 62% (31 of 50, CI 48-74%), France 86% (25 of 29), Italy 91% (42 of 46), so about **UK 800 (670-1,030), France 540 (490-670), Italy 400 (375-455)**.
- **Directory and association frames** (rounds 10-15, share already in the ledger when each frame was harvested): UK 54% (292 of 543; 45% for the ABA/BNTA/BADA lists and the LoveAntiques directory, 70% for PBFA and society lists), France 42% (51 of 122), Italy 83% (105 of 127). These frames reach dealers that web searches never surface, so they imply larger populations (**UK about 1,000-1,200, France 600-1,100, Italy about 450**).
- The two estimators disagree because searches and directories reach different dealers; the real ceiling lies between them and is at least as high as the search-based figure. The UK ledger (834) already passed the search-based estimate (about 800), which shows that estimate was too low.

| | Live now | Ceiling (best range) | Share reached |
| --- | --- | --- | --- |
| UK | 834 | about 950-1,200 | about 70-88% |
| France | 532 | about 600-1,000 | about 55-90% |
| Italy | 391 (+1) | about 400-460 | about 85-98% |

Italy is at its ceiling for practical purposes. The UK is probably 10-30% short, France 10-45% short, mostly in specialist niches (booksellers, numismatists, militaria, Paris flea-market dealers) and small dealers listed only in directories. Beyond that, the deferred pools (UK 369, France 534, Italy 164, re-check dates from 2027-01-11) hold dealers whose sites were down or unverified; a re-check typically recovers a minority. A fresh independent sample (a new frame not used so far) would narrow the France and UK ranges.

### Still open
- **Quaritch and other own-publication or consignment cases** stay deferred as owner decisions (question 6 above), as do the quality flags (question 7) and the deferred pools (question 8; hohobird.com needs hosted-merchant handling).
- **Dealers with only a PO-box or correspondence location** (UK 111, France 13, Italy 3 default locations): the single-location policy asserts advertised inventory at that address. The brief says a PO box establishes no stock; a decision is needed whether to clear those assertions.
- **211 live dealer Parties (Italy 85, UK 60, Netherlands 35, Canada 30, others 1 each) have a location with empty roles** from the earliest onboarding. This blocks any second-storefront handoff for them; setting default roles would fix it.
- **Two new-goods borderline deferrals:** mdaantiques.com (8-10% hand-decorated pieces of unclear age) and the 4 UK dealers without any published email or phone (decoinstylevintage.co.uk, fetchandfound.co.uk, rettendonantiques.com, vintagemetalware.co.uk).
- Nothing is committed.

