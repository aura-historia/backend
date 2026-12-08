# Spain / Netherlands / Belgium discovery campaign (2026-12-06 .. 2026-12-07)

Owner order of 2026-12-06: "Good. Stop these and go all into Spain, Netherlands and Belgium." GB, FR and IT were closed, DACH was finished, the US belongs to another agent. Third Reich militaria is allowed.
Owner order of 2026-12-07: a source with WEB_CRAWL that falls under a removal policy may be removed entirely (listing source and everything related, in Postgres, OpenSearch and the crawler database); borderline cases and removals are decided by the orchestrator.
Ledgers: `countries/ES`, `countries/NL`, `countries/BE` (`BE/hosted/antiqves-prove/dealers.jsonl` also carries uncommitted changes). Orchestrator workspace (not in the repo, lost on reboot): `/tmp/aura-dealer-discovery/ENB-par/`.
**Nothing is committed.** The working tree holds the ledger changes, the three `verification` files and this folder; you commit.

## What was done
1. **Audit of the existing live dealers** against the current policy (read-only audit agents), then guarded removal of the out-of-policy cases.
2. **Re-qualification of the deferred rows** of the old ledgers (`rc-*` chunks).
3. **New discovery** in successive frames, each qualified by agents under one brief (Policy J below): fresh product-led searches, niche-first searches, link mining (militaria links pages, crosslinks from the added dealers' own sites, a dealer directory), and OpenStreetMap shop tags (`website` tag only, ODbL).
4. **Removal of the WEB_CRAWL sources that the audits had judged out of policy** (owner order of 2026-12-07, section "Executed" below): 65 sources.
5. **Final stretch (owner order 'continue until near the ceiling'):** script-only re-fetch of the deferred rows, targeted re-qualification of the deferred sites that really changed, and an independent precision audit of a random sample of the new dealers (section below).
6. **Round end:** `inventory.py` dry run (nothing pending, 0 failures), `verify.py` full run per country after the last change (ES 207, NL 445, BE 181 managed dealers, all verified, exit code 0), `api.py index`, snapshot refresh. Paid data spend: USD 1.12 (unchanged; OSM, robots.txt and the fetcher are free).

## Result
| | Spain | Netherlands | Belgium |
| --- | --- | --- | --- |
| ADDED in the committed ledgers (HEAD) | 317 | 477 | 173 |
| Removed from ADDED (`enb-removed-1.tsv`) | 207 | 172 | 67 |
| New dealers ADDED and still live (`enb-added-1.tsv`) | 97 | 140 | 75 |
| **ADDED now (live, verified)** | **207** | **445** | **181** |
| EXCLUDED | 1,027 | 934 | 583 |
| DEFERRED | 150 | 173 | 158 |

Totals: 312 new dealers still live (833 added in total), 446 dealers moved out of ADDED. The orchestrator's removal journal counts 449 source removals (it also counts dealers added and removed again inside this campaign); the difference of 3 was not reconciled.
Top exclusion reasons: ES contemporary art 260, out of specialist scope 246, new goods 170, no inspectable stock 156; NL out of scope 327, no inspectable stock 202, new goods 151; BE no inspectable stock 181, contemporary art 120, out of scope 116.

## Policy J (rulings applied; decided by the orchestrator, no owner question asked)
- A published contact channel is required; address, shipping and operator strictness is best effort (operator = trading name when the site names none).
- No contemporary art (living artists up to 10%, kept up to 12.5%); firearms fine; philately and numismatics qualify by share; PDF-only catalogue = no inspectable stock; human remains excluded.
- New goods at most about 5.5%; pre-1970 share above 50% (period-described pieces count); newest stock at most about 18 months (by published date, not sitemap lastmod).
- A small catalogue is not a reason to exclude. Auction-like groups are excluded whole; marketplace-only stock is out (an own domain with an own catalogue qualifies); photo-only galleries without itemised data are out; a dealer the owner removed is not re-added under another domain.
- An unreadable live site is kept as `UNVERIFIED_HOST_DOWN`, never removed; evidence comes only from the live site (no archive.org or cached copies).
- New in this campaign: **classic/antique vehicle and tractor-parts trade is out of scope** (`OUTSIDE_SPECIALIST_ANTIQUES_SCOPE`).

## Yield by frame (qualifier chunks of about 14 leads)
Link mining of militaria link pages was the best frame (for example NL 7 of 8 in one chunk). Niche-first search was decent for NL (about 9 ADDED from 68 leads); the last search round was poor (3 ADDED from 120 queries, Belgium found no new lead). Crosslinks from added dealers: 10 ADDED from 9 chunks, then 13 further leads that were all non-dealers. The antiekwinkel-info directory gave 2 ADDED from 3 chunks.
**OpenStreetMap (last frame):** 242 website domains (NL 147, ES 44, BE 51; 3 of the Overpass queries failed after retries), 139 new, 134 after robots.txt, 111 leads qualified in 9 chunks: **6 ADDED** (ES 1, NL 4, BE 1), about 2 per 3 chunks. **Stop rule met** (several rounds under about 5 ADDED per 3 chunks, no untried frame): discovery for ES/NL/BE is judged done.

## Ceiling and stop decision (owner order: continue until near the ceiling, stop when the gain no longer justifies the cost)
- **Estimate:** about 1,000 eligible listing sources for ES+NL+BE under Policy J (range 950-1,150; ES about 235, NL about 530, BE about 250, BE least certain). We hold 833, roughly 83%. Method: capture-recapture of each independent frame against the ledger at the time (share of qualifying dealers it found that we already had): first broad harvest 63%, search round 3 89%, round 4 85%, round 5 96%, OpenStreetMap (never used before) 83% (29 of 35). Plus roughly 40-60 eligible dealers expected inside the deferred pool, which the ratio does not see. The estimate is biased low: dealers easy to find appear in every frame, and every frame is web-based.
- **Yield by frame at the end:** OpenStreetMap 0.7 ADDED per chunk, deferred re-fetch and re-check 0.6 per chunk (5 ADDED in 8 chunks), last search round 0.2 per chunk. A chunk is about 14 leads and about 200k agent tokens, so the remaining frames cost roughly 300k tokens or more per new dealer. I set the stop line at about 1 ADDED per chunk and every frame is below it: **discovery stopped**.
- **Tried and dropped:** certificate-transparency hostname search (crt.sh robots.txt disallows all crawlers; one request was sent in the same command as the robots check, it returned HTTP 502 and no data was kept) and Wikidata SPARQL (robots disallows `/sparql`).
- **Deferred re-fetch:** 421 robots-allowed deferred domains were re-fetched by script: 134 DNS dead, 84 error, 82 timeout, 50 TLS, 71 readable (mostly parked pages that answer HTTP 200). The qualifiers that re-checked them found 5 new dealers (vertuoshop.com, antiguedadeslolaortega.com, oude-antiekeklokken.nl, laurensschulman.nl, edgedmilitaria.com; the last one was a Belgian dealer wrongly parked in the NL ledger) and excluded the rest (for example cnock.be, an auction house).
- **Precision of the new additions:** random sample of 48 of the 309 then-new dealers (ES 15, NL 22, BE 11), each re-measured from the live site by an independent read-only agent: **46 KEEP, 2 REMOVE (95.8%)**. Removed: cartahistorica.com (newest product 2022-03, 57 months) and de-gouden-eeuw-juwelier.nl (new goods 10.2% on 383 current items). Expect roughly 10-15 more false positives among the other 260; auditing them all would cost about 7M tokens, below my stop line, so it was not done. If you want it anyway, the sample tooling is in `tools/` and the audit brief is `AUDIT.md` in the workspace.

## Executed under the owner order of 2026-12-07 (WEB_CRAWL sources removed)
65 sources whose audits found them out of policy but whose ingestion had been configured by someone else were removed entirely, each only after its measured evidence was re-read (`reports/removal-allowlist.tsv` in the workspace). Sequence per source: ingestion switched off, all product listings and raw streams deleted from Postgres (the archive of the deleted rows was then shredded), the search documents replaced by the application's own tombstones (never physically deleted, per the durable-worker runbook; 0 live documents left), the listing source deleted through the admin API, then orphan Party, locations, shipping profiles and geo resolutions erased, finally the crawler database rows.
Totals: **180,006 listings, 180,603 raw streams, 216,724 search tombstones, 65 listing sources, 65 Parties, 71 locations, 55 shipping profiles, 71 geo resolutions, 64 crawler sources (303,746 crawler URLs, 33,983 frontier rows)**.
- Wrong stock mix (new goods above the line): amarcord-store.com, artdecoonline.nl, bajoelvolcan.es, blijftmooi.nl, bonbrocante.nl, cobybrocante.nl, de-opkamer.nl, filateliafilgest.com, hetoldewoonhuus.nl, insulindedenhaag.nl, jalabala.nl, laclandestina.es, old-basics.nl, romueblemueblesrusticos.com, smeerling-antiek.nl, tweedehandsklokken.nl, valenciavintage.es, vintagepoint.nl, winkelbijdetijd.nl.
- Pre-1970 share below the line, general second-hand books and mid-century design (measured shares in the ledger rows): abacolibrosusados.es, abc-sjaanuitdejordaan.nl, alphavetus.com, antiquariaat-artemis.nl, antiquariaatessef.nl, cafeconpalabras.es, comprolibros.es, eertijds.nl, elasilodellibro.com, home.desvandellibro.es, isis-books.nl (32.7%), joyeriagracia.com, joyerialermitage.com, juweelwinkel.nl, kavkalibros.com, kok.nvva.nl (full census, 43.6%), libreriacompraventa.com (38-45%), libreriamaldonado.com, libreriamamut.com, libreriaoeste.com, libreriaparamo.com, libreriavenyempieza.com, librosdelreinosecreto.es, librosoblomov.es, maartensvintagemeubels.nl, maruxairas.gal, mijntweedehandsboek.nl, munduslibri.com (28%), nextdoorvintage.nl, odd-stuff.nl, okervintage.com, oldin-vintage.com, rivendellibros.com, studiogalli.nl, throwback-hifi.nl, tobeiradeoza.gal, traperiadeklaus.es, velintonialibros.com, vintagetroep.nl.
- Contemporary art or living artists: elpianilloantiguedades.com, lloretart.com, vanpruissen.art (24% living artists, above the line although the rest is Japanese antiques).
- No recent stock or no itemised stock: antiekendecoratie.nl (newest item 2025-02-05, 22.1 months), detweelindenantiques.com (stock from 2018), hovinghantiquariaat.nl (one product).
- Vehicle trade: venemaantiques.nl (now a classic-car dealer).
Parties still referenced by another source were kept (kunstkabinet.org because of its Marktplaats hosted source `ls_01m6ejvg67eyqtxdzwws2n1d24`, antiek-zilver.nl, vintageperzen.nl). Sources with ingestion configured by someone else that stay live are qualified dealers (ES 8, NL 63; see `ingestionMethods` in `verification*.json`).

## Decisions I took on the earlier holds (no owner action needed)
- **Removed:** kok.nvva.nl (full census of 52,882 items: 43.6% pre-1970, at most 47.7% even if every undated item counted; consistent with the other antiquarian bookshops) and antiekendecoratie.nl (newest item 22.1 months old; consistent with lacledestempsbrocante.com).
- **Kept, to re-check:** seboboeken.nl and deparelrotterdam.nl (shop behind a password or "opening soon" page; re-audit after 2026-12-20), santenkraamwoerden.nl (live site behind a Cloudflare challenge, the earlier 56% new-goods claim rested on an archive.org copy and is not usable; stays `UNVERIFIED`).
- **Kept:** apolloartantiques.nl (content qualifies; it is a French SAS and sits in the NL ledger only because of its .nl domain; the platform covers France).
- forumrarebooks.com stays DEFERRED (`SECOND_STOREFRONT_DISTINCT_LEGAL_ENTITY`, blocked by the shared-phone guard; shard fr-nl-1 not merged). fjm44.com (Finnish greeting, Dutch phone and IBAN) is filed under NL.

## Flags for your information
**1. Removals worth a second look:** cartahistorica.com and de-gouden-eeuw-juwelier.nl (both borderline keeps of mine that the sample audit overturned), aronson.com (a genuine antiques dealer, removed on the new-goods line); frankvannuus.nl, tijdloos-vintage.nl and 180gradendesign.nl (my overrides of audit KEEP verdicts); lacledestempsbrocante.com (newest stock about 22 months); antiekeprenten.nl and rafasan.es (earlier removals).

**2. Borderline keeps (recorded in the ledgers, flagged because they sit near a line):**
lampatr.com (44-52% pre-1970), debontebok.nl (8,431 used books, sampled 52% pre-1970, no item dates so recency inferred), debeekkant.be (58.6%), wolfganghistorica.com (50.7%), 050design.nl (about 51%), hasenbosmilitaria.nl (58% by collection), tribalart.be, intendance.store, mobleantic.com, antiroest-vintagedesign.nl, juweliersengers-dordrecht.nl, royalcrown.nl, classixx.store (10.5% living-artist works), kunsthandelmartins.nl (7-11% living artists), militariacollectie.nl (no KvK or address, private collection), baakmanantiques.com (Marktplaats importer), peree-munten.nl (invalid VIES VAT number not persisted), artfecit.com (placeholder NIF), cc1944.com (placeholder phone omitted), LDO / General Assault Militaria (adjacent phones, two Parties).
vertuoshop.com (51.7% counting mid-century-described pieces, 37.9% on explicit dates only; 29 items), monkeystyle.nl (52% strict, 58-70/96 counting 1960s-70s lots; imprint pages blocked, home country inferred), galeriepignolet.com (59.9% pre-1970, 6-9% living artists), dehoenderik.nl (5.3-7.0% replicas), laurensschulman.nl (61% estimated, worst case 52%), equipoart.com (6 items, newest 18.3 months, category pages photo-only; will age out next month, re-check then), antiek.be and oerantiek.nl (titles/captions and photos only, share not measurable), af-fineart.com and chastelainandbutes.com (Cloudflare challenge, nothing measured, kept as UNVERIFIED).

**3. Exclusions worth a look:** myhappydays.nl (87.5% pre-1970 but 19.7 months), vendomejoyeria.com (90.9% but about 21 months), zaansantiek.nl (newest 2025-01-04), vieillefrance.nl (5.2-7.9% own atelier), ulysseartdeco.com (9.2% own atelier), camerabookshop.com (near miss), gjaltkemp-scheepsantiek.nl (private collector), yesterdays.nl and pietverschelde.com (vehicle-trade ruling), worldwar2militairy.nl (8.8% replicas), amsmilitaria.com (7.2% new-made), cozy-and-more.com (about 10-13% new goods), dejavubelgium.be (9.7%).

**4. Re-check later (all are in the ledgers with a review date):**
- `UNVERIFIED_HOST_DOWN`: 27 Belgian hosts on 188.64.74.x; Cloudflare-challenged hosts (dutchmilitaria.com, grabados-antiguos.com, art-africain-premier.com, vervlogenjaren.nl, vintagewallpapers.be and others; challenges are never bypassed); ladycantbis.be and antiekdeasbroeckhoeve.be time out. vintageway.nl: re-check after 2026-12-31.
- DEFERRED review dates: mostly 2027-01-20/21, 2027-02-04/05 and 2027-03-06/07 (150 / 173 / 158 deferred rows for ES / NL / BE, most of them `PRIMARY_SITE_UNAVAILABLE` or `PRIMARY_DNS_UNAVAILABLE`).

**5. Fetch practice:** a few qualifier agents retried with an ordinary browser User-Agent after a 502 or a timeout, and one audit agent read af-fineart.com through a different fetch tool after curl got a 403 challenge. No challenge page was clicked through or solved, but both are gray areas; I did not use the af-fineart evidence (it stays UNVERIFIED). Challenged hosts were otherwise deferred.

## Files here
- `enb-added-1.tsv`: the 312 new ADDED dealers (country, domain, name, listing source id, shard).
- `enb-removed-1.tsv`: the 446 dealers that left ADDED versus HEAD (country, domain, name, status now, reason code, run).
