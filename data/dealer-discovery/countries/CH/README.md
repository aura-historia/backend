# Switzerland dealer discovery

Owner: Switzerland (CH), continuous discovery started 2026-11-03. Research and API onboarding are authorized until stopped. Write only this directory and its managed identities.

Country assignment uses verified business home country. CH is Switzerland’s ISO 3166-1 alpha-2 code. All other ledgers, including nested hosted ledgers, are read for duplicates. Earlier Swiss records in Germany’s ledger remain owned there.

Evidence and API checkpoints: `dealers.jsonl`; queued leads, exclusions and dated follow-ups: `frontier.jsonl`; free search coverage: `searches.jsonl`; generated lookup: `index.tsv`; explicit live readback: `verification.json`. Raw evidence and API snapshots are under `/tmp/aura-dealer-discovery/CH/`. Credentials remain external.

Only first-party facts assessed strictly above 95% confidence are imported. Auctions and marketplaces are excluded. Ingestion stays empty. Addresses, premises, stock, dispatch and collection are reviewed separately. Unknown shipping remains unknown.

Research targets must have direct art and antiques relevance, demonstrated by their own specific art, antique or original vintage-design stock. General secondhand goods, recent fashion, restoration services and directory categories alone do not qualify a dealer.

## Latest run · 2026-12-15 to 2026-12-16

The live catalogue has **271 dealer sources** against an estimated 300 eligible dealers, or about **90%**. The public coverage map counts **259 monitored dealers**. The working estimate range is 280–320.

| Round | Added | Excluded | Deferred | Dealer estimate |
| --- | ---: | ---: | ---: | ---: |
| 1 · Regional and historical philately | 8 | 31 | 37 | 300, up from 290 |
| 2 · Underrepresented cantons and specialist follow-up | 2 | 17 | 18 | 300 |
| 3 · Historic photography, furniture and collectibles | 2 | 17 | 17 | 300 |
| 4 · Targeted follow-up of promising catalogues | 0 | 2 | 5 | 300 |

Round 1 yielded 8 additions from 76 decisions, including carryover reviews. The [Swiss stamp dealers' association](https://sbhv.ch/page6.aspx?IDpage=8&Sprache=de) and related first-party catalogues surfaced three historical stamp shops and justified raising the estimate. Rounds 2 and 3 yielded 2 additions each from 37 and 36 decisions. Round 4 focused on the strongest remaining leads, with no additions from seven decisions. This targeted discovery supplements the earlier nationwide recapture.

The 12 additions have 15 verified locations, 11 geocoded addresses at premises precision and nine active shipping defaults. Four correspondence-only locations have no selected point. Three sources have no verified direct shipping terms. The canton for Schulé’s Sassel location was confirmed as Vaud and the original premises point was reselected. [Schulé contact](https://20th.ch/contact/) · [Canton of Vaud](https://www.vd.ch/dicirh/dgaic/fusions-de-communes/fusions-de-communes-en-chiffres-2024)

Lightmotif Vintage sells historical photographs and publishes Swiss and international postal terms. The record distinguishes the Vésenaz registered office from any pickup or dispatch site. Antik-Schreinerei Fischer’s Hinwil showroom and warehouse display the furniture advertised in its own catalogue. Both new sources passed API readback with empty ingestion. [Lightmotif terms](https://lightmotif-vintage.com/pages/delivery) · [Fischer stock](https://antik-schreinerei.com/unrestaurierte-moebel/)

The [root verification](verification.json) covers 244 sources and the [country readback](country-verification.json) covers 245 including the Degussa record. Separate marketplace cleanup removed Castellino Fine Arts on Anticstore and Vintage Signature on Pamono. This discovery run spent USD 0 on paid research tools.

The main remaining leads concern operator identity at Schweizer Münzen, access to Kartenplanet, age mix at Bruni Brocante and Amsel Platten, and current availability at Posters We Love. L’Autographe’s own current catalogue and the commercial register confirm a Mendrisio address. Its managed source still points to the older Geneva catalogue, so the address and storefront migration remain coupled for review. See [the frontier](frontier.jsonl).

## 2026-11-25 DACH parallel run (CH)

Runs `2026-11-25-ch-par-*`: **+48 dealers ADDED (259 now)**, 289 EXCLUDED (89 `CONTEMPORARY_ART`) and 169 DEFERRED decisions, read back live with empty ingestion. Paid-data spend: $0.

- Plain re-checks and association lists were saturated; blocked-domain niche web searches (vintage design Zürich/Winterthur/Basel, postcards, coins, antiquarian books, stoves, militaria) found most new dealers, but conversion fell to about 5% in the last round.
- Swiss shops publish German, French or Italian imprints and price in CHF; shipping thresholds are recorded in CHF. The official UID register (`uid-wse.admin.ch`, about 10 requests per hour per IP) resolves sole-proprietor and legal operators when a site names no legal form; it supports, never replaces, the site's own statement.
- Open owner decisions: see [the owner review](../../owner-review-2026-11-25/README.md). Deferred hosts are due again 2027-01-09, 2027-02-25 and 2027-05-25.

## 2026-11-26 owner decisions and treg search follow-up (CH)
- Owner rules applied (no vintage/new mixes, no contemporary/post-war art mixes; see the owner-review README).
- 25 live dealers were removed from the backend; 11 more had ingested ProductListings, so the API could not delete them; the owner authorised direct database deletion and they were removed afterwards (`removal-blocked-has-listings.tsv`): 36 CH dealers removed in total.
- 1 dealer was added from treg.to searches (lodeco.ch); the 24 deferred `MODERN_ART_OWNER_DECISION` galleries were re-checked under the new rule and all excluded.
- Swiss search yield is near saturation (3 rounds: 1 addition from about 24 leads).

### 2026-11-26 follow-up: marketplace-only dealers removed, orphan cleanup
- Owner ruling: dealers whose stock exists only on third-party marketplaces are removed. 3 deferrals (`MARKETPLACE_ONLY_STOCK_OWNER_DECISION`) are now `EXCLUDED` (`MARKETPLACE_ONLY_STOCK`).
- Orphan Parties/locations of the dealers removed on 2026-11-26 were cleaned up where nothing references them (`../../owner-review-2026-11-25/README.md`). The 11 CH dealers that held ingested listings were removed later the same day (listings and raw streams deleted in the database, search documents replaced by tombstones, sources and orphan Parties deleted). Live ledger count after the removal: CH 224 `ADDED`.
- Second round of owner decisions (2026-11-26, later): 4 deferred dealers with an unresolved auction role are `EXCLUDED` (`AUCTION_ROLE_OWNER_DECISION`); swisswatches-andmore.com removed from the backend and schmucklicher.ch `EXCLUDED` (scope); the Kirchner/Potthof shops stay excluded. Operator Parties held by shipping history were erased with their shipping (see `../../owner-review-2026-11-25/README.md`). Live ledger count: CH 223 `ADDED`.
- Rule B on auctions (owner, 2026-11-26): 30 CH dealers were re-read live; 3 added (swissposterart.com, antik-unique.ch, cahn.ch) plus poster-auctioneer.com (second storefront of the poster operator), see `../../owner-review-2026-11-25/rule-b-added.tsv`. Live ledger count: CH 227 `ADDED`.
