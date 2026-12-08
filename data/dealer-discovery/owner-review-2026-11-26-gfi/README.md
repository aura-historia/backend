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

## Fourth wave: owner decisions applied, pool re-checks and round 16 (2026-11-28)
The owner decided: clear the PO-box inventory defaults, set default roles on locations with empty roles, decide the remaining owner calls myself, and continue in all three countries until the ceiling is reached.

### Decisions applied
- **PO-box defaults cleared:** the single-location inventory policy no longer asserts stock at a location whose only role is `CORRESPONDENCE`. 298 policy assertions were cleared platform-wide (127 in UK/FR/IT, about 170 in other countries' ledgers); explicit first-party inventory evidence was never touched, and `inventory.py` follows the same rule, so new onboardings do not set it either.
- **Empty roles set:** all 213 locations on 211 live dealer Parties had no role (Italy 85, UK 60, Netherlands 35, Canada 30, others 3). Default roles were set from the stored labels: 205 `BUSINESS_PREMISES`, 8 `CORRESPONDENCE` (labels saying the address is contact-only or the premises use is unverified). The ledger rows carry the roles; every touched ledger verified against the backend.
- **Other owner calls (orchestrator, recorded in the brief):** operator identity is best-effort (trading name when the site names no seller; a ceased registry entry with no visible successor still defers); old "stock unverified" deferrals are re-measured fresh; own publications count as new goods (5% limit); auction share is decided from the site itself; hosted or marketplace-only catalogues are excluded; a dealer whose only contact is a web form is onboarded with the contact channel recorded (Policy G).

### Work done
| Stage | UK | France | Italy |
| --- | --- | --- | --- |
| Re-check of the legacy deferred pool (old runs, stricter standard) | 11 of 62 | 28 of 308 | 20 of 92 |
| Contact-form-only dealers re-checked | 10 of 22 | 4 of 10 | - |
| Round 16: new directory, portal, fair and association frames (about 1,450 new leads) | 178 of 709 | 98 of 502 | 24 of 123 |
| Second-storefront handoffs | 2 | 1 | 2 |
| Removed after a deeper audit of thin-evidence additions | 3 | 2 | 0 |

Round 16 used frames not used before: Antiques Atlas, Sellingantiques, the Salvo and Decorative Fair lists, theantiquestores and bookshop directories, militaria, medal and horology dealer lists (UK); l-antiquaire.com, Artisans Monumentum, BRAFA, ILAB France, SNCAO and philately and militaria directories (France); Florence and Piedmont lists and city directories (Italy). Yield by chunk fell from about 35% (UK) and 25% (France) at the start to 3-8% in the last UK chunks. All 373 dealers of this wave are listed in `gfi-added-4.tsv`.

### Progress (listing sources in the country ledgers, live and verified; full read-back of every managed dealer)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the first campaign | 502 | 491 | 375 |
| After the second wave | 739 | 531 | 388 |
| After the third wave | 834 | 532 | 391 |
| **Now** | **1,031** | **661** | **437** |
| Change since the start | +745 (3.6 times) | +201 (+44%) | +105 (+32%) |
| Added by the whole campaign / removed as out of policy | 778 / 33 | 282 / 81 | 131 / 26 |
| Excluded in the ledger / still deferred | 1,553 / 502 | 1,334 / 326 | 470 / 97 |

### Distance to the ceiling (updated)
Round 16 doubled as a coverage measurement: the share of the qualifying dealers found in each new frame that were already in the ledger when the frame was harvested was **UK 72% (498 of 689, CI 69-75%), France 67% (228 of 342, CI 62-71%), Italy 72% (62 of 86, CI 62-80%)**. Against the ledgers of that time (about 845, 560 and 411) this puts the eligible, findable population at about **UK 1,170 (1,125-1,225), France 840 (790-900), Italy 570 (515-660)**. The earlier search-frame estimates (UK about 800, France about 540, Italy about 400) were too low, because directories and fairs reach dealers that searches do not. The figures below combine both views.

| | Live now | Ceiling (best range) | Share reached |
| --- | --- | --- | --- |
| UK | 1,031 | about 1,150-1,250 | about 83-90% |
| France | 661 | about 800-900 | about 73-83% |
| Italy | 437 | about 480-570 | about 77-91% |

**Where I stopped, and why.** The pools that worked are exhausted: every round-16 lead has a decision, the legacy deferred pools were re-checked (the last French chunks were skipped at 0-2% yield), and the late UK chunks yielded only 1-5 dealers per 28 domains. What remains is mostly (a) dealers behind bot walls that are never bypassed (round 16 alone left 118 UK, 37 French and 18 Italian dealers deferred as unreachable, re-check dates from 2027-01-12), (b) dealers listed only in long-tail frames with low qualifying rates (for example the roughly 5,900 small-town profiles of l-antiquaire.com, the theantiquestores county pages, medal and horology dealer lists) and (c) dealers no frame lists. A further round would cost about as much as this one for an expected 50-100 more dealers, mostly in France.

### Still open for the owner
- **Weapons:** deactivated-guns.co.uk and Arundel Militaria (about 2% live firearms) are live; no rule covers firearms trade beyond "historical militaria is fine".
- **Human-remains rule edge cases:** shops were excluded for a single sold skeleton (fleetingfoxantiques.co.uk), human teeth in 2-3 of about 145 objects (meyeroceanic.art), one human-bone arrow-point lot (voyageursetcurieux.com): the rule excludes regardless of share.
- **Dedicated-section rule edge cases:** Centurion militaria (reproduction category of 2 of 1,142 items) and Dixons medals (about 2% new) were excluded under "a dedicated new-goods section counts even when tiny"; antikobjet.fr (0.9%) likewise.
- **Borderline keeps** (basis recorded per dealer): robertaebasta.com (41% dated pre-1970, 44% undated), didierlegall.fr (51%), cj-artasie.com (19% dated, Asian antiques), gillgioie.it (9% modern jewellery section), fioriniantichita.it, tinianumismatica.com and marcmaison.art (newest items 18-20 months old), coachhouseantiquesandart.co.uk (living makers about 8-12%).
- **Deferred pools:** UK 502, France 326, Italy 97, mostly unreachable hosts; re-check dates run from 2027-01-12.
- The owner's `countries/US` ledger shows uncommitted changes that are not from this campaign.
- Nothing is committed by this campaign.

## Fifth wave: share-based new-goods rule, round 17 and handoffs (2026-11-28/29)
The owner ruled that firearms are fine, that tiny new-goods sections (0.2%, 0.9%) are negligible and no reason for exclusion, that the borderline keeps are mine to decide (all stay), and asked for another round with very thorough coverage in the UK, France and Italy (the US ledger belongs to another agent and was left alone).

### Rulings applied (Policy H in the brief)
- **New goods are judged by share only.** Up to about 5% of current items is negligible, a dedicated category or section of any size is no reason by itself; above about 5% the dealer is `NEW_GOODS_MIX` with the measured counts. Services (bespoke, repair, replica) mentioned in text without catalogue items do not count. Living-artist works keep their 10% tolerance. Coin dealers: mint issues dated 2020 or later count as new, older modern coins count only against the pre-1970 share.
- **346 earlier new-goods exclusions were reopened and re-measured** (UK 210, France 96, Italy 40): **42 now qualify** (UK 27, France 10, Italy 5, for example antiquarian fire-surround, rug, jewellery and bookseller dealers whose new share is 0.2-5%); the other 304 held on the numbers (shares from about 6% to 100%).
- **Round 17** used frames not used before: Proantic France (about 2,000 department pages), Mercanteinfiera fair profiles, the native sites of dealers we hold only through hosted catalogues, theantiquestores.com, antiqueswebsite.co.uk, the medal, horology, arms and photograph dealer lists (including archived copies of dead fair pages), the Antiques Boutique and Militaria Zone dealer pages, the remaining l-antiquaire.com profiles and Artisans Monumentum categories. About 1,540 new leads plus 296 earlier frontier leads were triaged; **236 dealers added** (UK 119, France 85, Italy 32) from 1,216 decided (about 19%, falling from 30% in the first chunks to 5-10% in the last).
- **Second storefronts:** 9 more were onboarded under their existing Parties (UK 3, France 3, Italy 3); about 25 other candidates were aliases, mirrors, editions or out of policy.
- **Audit of thin-evidence additions:** 7 removed (UK 2, France 4, Italy 1: cushions made up from old textile at 95% of the catalogue, 'Neuf' reissues at 13%, undated or below-majority stock, a catalogue unchanged since May 2023); the other 20 audited dealers stay, including the near-limit cases.

### Progress (listing sources in the country ledgers, live and verified; full read-back of every managed dealer on 2026-11-29)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the second wave | 739 | 531 | 388 |
| After the third wave | 834 | 532 | 391 |
| After the fourth wave | 1,031 | 661 | 437 |
| **Now** | **1,177** | **754** | **473** |
| Change since the start | +891 (4.1 times) | +294 (+64%) | +141 (+42%) |
| Added by the whole campaign / removed as out of policy | 926 / 35 | 379 / 85 | 168 / 27 |
| Excluded in the ledger / still deferred | 1,887 / 701 | 1,625 / 379 | 600 / 136 |

All 275 dealers of this wave are listed in `gfi-added-5.tsv`.

### Distance to the ceiling (updated again)
Round 17 repeated the coverage measurement with frames chosen for reach: the share of the qualifying dealers found in each frame that were already in the ledger at harvest time was **UK 64% (197 of 309, CI 58-69%; 19% on the plain portal lists, 61-76% on specialist and marketplace frames), France 73% (220 of 303, CI 67-77%), Italy 82% (140 of 171, CI 75-87%)**. Against the ledgers of that time (about 1,060, 670 and 440) the eligible, findable population is about **UK 1,500-1,800, France 870-1,000, Italy 510-590**.

| | Live now | Ceiling (best range) | Share reached |
| --- | --- | --- | --- |
| UK | 1,177 | about 1,350-1,800 | about 65-87% |
| France | 754 | about 880-1,000 | about 75-86% |
| Italy | 473 | about 520-600 | about 79-91% |

The UK estimate keeps rising because every new type of frame (portals, dealer-platform client lists, specialist lists) reaches a long tail of small dealers that searches and associations never listed; UK dealers are the least concentrated. France and Italy converge: their estimates moved by 5-10% between rounds. Further UK rounds still pay (the plain-portal frames found 22 new qualifying dealers against 5 known), but the yield per lead is now 5-10% in the late chunks, and about a third of all leads end deferred as unreachable (bot walls that are never bypassed; UK deferred pool 701, re-check dates from 2027-01-12).

### Still open for the owner
- All earlier borderline keeps stay (decided). Near-limit cases added this wave are recorded in each ledger basis (for example formesutiles.com and galeriebleumagenta.com at 44-74% depending on whether circa-1970 counts, stonesby.net at 12% post-1970 works, scaviationcollectibles.co.uk at 7% on a 14-item shop).
- Own-publication rule edge: dipintiantichi.info (old masters) was excluded because its own exhibition catalogues are 20% of purchasable entries.
- Human-remains rule edge cases (single sold skeleton, relics, teeth in 2-3 objects) are excluded as before.
- Deferred pools: UK 701, France 379, Italy 136, mostly unreachable hosts.
- Nothing is committed by this campaign.


## Sixth wave: round 18, handoffs and the post-round audit (2026-11-29)
The owner said "Continue." after the fifth wave. The WebSearch budget (200 calls) was already used up, so round 18 relied on fetched pages (member lists, platform client lists, directories) for most of its frames.

### What was done
- **Round 18 frames** (not used before): The Hoarde and Decorative Collective seller profiles, the antique-centres PDF, SLAD members, Treasure House Fair exhibitors, the Antiques and Fine Art directory, Kensington Church Street (archived copy), MilitariaMart and the Concept500 dealer list, Collect Ireland (Northern Ireland) and 61 niche WebSearch queries before the budget ended (UK); the Livre Rare Book annuaire (about 4,400 entries, 1,860 with their own site), phil-ouest and regional guides (France); fairs, quarters and platform lists (Italy). 949 new leads (UK 552, France 324, Italy 64) were qualified in 24 chunks: **163 dealers added** (UK 88, France 65, Italy 10; 7 of them were removed again by the audit below), about 17% of the leads; the late chunks yielded 10-25%, higher than the 5-10% of the end of round 17 because the new frames reach populations the earlier ones did not (militaria shops, small bookseller sites).
- **Second storefronts onboarded under their existing Parties:** theoldbrigadeantiques.co.uk (The Old Brigade), british-military-medals.uk (British-Navy-Medals.uk operator), epsom1944.com (CS Militaria). staybrite-anodised-british-army-cap-badges.com (same operator) was excluded: only 38% of its listings are provably pre-1970.
- **Re-check:** philately is judged by share like coins (classic stamps, covers and postal history are antique collectibles; modern issues and collector supplies count as new goods). philatelie-berck.com (74% pre-1970, supplies under 1%, last products October 2026) was reopened and added; the other French stamp shops had been excluded on measured modern-issue or new-goods shares, so nothing else was reopened.
- **Audit of thin-evidence additions** (48 dealers, read-only re-measurement): **7 removed**: merchantandfound.com (8.1% newly made goods), maison-joubert.fr (about 11% bullion and modern coins), galerie-parallele.com (44% pre-1970), carafesetchandelles.fr (19%), hakaora.com (newest item 25.5 months old), jeffphotos.com (3 items, newest 19 months), strackbooks.nl (22,900 stock entries in 16 PDF lists, only about 61 current books itemised in HTML: a PDF-only catalogue is `NO_INSPECTABLE_STOCK`). The other 41 stay.
- Verified live after the wave: full read-back of every managed dealer (rc 0), indexes and the known-domain snapshot regenerated, inventory assertions already consistent (nothing pending).

### Progress (listing sources in the country ledgers, live and verified on 2026-11-29)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the fifth wave | 1,177 | 754 | 473 |
| **Now** | **1,267** | **814** | **483** |
| Change since the start | +981 (4.4 times) | +354 (+77%) | +151 (+45%) |
| Added by the whole campaign / removed as out of policy | 1,017 / 36 | 445 / 91 | 178 / 27 |
| Excluded in the ledger / still deferred | 2,079 / 827 | 1,854 / 397 | 637 / 139 |

The 160 dealers of this wave that are live now are listed in `gfi-added-6.tsv` (UK 90, France 60, Italy 10).

### Distance to the ceiling (revised upwards)
The same capture-recapture measurement on round 18's frames (share of the qualifying dealers found that were already in the ledger at harvest time): **UK 45% (73 of 161, 95% interval 38-53%), France 49% (62 of 126, 41-58%), Italy 69% (18 of 26, 50-83%)**; it was 64%, 73% and 82% on round 17's frames. The UK platform and militaria frames alone gave 1 known against 38 new. The drop is not a sign of a bigger shrinking effort: it means round 18's frames reached sub-populations (military collectibles, small independent booksellers on shared platforms, dealers that appear in no association) that the earlier frames had never listed, so the earlier ceiling estimates were too low. Capture-recapture assumes independent frames, which is false here, so the ranges below are indicative.

| | Live now | Ceiling (indicative range) | Share reached |
| --- | --- | --- | --- |
| UK | 1,267 | about 1,700-2,600 | about 49-75% |
| France | 814 | about 1,200-1,700 | about 48-68% |
| Italy | 483 | about 520-700 | about 69-93% |

Italy is nearly saturated; the UK and France are not. A further round with fetched frames (collector-society trade lists, fair exhibitor lists, portals and platform client lists for the UK; antique villages, specialist directories for France; regional associations for Italy) was started on 2026-11-29; its result is not part of the figures above.

### Still open for the owner
- **Third Reich militaria:** several UK shops sell original WWII German militaria (antiquitiesofthereich.com, wehrmachtmilitaria.co.uk, ww2-militaria.co.uk, ww2germandaggers.com, hannahsreich.co.uk, hugosreich.com; epsom1944.com is also mostly German pieces). They sell original period items and are legal historical militaria, so they were onboarded under the "firearms and militaria are fine" ruling, but whether this content fits the product's content policy is the owner's call; the sources can be removed with the guarded flow if not.
- Borderline keeps stay (decided), for example dking.co.uk (51.8% pre-1970 of 853 books), charliebordewich.com (48.5% strict, about 53% with named period makers), jamandpop.co.uk (45% strict, about 51%), originalhomewares.com (52.6%), circamobilier.com (51%, newest item 17 months), antonioantiques.it (48% strict, 54%), holdfast.london (54%), chemin-des-philosophes.fr (57% or 51% counting each series once), martyndowner.com (two itemised items, price on request), re-bis.org (association with a SIRET selling fixed-price rare books: treated as a dealer).
- Deferred second storefronts not onboarded: fourthreichmilitaria.com (5 items, only a shared mobile number links it to Special Badge Services), militaria-1418-3945.com (members-only login catalogue of the live Malvaux operator).
- **Ingestion observation:** since the previous verification, ingestion (`WEB_CRAWL`) was configured at 2026-11-29 09:00 UTC on 707 French listing sources; this campaign never enables ingestion (all its sources are created with an empty list), so someone else did it. The campaign's removal guard (live ingestion must match the ledger) will refuse to remove those sources until that is cleared.
- Deferred pools: UK 827, France 397, Italy 139, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Nothing is committed by this campaign.

## Seventh wave: round 19, handoffs and the post-round audit (2026-12-05)
After the weekly quota reset the owner ruled: "third reich is entirely allowed. dont touch ingestion - ignore. you decide all borderline cases. Continue UK, france and italy, dont stop unless i stop you. when quota is reached auto-continue on reset." This closes two of the open items of the sixth wave: original Third Reich / WWII German militaria stays onboarded and is no longer a content-policy question, and the ingestion changes made by someone else are left alone (this campaign still creates every source with an empty ingestion list; the removal guard skips sources that have ingestion configured). All borderline calls are made by the orchestrator and recorded with their measured numbers in the ledger basis.

### What was done
- **Round 19** (fetched frames only, the WebSearch budget stays exhausted): 24 chunks of about 590 leads, qualified by 24 agents; the weekly limit had killed the first 20 agents of the round on 2026-11-29 before they wrote anything, so they were relaunched with the same chunks. **64 dealers added** (UK 36, France 20, Italy 8). Fresh leads from the new frames yielded about 16% (61 of about 370); the old frontier leads re-queued into chunks GB-141..148 and FR-80 yielded about 1% (3 of about 220) because they were nearly all cross-links to businesses outside the UK (mostly US, then Ireland, France, Belgium); those leads were routed to their own countries' frontier files instead.
- **Second storefronts onboarded under their existing Parties:** retrospectiveinteriors.com (Marylebone Antiques), vintagegoldwatches.com (Vintage Gold Watches London Ltd; 7% watch accessories kept, flagged in the basis), thevintageteacup.co.uk (Coscombe Fine Porcelain, identity 0.96) and monetedacollezione.com (Numismatica Luciani S.R.L., same P.IVA, valid in VIES). pendleantiques.co.uk, garretandhurst.com and three Italian merchants' native sites (antichitabarberia.com, antichitagulino.it, antichitaperla.com) turned out to be live already through their hosted ledgers.
- **Audit of all 64 additions** (read-only re-measurement against the live sites): **1 removed**, 3-fil.com (Italian stamp dealer, about 30% of its rows pre-1970; Italia Repubblica alone is 13.6% pre-1970 over 2,225 rows). The other 63 stay. Borderline keeps with their measured numbers: classic-modern.co.uk (50% pre-1970), robertaebasta.co.uk (about 51%, living-artist works about 10%), coscombefineporcelain.com (about 50-65%, current-range Herend about 12.5% not counted as new), patrimoinejoaillerie.com (43%), hubertduchemin.com (12.5% living artist), latapisserie20e.com (61%), galerie-mermoz.com (newest item 16.6 months), jacquelinesimcox.com (newest catalogue item October 2023, a 2026 catalogue and exhibition page), lovethatjewellery.co.uk (3 items in stock), feeandme.com (undated listings), pascassio-manfredi.com (4 items).
- Verified live after the wave: full read-back of every managed dealer for the three countries (rc 0; UK 1,306 / France 834 / Italy 491 listing sources equal the ledgers), the inventory assertions (nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-05)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the sixth wave | 1,267 | 814 | 483 |
| **Now** | **1,306** | **834** | **491** |
| Change since the start | +1,020 (4.6 times) | +374 (+81%) | +159 (+48%) |
| Added by the whole campaign / removed as out of policy | 1,056 / 36 | 465 / 91 | 187 / 28 |
| Excluded in the ledger / still deferred | 2,189 / 854 | 1,951 / 404 | 711 / 147 |

The 67 dealers of this wave that are live now (63 qualifier adds and the 4 second storefronts) are listed in `gfi-added-7.tsv` (UK 39, France 20, Italy 8).

### Distance to the ceiling
Capture-recapture on round 19's frames (share of the qualifying dealers found that were already in the ledger at harvest time): **UK 72% (84 of 116, 95% interval 64-80%), France 76% (54 of 71, 65-84%), Italy 71% (10 of 14, 45-88%)**, up from 45%, 49% and 69% on round 18's frames. Round 19's frames were mostly directory-type pages that earlier rounds had already covered, so the higher coverage reflects exhausted frames, not a proven end; the intervals are wide and the independence assumption is false. The ceiling ranges of the sixth wave stay the working estimate (UK about 1,700-2,600, France about 1,200-1,700, Italy about 520-700). Round 20 therefore moves to data-driven frames (OpenStreetMap shop types other than antiques with website tags, certificate-transparency host names with trade keywords, collector-society trade lists, Wayback copies of fair exhibitor lists, regional trees); the crt.sh web interface proved unusable (persistent 502 errors and no mid-pattern wildcards), so that frame was dropped.

### Open items
- Deferred pools: UK 854, France 404, Italy 147, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); the removal guard refuses to remove those sources, so any audit removal among them must be handled by the owner of the ingestion configuration.
- Nothing is committed by this campaign.

## Eighth wave: rounds 20 and 21, handoff and the post-round audit (2026-12-05)
The standing owner orders of 2026-12-05 apply unchanged (run until stopped, Third Reich militaria allowed, ingestion untouched, borderline calls by the orchestrator).

### What was done
- **Round 20** used data-driven frames instead of directory pages: OpenStreetMap shop types other than antiques that carry a website tag, certificate-transparency host names with trade keywords (the crt.sh web interface only answers trailing-wildcard prefix patterns such as `antichita%`), Wayback copies of fair exhibitor lists and regional directory trees. **Round 21** worked the leftovers (the remaining France harvest, the UK certificate-transparency harvest and leads that other shards had routed to the three countries). Together 708 leads were qualified in 27 chunks (UK 155, France 349, Italy 204). **45 dealers added** (UK 7, France 17, Italy 21), about 6% of the leads: Italy 10%, France 5%, UK 5%. The rest of the decided domains: 559 excluded (most often no inspectable stock 173, outside the antiques scope 89, parked domain 62, contemporary art 46, alias of an existing source 37, not a dealer website 35, new-goods mix 34) and 89 deferred (unreachable hosts, Cloudflare challenges, one compromised pair).
- **Certificate-transparency name leads are poor**: the domains are mostly parked, event, clearance or SEO pages. Three France chunks of that kind (84 leads) were deliberately not run after the two chunks of that kind that were run produced 1 dealer from 54 leads; they stay undecided and are not in any ledger.
- **Re-qualification:** colnaghi.com (Colnaghi, London) was re-read and stays excluded as `HUMAN_REMAINS_FOR_SALE` (1 of 225 items, a Dayak half-trophy skull; everything else qualifies), the same call as the earlier single-item cases; colnaghi.co.uk is an alias.
- **Second storefront:** antichitamarcelli.com (A.M. Marcelli, Gubbio) is the operator's own mirror of its live AnticoAntico catalogue (155 of 156 works are the same items), so it is excluded as an alias; the live source stays as it is.
- **Compromised sites:** aeqvitascoins.it and numismaticadibenedetto.it carry an injected card-skimmer payload and are deferred, not onboarded.
- **Audit of all 45 additions** (read-only re-measurement): **2 removed** later the same day, after the next round showed equal cases being decided the other way: thirdreich-militaria.com (new goods 7.6%, 12 of 158 reproductions; the line is about 5%, merchantandfound.com went at 8.1%) and artfrancais.com (one living artist is 16% of 50 current works, above the 10% line and the same share as anthonywooddgallery.com, which was excluded in the same round; 80% of its stock is pre-1970). The other 43 stay. Borderline keeps with their measured numbers: antiquariatovalligiano.it (47% pre-1970 on explicit wording, 59% with period-described pieces), vittorialibri.it (50.1% of 3,128 dated listings), antiquiteequestre.fr (new goods 5.0%), antiquariatocajola.com (about 59% pre-1970, new 5.2%), antiquitesfrederic.fr (58% pre-1970, new 5.3%), brocanteduchandonnet.fr (28% by stated date, 59% with "ancien" wording), brocantespirit.fr (38% explicit, 57% undated), brocantemajolie.com (46% explicit, 2% post-1970), brocante-antik.com (48% explicit, 61-75% with "ancien" wording), numismaticaestense.it (newest product 2025-06-25, so it crosses the 18-month line around 2026-12-25: re-check after that date). antichitaripetta.it could only be partly re-measured because its site answered with a bot challenge, which was not bypassed.
- **Lines applied:** new goods about 5% (a measured 6-8% is removed or excluded: thirdreich-militaria.com 7.6%, militariahub.com 12% own books, militariafrance.fr; peterbunting.com, a re-add under a new domain of a dealer the owner had removed at 6.1% own prints, was removed again); living artists 10% (16% is out).
- Verified live after the waves (before the two removals above): full read-back of every managed dealer for the three countries (rc 0; UK 1,313 / France 851 / Italy 512 listing sources equal the ledgers), the inventory assertions (6,464 sources scanned, nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-05)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the seventh wave | 1,306 | 834 | 491 |
| **Now** | **1,313** | **851** | **512** |
| Change since the start | +1,027 (4.6 times) | +391 (+85%) | +180 (+54%) |
| Added by the whole campaign / removed as out of policy | 1,063 / 36 | 482 / 91 | 208 / 28 |
| Excluded in the ledger / still deferred | 2,301 / 885 | 2,237 / 431 | 874 / 175 |

The 43 dealers of this wave that are still live are listed in `gfi-added-8.tsv` (UK 6, France 17, Italy 20); the table above is the verified state before the two removals (UK 1,312, Italy 511 after them).

### Distance to the ceiling
Capture-recapture on the round-20 frames (share of the qualifying dealers found that were already in the ledger at harvest time): **UK 89% (75 of 84, 95% interval 81-94%), France 86% (115 of 134, 79-91%), Italy 81% (59 of 73, 70-88%)**, against 72%, 76% and 71% on round 19. These frames are more independent of the earlier directory frames, so the figures weigh more than round 19's; they point to the lower part of the earlier ceiling ranges (implied totals about UK 1,470, France 990, Italy 630), but the intervals are wide, the independence assumption is false, and dealers that no web frame reaches are outside every estimate. The 84 unrun France leads are not counted, so France coverage is slightly overstated. The yield per chunk is now low (UK 5%, France 5%), so further rounds need new frame types; the UK harvest `hn-gb-16` was still writing when this section was written.

### Open items
- Deferred pools: UK 885, France 431, Italy 175, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); the removal guard refuses to remove those sources, so any future audit removal among them must be handled by the owner of the ingestion configuration (none was needed this wave).
- Re-check numismaticaestense.it after 2026-12-25 (stock activity) and colnaghi.com if the skull item disappears.
- Nothing is committed by this campaign.

## Ninth wave: round 22 and the consistency pass (2026-12-05)

### What was done
- **Round 22** (new frame types: OpenStreetMap by name, Wayback copies of fair and association member lists, certificate-transparency leftovers): 289 new leads, 17 dropped as dead hosts, the other 271 qualified in 10 chunks (UK 8, France 1, Italy 1). 270 domains decided: **16 added** (UK 6, France 4, Italy 6), 208 excluded, 46 deferred. Yield by frame: Wayback fair/association lists 10 of 56 leads (18%: Italian stamp and antiques-fair lists 5 of 24, UK LAPADA A-Z of 2013 3 of 23, French societies and fairs 2 of 9), certificate-transparency names 1 of 59, OpenStreetMap by name 2 of 152 (UK 0 of 121), so the OpenStreetMap pass was stopped; Italian OSM with websites is exhausted.
- **Audit of the 16:** 2 removed (peterbunting.com: the same dealer as countryoak.co.uk, which the owner had removed on 2026-11-28 at 6.1% own prints, re-added under another domain at 6.0%, so it was removed again; numiscollection.com: 21% new goods in the sampled in-stock pages, about 52% pre-1970). The other 14 stay. Borderline keeps: books.simsreed.com (68.6% of 757 dated items pre-1970; the operator's gallery of contemporary prints is not onboarded and the splash domain simsreed.com stays excluded; living-artist works about 12%), iocollezionista.com (49% of dated in-stock items pre-1970), adrian-cohen.co.uk (12 current items, newest product 18.8 months old, site active in 2026: re-check from January), filosathelia.com (newest edit 15 months old).
- **Consistency pass:** equal cases were decided differently across rounds, so the audit brief now states the lines (new goods about 5%, living artists 10% with a keep up to about 12.5%, pre-1970 counted with period-described pieces down to about 47% when the rest is undated). That removed thirdreich-militaria.com and artfrancais.com from the eighth wave's adds (see above).
- **Reconciliation:** filagenzia.it (onboarded) and filateliadesimoni.com (excluded earlier as a 37% pre-1970 stamp shop) are the same business and stock; counting along the shop's chronological listing to the 1970 boundary gives about 62% pre-1970 (Area Italiana 62.6%, Oltremare 73.8%) and about 4.6% new goods, so the earlier sample was wrong. The live source is filagenzia.it; the ledger row of filateliadesimoni.com stays EXCLUDED (it is an alias).
- Real dealers kept out by the rules: philatelic.co.uk (Mark Bloxham Stamps, about 42,000 stamps, about 85% pre-1970) is deferred because the site publishes no email, phone, form or imprint; antiquesoflondon.co.uk is deferred because its operator is dissolved; Yoxall Antiques, Jan Afford Ltd and antiquesandinteriorinnovations.com have not changed their catalogues for over 18 months.
- Verified live after the round: full read-back of every managed dealer for the three countries (rc 0; UK 1,317 / France 854 / Italy 517 listing sources equal the ledgers), the inventory assertions (6,596 sources scanned, nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-05)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the seventh wave | 1,306 | 834 | 491 |
| **Now** | **1,317** | **854** | **517** |
| Change since the start | +1,031 (4.6 times) | +394 (+86%) | +185 (+56%) |
| Added by the whole campaign / removed as out of policy | 1,069 / 38 | 486 / 92 | 214 / 29 |
| Excluded in the ledger / still deferred | 2,464 / 925 | 2,263 / 435 | 897 / 177 |

The 14 dealers of round 22 that are live now are listed in `gfi-added-9.tsv` (UK 5, France 3, Italy 6); `gfi-added-8.tsv` lists the 43 of the eighth wave that are still live.

### Open items
- Deferred pools: UK 925, France 435, Italy 177, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); the removal guard refuses to remove those sources, so a future audit removal among them must be handled by the owner of the ingestion configuration (none was needed in these rounds).
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Tenth wave: round 23 and the post-round audit (2026-12-05/06)

### What was done
- **Round 23** (Wayback copies of fair, association and member lists only; no OpenStreetMap or certificate-transparency frames): four harvesters wrote 190 new leads, 150 of them usable after the dedupe and foreign-country filter, and 7 qualifiers decided them (UK 3 chunks, France 2, Italy 2). **22 added** (UK 12, France 2, Italy 7, plus 1 UK second storefront by handoff), 104 excluded, 24 deferred, 4 leads routed to other countries (Switzerland, USA, France, UK). 22 of the 150 usable leads (15%) were added and 19 (13%) remain after the audit, in line with the 18% measured for these frames in round 22. Best frames: the PBFA member list (35 new leads), LAPADA profiles 2008-15 (21), the French SNA member index in Wayback 2013/2018 (21 kept), BRAFA exhibitor pages (20), the ANPF member list (16), Cinoa France (16), Mercanteinfiera archive pages (12). Zero yield: TEFAF, Biennale, Salon du Dessin, Parcours des Mondes, Fine Arts Paris, other fairs, IAPN, society pages, Yahoo county directories; BADA stays behind Cloudflare. The Wayback frames of the three countries are now spent apart from about 85 LAPADA profiles, about 150 retired-PBFA pages, the remaining Olympia and TEFAF 2016 pages (Wayback throttles them to about one page a minute).
- **Audit of the 21 qualifier adds:** 3 removed (all in Italy), 18 stay (UK 12, France 2, Italy 4): luigimosconi.it (6.2% of 649 available items are newly issued coins and stamps, over the 5.5% line), massimocaiafadesign.com (design shop at 49.0% pre-1970 by title; the rest is dated 1970 or later, so the 47% tolerance for undated remainders does not apply) and antichitaceciquinto.it (23 product pages, newest upload 2023-12-14, 23.7 months). The remaining 18 plus the handoff are live (19).
- **Borderline keeps (measured):** foxedandfound.com (full census of 158 available items: 53.8% pre-1970, 22.2% known modern, 24.1% undated, new goods 1.3%; the contact page shows only a newsletter form and the shop's Instagram account, which counts as a published social channel), collingeandclark.co.uk (60.7% pre-1970 of 260 sampled books, new goods 2.4% for imprints from 2010 on and 7.1% as an upper bound if every pre-owned imprint from 2000 on is counted; items created as recently as 2026-12-03), reelposter.com (63.2% pre-1970, re-releases 0.1%, 14.8% conservation-framed originals not counted as new goods), rarefilmposters.com (74.0% pre-1970, re-releases 3.1%), argyll-etkin.com (5,382 itemised shop products, 94.9% pre-1970; two own auction sales a year, so dealer-led), antikbarbooks.co.uk (79% of available items dated pre-1970; the auction site has no live catalogues), numistoria.com (about 15,700 itemised scripophily titles, 95% pre-1970; the former company ceased on 2025-12-31 and the site names Adam Jorand as successor, activity continues to November 2026).
- **Handoff:** antikbar.co.uk (4,681 vintage posters, 84% of the dated ones pre-1970, new goods about 0.3%, newest listing 2026-11-30) was excluded earlier under the old rule that rejected any dealer with an auction side activity; it is the second storefront of the Antikbar Books Party (same founder, address, phone and e-mail) and was onboarded under that Party, with its announced Mayfair gallery added as a second location. The ledger row is the last row for the domain; the earlier EXCLUDED row stays in the file as history.
- **Real dealers kept out by the rules:** manningfineart.co.uk (strong stock, but the named seller has been in liquidation since December 2022: deferred), sommacal.com (57% newly made "in stile" furniture), gammacollection.it and numifil.it (coin shops with about 10% and 19% Euro coins, new goods), Stanley Gibbons (catalogue far above the size limit).
- Verified live after the round: full read-back of every managed dealer for the three countries (rc 0; UK 1,330 / France 856 / Italy 521 listing sources equal the ledgers), the inventory assertions (6,675 sources scanned; one books-shop assertion cleared after the second location was added, then nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the ninth wave | 1,317 | 854 | 517 |
| **Now** | **1,330** | **856** | **521** |
| Change since the start | +1,044 (4.6 times) | +396 (+86%) | +189 (+57%) |
| Added by the whole campaign / removed as out of policy | 1,082 / 38 | 488 / 92 | 221 / 32 |
| Excluded in the ledger / still deferred | 2,516 / 946 | 2,286 / 436 | 928 / 179 |

The 19 dealers of round 23 that are live now are listed in `gfi-added-10.tsv` (UK 13, France 2, Italy 4).

### Open items
- Deferred pools: UK 946, France 436, Italy 179, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11); barnescuriosities.com (France lead, host does not resolve) is deferred to 2027-01-19.
- Leads for a later pool: caiafaarte.it (fine-arts storefront of the operator whose design shop was removed; to be judged on its own stock), stampsofgermany.com and stampsofaustria.com (sister sites of the excluded J Barefoot Ltd), scripofrance.com (queued in the US ledger by the other agent; the French operator of numistoria.com).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Eleventh wave: round 24 and the post-round audit (2026-12-06)

### What was done
- **Round 24** (the leftovers of the Wayback member and exhibitor frames plus the Cinoa UK list): two harvesters wrote 117 new leads, 88 of them usable after the dedupe and foreign-country filter (UK 58, France 29, Italy 1), and 4 qualifiers decided them (UK 2 chunks, France 1, Italy 1). **9 added** (UK 7, France 1, plus 1 UK second storefront by handoff), 65 excluded, 14 deferred, 2 leads routed to out-of-scope countries (Isle of Man, Belgium). 10% of the usable leads became a dealer (round 23: 15%, round 22: 6% overall); best frames by new leads were the retired PBFA pages (19), TEFAF 2016 (24), the old French Yahoo directory (26), LAPADA profiles (15) and Cinoa UK (14, with 147 more domains already known). Wayback started answering the UK harvester with "suspected abusive bot traffic" blocks (HTTP 429), so no further Wayback fetching was done; about 315 Olympia 1999-2002 pages, about 60 TEFAF 2011-15 pages and about 20 blocked pages remain unfetched.
- **Audit of the 8 qualifier adds plus the handoff:** 1 removed, 8 stay. i-m-l.com (French military insignia shop, borderline at the qualifier's estimate) was removed after 3,435 in-stock items were read and 653 hand-classified across all categories: only 16.4% are provably pre-1970 (17.9% weighted), 22.5% are known 1970 or later and 56.8% are undated generic badges, so the 47% tolerance for undated remainders does not apply; new goods were 4.3%, so the shop fails on the pre-1970 line rather than on new goods.
- **Borderline keeps (measured):** roberthall.pictures (792 works listed, 475 in stock: 88.6% pre-1970, living artists at most 4.6%; the qualifier's 11% counted the painter Christopher Hall, who died in 2016), turnerdonovan.com (a military-book dealer with about 3,374 listings: at least 82.5% pre-1970 in a 160-item random sample, web-form-only contact), stephenongpin.com (433 works, at least 85% pre-1970, living artists 4.8%), stampsofgermany.com (589 items, 99.5% of the dated ones pre-1970, no literature or albums, unlike the excluded jbarefoot.co.uk).
- **Handoff:** stampsofaustria.com (254 itemised stamps, all 233 dated ones between the 1830s and 1950s, no new goods) is a second own storefront of J Barefoot Ltd (company 1172758, the same company as the added stampsofgermany.com); it was onboarded under that Party and its York location. Its company page lists a different registered address from Companies House, which was not asserted.
- **Real dealers kept out by the rules:** caiafaarte.it (190 of 191 items newly painted "in the manner of" works from 1997-2021, so 99% new goods), maisonartefact.com (about 17% new goods), several shops with good antique stock but no edits since 2022-24.
- Verified live after the round: full read-back of every managed dealer for the three countries (rc 0; UK 1,338 / France 856 / Italy 521 listing sources equal the ledgers), the inventory assertions (6,740 sources scanned, nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the tenth wave | 1,330 | 856 | 521 |
| **Now** | **1,338** | **856** | **521** |
| Change since the start | +1,052 (4.7 times) | +396 (+86%) | +189 (+57%) |
| Added by the whole campaign / removed as out of policy | 1,090 / 38 | 489 / 93 | 221 / 32 |
| Excluded in the ledger / still deferred | 2,554 / 958 | 2,313 / 437 | 929 / 179 |

The 8 dealers of round 24 that are live now are listed in `gfi-added-11.tsv` (all UK); `gfi-added-10.tsv` lists the 19 of the tenth wave.

### Open items
- Yield is falling (round 22: 6%, round 23: 15% but from a fresh frame family, round 24: 10% from leftovers), and the remaining Wayback frames are rate-blocked. Next rounds need frames independent of fair/association member lists.
- Deferred pools: UK 958, France 437, Italy 179, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Twelfth wave: rounds 25 and 26, two frames independent of fair lists (2026-12-06)

### What was done
- **Round 25: outbound-link co-citation of the live dealers.** A polite crawler (one request at a time per host, no bot-challenge bypass) read the homepage and link pages of all 2,715 live dealers (UK 1,338, France 856, Italy 521; 4,338 pages) and extracted about 2,000 outbound domains after dropping social networks, marketplaces, platform vendors and public bodies; 1,628 were not known anywhere and 84 were cited by two or more live dealers (nearly all web designers, associations or museums). Homepage checks of 919 unknown domains produced 24 leads, 12 of them usable (UK 8, France 3, Italy 1). Co-citation among dealers is sparse: dealers rarely link to each other.
- **Round 26: client lists of the web vendors that build antiques-dealer sites** (footer credits found on live dealers: Seek Unique, creative.uk.net, Vistalid, Itseeze, Webstall, Futurestore, Antikium, Pagine Sì and others; about 40 vendors probed, 1,869 client domains extracted). Only 9 new leads (UK 8, France 1); about 175 dealer-like clients were already live, i.e. the vendor-built dealer sites are almost all covered. Blocked or unreachable vendors: Seek Unique, Sellingantiques Studio, Antiques Atlas websites, LoveAntiques websites, iNet iSITE, Bookcloud.
- **Qualification:** the 21 usable leads of both rounds were cut into 3 chunks (UK 12, France 3, Italy 1; 5 leads were already queued or known) and decided: **1 added** (huguesdebourbon.com, a rare-book, autograph and art dealer in Fondettes: 83.3% of 36 available pieces pre-1970, 86.1% counting an undated drawing, no new goods, no living-artist works, newest sitemap edit 2026-12-01; audit KEEP), 12 excluded, 3 deferred (bot walls or unreachable hosts), 1 foreign lead. Excluded: libreriabocca.com (Milan art-book shop, about 16% pre-1970, 62% of the other sampled items published since 2000), ianknightzulugallery.com (20.5% new goods), williamsandson.com (genuinely antique paintings, but every image upload dates from 2006-2010), cadre-tableau.com and culture-livre.fr (last posts 2020 and 2014; both belong to a network that already has a live Party), and brochure, repairer and new-goods sites.
- **Coverage reading:** the two frames that do not depend on fair, association or directory lists found 21 leads for 4,600 extracted domains and one dealer; together with the vendor-client overlap (about 175 already live against 9 new) this is the strongest sign so far that the UK, French and Italian ledgers are close to saturation for dealers that publish an online stock reachable without a bot wall. What remains are the deferred pools behind bot challenges and dealers with no online stock.
- Verified live after the rounds: full read-back of every managed dealer for the three countries (rc 0; UK 1,338 / France 857 / Italy 521 listing sources equal the ledgers), the inventory assertions (6,741 sources scanned, nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the eleventh wave | 1,338 | 856 | 521 |
| **Now** | **1,338** | **857** | **521** |
| Change since the start | +1,052 (4.7 times) | +397 (+86%) | +189 (+57%) |
| Added by the whole campaign / removed as out of policy | 1,090 / 38 | 490 / 93 | 221 / 32 |
| Excluded in the ledger / still deferred | 2,563 / 961 | 2,315 / 437 | 930 / 179 |

The dealer of round 26 that is live now is listed in `gfi-added-12.tsv`; `gfi-added-11.tsv` lists the 8 of the eleventh wave.

### Open items
- Further rounds need new frames; the leads from the two rounds above are spent. Candidates: re-checks of the deferred pools (UK 961, France 437, Italy 179, mostly bot walls that are not bypassed; from 2027-01-11), dealer links pages and association member pages found by the crawl (`frames-new` list), and the blocked web vendors if their portfolios become reachable.
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Thirteenth wave: round 27 and the post-round audit (2026-12-06)

### What was done
- **Round 27** (frames surfaced by the round-25 crawl, live pages only: UK trade associations and fair directories, French brocante and expert directories): two harvesters wrote 42 new leads, 41 usable (France 29, UK 11 including one of unknown country, Italy 1), decided by 3 qualifiers. **11 added** (UK 3, France 8), 29 excluded, 1 deferred, 2 leads routed to other countries (aerophilately.net is AEROPHIL in Connecticut, USA; aergallery.com is a UK lead). 27% of the usable leads were added (round 26: 6%), the best yield since round 23: the French brocante directory brocante-vide-grenier.com (antiquaire filter, pages 1-139: 151 new domains, 20 leads kept; about one lead per 25 profiles and falling, pages 140-303 still unread), the Guild of Master Craftsmen's repairer search (36 domains, 24 new, 6 kept), map-fair.com exhibitor lists (2 kept), the Philatelic Traders' Society (2), CNE/UFE expert lists (5), brocante-debarras.fr (2). Zero yield: Italy (exhausted for these frames), BHI and BAFRA (connection closed / 403: not bypassed), IFSDA/NAJ/IPDA member lists that load by script.
- **Audit of the 11:** 1 removed, 10 stay. galerienataf.com (Paris art dealer, 100% pre-1970, no living artists) was removed as NO_RECENT_STOCK_ACTIVITY: its newest evidence is an image dated 2025-06-18 (17.6 months old, 18 months on 2026-12-18), the site has no sitemap, news page or feed, and 52 artwork pages showed nothing newer.
- **Borderline keeps (measured over all current items):** auphildestemps.com (465 items: 54.6% pre-1970 or period-described, 59.8% with undated period-style furniture, explicitly 1970 or later 9.9%, new goods about 0), galerie-plaisance.com (249 pieces: 65.1% by executed date, not the 88% the qualifier took from the artists' lifespans; living artists 8.8%; new goods at most 0.8%), jgmilitaria.com (319 items, about 90% pre-1970, new goods about 1%), galeriedelabourse.com (10 current items, all pre-1970; all created in 2020 but edited to 2026-11-23), flamantique.com (43 restored antique stoves; its imprint names conflicting operators, so only the trading name is recorded; its Cloudflare wall was not bypassed and activity was dated from public image files: 27 of 104 images are from October-November 2026), generalstoreparis.com (vintage second-hand furniture, 33 priced items, added 2026-12-03), timerestorations.com (12 available antique clocks and barometers; newest stock images from August 2025, 15.5 months: re-check in February 2027).
- Verified live after the round: full read-back of every managed dealer for the three countries (rc 0; UK 1,341 / France 864 / Italy 521 listing sources equal the ledgers), the inventory assertions (6,751 sources scanned, nothing pending), indexes and known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the twelfth wave | 1,338 | 857 | 521 |
| **Now** | **1,341** | **864** | **521** |
| Change since the start | +1,055 (4.7 times) | +404 (+88%) | +189 (+57%) |
| Added by the whole campaign / removed as out of policy | 1,093 / 38 | 498 / 94 | 221 / 32 |
| Excluded in the ledger / still deferred | 2,570 / 961 | 2,337 / 438 | 931 / 179 |

The 10 dealers of round 27 that are live now are listed in `gfi-added-13.tsv` (UK 3, France 7).

### Open items
- brocante-vide-grenier.com pages 140-303 (French brocanteurs and antiquaires; low but non-zero yield) and the other French regional directories of that family.
- Deferred pools: UK 961, France 438, Italy 179, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Fourteenth wave: round 28, partial (2026-12-06)

### What was done
- **Round 28** (the two families that paid in round 27, live pages only): two harvesters wrote 18 new leads (France 14, UK 4: clock, furniture and door restorers from the Guild of Master Craftsmen searches); the French brocante directory brocante-vide-grenier.com was read through its sitemap profile pages (1,315 profiles, 159 new domains, 8 kept) because its robots.txt disallows the search listing, and hotfrog.fr, a new frame, gave 3 more. With the UK lead aergallery.com (routed from a French shard) the pool held 19 domains.
- **UK chunk (5 domains): 2 added, 3 excluded.** Added: arkirkclocks.com (a Brighton clockmaker; its sale page itemises 2 Victorian clocks, small catalogue, page edited 2026-11-27) and aergallery.com (AeR Gallery, London: about 8 current Islamic and Indian pieces, all before 1900; phone and web form published; operator AER Gallery Ltd, company 09022236, from Companies House). Excluded: englishperioddoors.co.uk (13.5% bespoke new doors), revivalfurniture.co.uk (antique furniture converted into new bathroom vanities), surreyberkshireclockrepairs.co.uk (newest upload 2018). Both adds were spot-checked by the orchestrator instead of a full audit (tiny catalogues): the clocks are genuine period pieces and both dealers publish contact details.
- **French chunk (14 domains): stopped part-way.** The qualifier agent was stopped by the harness ("stopped by user") after 8 domains were decided (all excluded); 6 domains remain undecided and the 8 decisions were not merged. It will be finished when the campaign is told to continue that chunk.
- Verified live: full read-back of the UK ledger (rc 0; 1,343 listing sources equal the ledger), inventory assertions (nothing pending; one transient API 404 on the first run, clean on retry), UK index and the known-domain snapshot regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the thirteenth wave | 1,341 | 864 | 521 |
| **Now** | **1,343** | **864** | **521** |
| Change since the start | +1,057 (4.7 times) | +404 (+88%) | +189 (+57%) |
| Added by the whole campaign / removed as out of policy | 1,095 / 38 | 498 / 94 | 221 / 32 |
| Excluded in the ledger / still deferred | 2,573 / 961 | 2,337 / 438 | 931 / 179 |

The 2 dealers of round 28 that are live now are listed in `gfi-added-14.tsv`.

### Open items
- Finish the French chunk of round 28 (6 undecided domains, 8 held decisions).
- Deferred pools: UK 961, France 438, Italy 179, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February), colnaghi.com if its skull item disappears.
- Nothing is committed by this campaign.

## Fifteenth wave: round 29, niche-query search (2026-12-06)

### What was done
- **A new frame, and a quota that came back.** The built-in web search answered again on 2026-12-06, so the search tool was used again, but only for product niches that no earlier query had touched (about 40 of them: model railways, taxidermy, quilts and samplers, early photography, golf, medical instruments, banknotes, enamel signs, sheet music, ethnographic art, arms and uniforms, wine antiques, typewriters, scales and others). Twelve query files of about 21 queries each were written (UK 4, France 4, Italy 4). The search quota (200 calls shared by all agents) ran out after about 200 queries, so 8 of the 12 files ended early (12 to 19 of their 20 or 21 queries) and the roughly 45 unrun queries stay unrun until the quota returns.
- **Harvest yield:** 583 domains seen, 297 new, 248 usable for the three countries (UK 93, France 90, Italy 65). Most of the new domains were hobby shops, fossil and mineral shops, new-goods retailers or post-1970 media shops, which is what the niche queries were expected to turn up, but they also reached antique dealers that the earlier directory and fair frames had not.
- **Qualification:** 11 chunks (UK 4, France 4, Italy 3). Added 31 dealers (UK 14, France 8, Italy 9). The other domains were excluded (mostly as outside the specialist scope or new-goods mix) or deferred because their hosts sit behind bot challenges or are down (nothing was bypassed).
- **Second storefront:** antique-japan.com (60 items in stock, antique Japanese swords fittings, pottery and lacquer) went live as a second listing source under the existing Sakura Matsuri Antiquariato Party. The site names no legal entity, so the link rests on the Sakura home page banner, the shared store manager and Italian law; confidence recorded as 0.96.
- **Audit of the 31 additions** (nine read-only audit agents re-measured stock on the live sites): 29 kept, 2 removed through the guarded removal flow: cigarettecards.com (UK; 8,108 of 8,120 listings read: reproductions 3.2% plus modern-publisher sets 3.6%, about 6.8% new goods against the 5.5% line) and christian-malbon.com (France; full census of 4,460 in-stock film posters: 45.0% pre-1970, the rest dated 1970-89 and therefore known-modern, the same case as the dealer removed earlier at 49.0%). Three borderline keeps were decided on the measured numbers: lepalaisdesbricoles.com (41% explicit pre-1970 in the item titles, 55% undated, about 4% modern), collezionesansoni.com (42.6% explicit, 20.6% known-modern, 37% undated) and viaggitribalistore.com (new or contemporary goods 5.4%). They should be re-checked if their stock changes.
- Verified live: full read-back of all three ledgers (rc 0; 1,356 UK, 871 French and 531 Italian listing sources equal the ledgers), known-domain snapshot and country indexes regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the thirteenth wave | 1,341 | 864 | 521 |
| **Now** | **1,356** | **871** | **531** |
| Change since the start | +1,070 (4.7 times) | +411 (+89%) | +199 (+60%) |
| Added by the whole campaign / removed as out of policy | 1,109 / 39 | 506 / 95 | 231 / 32 |
| Excluded in the ledger / still deferred | 2,638 / 968 | 2,398 / 455 | 979 / 186 |

The 30 dealers of round 29 that are live now are listed in `gfi-added-15.tsv`.

### Coverage reading (capture-recapture on the round-29 sample)
The niche-query results are an independent sample (the queries were chosen by product niche, not from any directory or fair list used before). Among the genuine dealers they surfaced, the share that was already live in the ledgers before the round was:

| | UK | France | Italy |
| --- | --- | --- | --- |
| Already live (known ADDED) | 39 | 35 | 37 |
| New and live after qualification and audit | 13 | 7 | 9 |
| Share already covered (95% interval) | 75% (62-85%) | 83% (69-92%) | 80% (67-89%) |

The sample is biased towards niches that no earlier query had touched, so the real coverage of the mainstream trade is probably higher than these shares. It also cannot see dealers that have no searchable online stock or that sit behind bot walls (those stay in the deferred pools). The reading supports the earlier finding that the ledgers are close to saturated for dealers with a reachable online stock, with niche trades being the main remaining gap.

### Open items
- French chunk of round 28: 6 undecided domains and 8 held exclusion decisions; its qualifier agent was stopped by the harness ("stopped by user") and it stays held until the owner says to continue.
- The unrun query tails of round 29 (about 45 queries) and a second search pass with further niche families are the next harvest frame once the search quota returns.
- Deferred pools: UK 968, France 455, Italy 186, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Re-check numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February).
- Nothing is committed by this campaign.

## Sixteenth wave: rounds 30 and 31, more niche-query search and the held French chunk (2026-12-06)

### What was done
- **Held French chunk of round 28 finished** after the owner said to continue: 14 domains decided, 4 added, 10 excluded (8 decided earlier, 2 now).
- **More niche-query search.** The search quota behaves as a rolling allowance of about 100 calls per hour (agents are refused once it is spent), so the work was paced in waves. About 190 further queries ran: the 42 unrun queries of round 29, then a new set of niche families (Islamic art, tobacco and pipes, church antiques, rugs, manuscripts and autographs, stoves, tapestries, barometers, games, globes, ship models, watches, cutlery, folk art, ivory, African art, mirrors, lighting, glass, fireplaces). Two pools came out of it: round 30 with 113 usable leads (UK 41, France 42, Italy 28 after hand-added leftovers) and round 31 with 59 (UK 31, France 15, Italy 13).
- **Qualification:** round 30 added 10 dealers (UK 5, France 4, Italy 1), round 31 added 6 (UK 5, France 1, Italy 0). The rest were excluded (new goods retailers, rug shops, post-1970 stock, contemporary art, mirrors of listed dealers, marketplaces) or deferred because their hosts sit behind bot challenges or are down (nothing was bypassed).
- **Audit of the 20 additions of these rounds** (read-only agents re-measured the live sites): 19 kept, 1 removed through the guarded removal flow: lagalerievintage.com (France; census of all 420 product titles: 31% carry pre-1970 markers, 2% are marked 1970s or 1980s, 67% are undated mass tableware and unmarked furniture; the qualifier's "72% of 165 period-marked" is about 28% of all items, so the explicit share is 11 to 16 points under the 47% floor). Borderline keeps decided on the measured numbers: collectoravenue.it (45.6% pre-1970, 25.5% dated 1970 or later, 28.9% undated; the newest additions skew 1970s, so it should be re-checked), jsccollectables.com (52% pre-1970 on 63 orderable items), vintagerusticfurniture.co.uk (56% of 16 current items; the audit agent proposed removal, kept because it clears the 50% line, re-check in about two months), philatelie-pilatte-stamps.com (62% in a 75-item sample, interval 51 to 73%), effetretro.com (country not re-verified because the shop pages challenged the audit) and objetmarcant.com (nine of its 17 items are genuine 1947 to 1968 vehicles).
- Verified live: full read-back of all three ledgers (rc 0; 1,366 UK, 879 French and 532 Italian listing sources equal the ledgers), inventory assertions (nothing pending, no failures), known-domain snapshot and country indexes regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the fifteenth wave | 1,356 | 871 | 531 |
| **Now** | **1,366** | **879** | **532** |
| Change since the start | +1,080 (4.8 times) | +419 (+91%) | +200 (+60%) |
| Added by the whole campaign / removed as out of policy | 1,119 / 39 | 515 / 96 | 232 / 32 |
| Excluded in the ledger / still deferred | 2,678 / 982 | 2,445 / 466 | 1,013 / 190 |

The 19 dealers of these rounds that are live now are listed in `gfi-added-16.tsv`.

### How close to the ceiling (orchestrator's reading)
The two pools turned about 10% of the usable leads into live dealers, the same rate as round 29, but the pools themselves are shrinking (248, 113, 59 usable leads) because each niche family finds mostly dealers that are already listed: of the genuine dealers that the niche queries surfaced in round 29, 75% (UK), 83% (France) and 80% (Italy) were already live. Rounds 30 and 31 together added 19 net dealers across the three countries against 30 in round 29 alone. The remaining unlisted dealers are mostly in trades that few antique dealers share (cheap online shops, new-goods hybrids), behind bot walls, or without searchable online stock.

### Open items
- Further search frames need new niche families or another independent source; the search allowance (about 100 calls per hour) is the pacing limit.
- Re-checks: tapisancienbuter.com (France, genuine rug dealer, newest upload March 2025, check for fresh stock), vintagerusticfurniture.co.uk and collectoravenue.it (about two months), numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February), colnaghi.com if its skull item disappears.
- Deferred pools: UK 982, France 466, Italy 190, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Nothing is committed by this campaign.

## Seventeenth wave: rounds 33 to 35, a geographic search frame (2026-12-06)

### What was done
- **Geographic search frame.** Every earlier frame was by trade or niche, so this one asked by place: 151 queries ("antiques dealer <town> online shop about us contact company number VAT" for 30 UK towns, "antiquaire brocanteur <préfecture> boutique en ligne mentions légales SIRET" for 58 French préfectures, "antiquario <provincia> negozio online note legali P.IVA" for 63 Italian provinces), all towns and provinces that no earlier query had used. All 151 ran; four calls were refused by the hourly search allowance and rerun later, nothing was worked around. Three pools came out of it: 44, 27 and 37 usable leads (108 in total), of which 106 were qualified (one UK lead was already queued as a Jersey business, one failed DNS).
- **Qualification of the 106 leads:** 9 added (UK 4, France 2, Italy 3), 83 excluded, 13 deferred, 1 passed on as a US business (bradfordsantiques.com, Naples, Florida). The yield differs by country: UK 4 of 27 leads and Italy 3 of 18, but France only 2 of 61, because the French town searches mostly return buyer, clearance (débarras) and estimation brochures on site-builder or SEO template domains, with no itemised stock (19 of the 27 domains of the last French chunk).
- **Audit of the 9 additions** (three read-only agents re-measured the live sites): all 9 kept, none removed. Borderline keeps decided on the measured numbers: selwoodsantiques.wixsite.com (7 of 13 items explicitly Victorian or Georgian, one reproduction bookcase of unstated age would be 7.7% if counted as new), vintagevictoriaantiques.com (8 of 16 items dated pre-1970 = 50.0%, 56% with a Midwinter Riviera dish of a known 1950s design, 12.5% dated 1980s or 1990s), labottegadeiricordi.store (47.5% period-described of 99 items, about 10% known-modern, 1% new, the rest undated), antiquedealer.co.uk (only 4 items, 2 of them dated pre-1970), ebeniste-tapissier-arras.fr (a restorer first, but with a 150 m2 antiques shop and an itemised shop of 10 items, 80% period) and angegardiendupasse.com (76 of 178 product pages hit a bot challenge that was not bypassed, so the 55.6% period-described share is a floor from the URL slugs).
- Verified live: full read-back of all three ledgers (rc 0; 1,370 UK, 881 French and 535 Italian listing sources equal the ledgers), inventory assertions (nothing pending, no failures), known-domain snapshot and country indexes regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the sixteenth wave | 1,366 | 879 | 532 |
| **Now** | **1,370** | **881** | **535** |
| Change since the start | +1,084 (4.8 times) | +421 (+92%) | +203 (+61%) |
| Added by the whole campaign / removed as out of policy | 1,123 / 39 | 517 / 96 | 235 / 32 |
| Excluded in the ledger / still deferred | 2,696 / 986 | 2,496 / 474 | 1,027 / 191 |

The 9 dealers of these rounds that are live now are listed in `gfi-added-17.tsv`.

### How close to the ceiling (orchestrator's reading)
The three rounds netted 9 dealers against 19 in rounds 30 and 31 and 30 in round 29, and the 106 leads are fewer than the 248, 113 and 59 of the earlier pools. About two thirds of the domains the geographic queries returned (239 of 362 sightings, including excluded and deferred ones) were already in the ledgers. The UK part still pays (4 adds from 30 queries, about the rate of the niche rounds), the French and Italian parts do not (2 and 3 adds from 88 and 63 queries). The French frame in particular is spent: its leads are SEO and clearance sites, not dealers.

### Open items
- One further UK town wave is planned; the French and Italian frames are not repeated. The stop rule: stop when that wave nets fewer than 5 dealers and no new frame remains, then do the time-gated re-checks and report.
- Re-checks: selwoodsantiques.wixsite.com, labottegadeiricordi.store, antiquedealer.co.uk, vintagevictoriaantiques.com, vintagerusticfurniture.co.uk and collectoravenue.it (about two months), anntiquity.com (excluded on the 8 products visible on its home page, since every shop URL answered 429 or 503), tapisancienbuter.com (France, newest upload March 2025), numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February), colnaghi.com if its skull item disappears.
- Deferred pools: UK 986, France 474, Italy 191, mostly unreachable hosts (bot walls are not bypassed; re-checks from 2027-01-11).
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Nothing is committed by this campaign.

## Eighteenth wave: round 36, a UK town frame, and the stop decision (2026-12-06)

### What was done
- **UK town frame.** The geographic frame of the seventeenth wave paid for the UK but not for France and Italy, so one more UK wave used 60 English and Welsh towns that no earlier query had used ("antiques dealer <town> England UK online shop about us contact company number VAT", with "England UK" to keep US and Australian namesake towns out). All 60 queries ran (three files were cut short by the hourly search allowance and finished later; nothing was worked around). They returned 106 result lines, 34 of them new domains; two pools of 19 and 14 usable leads came out of it, 32 of which were qualified (one more failed DNS).
- **Qualification of the 32 leads:** 4 added (hepplewhites.co.uk, pooleandsons.co.uk, robinwheatleyantiques.co.uk, mollydogantiques.co.uk), 21 excluded, 6 deferred (bot challenges or unreachable hosts, nothing bypassed), 1 passed on as a US business (retrowarehouse.net, Massachusetts). The excluded include tryonantiques.com, a real dealer with about 56% pre-1970 stock whose new goods run 6.0% to 11.2% of 116 current items depending on counting, over the 5.5% line, and angelareed.co.uk (3,000 new retail products). About half of the leads were antiques centres, auction houses, brochure sites or new-goods retailers.
- **Audit of the 4 additions** (a read-only agent re-measured the live sites): 3 kept (hepplewhites.co.uk 79.3% pre-1970 of 227 items, newest product 2025-11-14; pooleandsons.co.uk about 97% of 573 priced items; robinwheatleyantiques.co.uk 97 items all 15th to 19th century), 1 removed through the guarded removal flow: mollydogantiques.co.uk (the newest 250 of 316 items: 45 explicit reproductions = 18.0%, 47 with two "style" copies, 5.6% known-modern, firm pre-1970 only 48.8%; reproductions count as new goods even when sold used, so both the 5.5% new-goods line and the 50% line fail).
- Verified live: full read-back of the UK ledger (rc 0; 1,373 UK listing sources equal the ledger; France 881 and Italy 535 unchanged since the previous full read-back), inventory assertions (nothing pending, no failures), known-domain snapshot and UK index regenerated.

### Progress (listing sources in the country ledgers, live and verified on 2026-12-06)
| | UK | France | Italy |
| --- | --- | --- | --- |
| Start of the campaign (2026-11-26) | 286 | 460 | 332 |
| After the seventeenth wave | 1,370 | 881 | 535 |
| **Now** | **1,373** | **881** | **535** |
| Change since the start | +1,087 (4.8 times) | +421 (+92%) | +203 (+61%) |
| Added by the whole campaign / removed as out of policy | 1,127 / 40 | 517 / 96 | 235 / 32 |
| Excluded in the ledger / still deferred | 2,718 / 992 | 2,496 / 474 | 1,027 / 191 |

The 3 dealers of this round that are live now are listed in `gfi-added-18.tsv`.

### Stop decision (orchestrator, under the owner's order of 2026-12-06 to keep running until I judge the countries done)
Net additions per frame fell from 30 (round 29, niche queries) to 19 (rounds 30 and 31) to 9 (rounds 33 to 35, towns, préfectures and provinces) to 3 (round 36, UK towns: 4 added, 1 removed after audit). About two thirds of the domains each recent frame returned were already in the ledgers, and the new ones were mostly brochures, centres, auction houses or new-goods shops. The UK town frame is not used up by name (about 85 candidate towns were left), but at about 3 dealers per 60 queries after audit it no longer justifies the cost, the French and Italian frames are spent, and every earlier frame (directories, fair and association lists, co-citation, vendor client lists, certificate transparency, OpenStreetMap, niche queries) was exhausted or measured below the same threshold. Active discovery therefore stops here. What remains is time-gated:
- Re-checks: numismaticaestense.it (after 2026-12-25), adrian-cohen.co.uk and filosathelia.com (January), timerestorations.com (February), selwoodsantiques.wixsite.com, labottegadeiricordi.store, antiquedealer.co.uk, vintagevictoriaantiques.com, vintagerusticfurniture.co.uk and collectoravenue.it (about two months), anntiquity.com (excluded on 8 visible products because its shop answered 429 or 503), tapisancienbuter.com (France, newest upload March 2025), colnaghi.com if its skull item disappears.
- Deferred pools: UK 992, France 474, Italy 191, mostly unreachable hosts and bot walls (not bypassed): re-check from 2027-01-11, the one remaining source of new dealers.

### Open items
- Ingestion is configured on 76 UK and 814 French listing sources by someone else (none in Italy); none was touched.
- Nothing is committed by this campaign.

### Ceiling reading after the stop (capture-recapture on the last six search frames, 2026-12-06)
Share of the genuine dealers that the search frames of rounds 31 to 36 surfaced that were already live when they were found (known live / known live + newly added; 95% Wilson interval): **UK 87% (80 of 92, 79-92%), France 91% (52 of 57, 81-96%), Italy 94% (63 of 67, 86-98%)**. Dividing the live counts by these shares gives implied totals of about **UK 1,580 (1,490-1,740), France 970 (920-1,090), Italy 570 (545-620)**, so roughly 200, 90 and 35 reachable dealers are still unlisted (about 300 in all, plausibly 170-650). The frames are all search-based and therefore not independent of each other, so the shares are optimistic; dealers that no search surfaces (platform-only sellers, sites without indexed stock) are outside every estimate, as the 45% UK reading of round 18 showed. The deferred pools (UK 992, France 474, Italy 191) are separate: the earlier re-check recovered 3-12% of a deferred pool, which would be about 30-100 UK, 15-55 French and 5-25 Italian dealers from 2027-01-11 if that rate holds.
