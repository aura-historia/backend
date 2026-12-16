# Switzerland dealer discovery

Owner: Switzerland (CH), continuous discovery started 2026-11-03. Research and API onboarding are authorized until stopped. Write only this directory and its managed identities.

Country assignment uses verified business home country. CH is Switzerland’s ISO 3166-1 alpha-2 code. All other ledgers, including nested hosted ledgers, are read for duplicates. Earlier Swiss records in Germany’s ledger remain owned there.

Evidence and API checkpoints: `dealers.jsonl`; queued leads, exclusions and dated follow-ups: `frontier.jsonl`; free search coverage: `searches.jsonl`; generated lookup: `index.tsv`; explicit live readback: `verification.json`. Raw evidence and API snapshots are under `/tmp/aura-dealer-discovery/CH/`. Credentials remain external.

Only first-party facts assessed strictly above 95% confidence are imported. Auctions and marketplaces are excluded. Ingestion stays empty. Addresses, premises, stock, dispatch and collection are reviewed separately. Unknown shipping remains unknown.

Research targets must have direct art and antiques relevance, demonstrated by their own specific art, antique or original vintage-design stock. General secondhand goods, recent fashion, restoration services and directory categories alone do not qualify a dealer.

## Latest run · 2026-12-15 to 2026-12-16

The live catalogue has **273 dealer sources** against an estimated 300 eligible dealers, or **91%**. The public coverage map counts **259 monitored dealers**, or about 86% of the estimate. The working estimate range is 280–320.

| Round | Added | Excluded | Deferred | Dealer estimate |
| --- | ---: | ---: | ---: | ---: |
| 1 · Regional and historical philately | 8 | 31 | 37 | 300, up from 290 |
| 2 · Underrepresented cantons and specialist follow-up | 2 | 17 | 18 | 300 |
| 3 · Historic photography, furniture and collectibles | 2 | 17 | 17 | 300 |
| 4 · Targeted follow-up of promising catalogues | 0 | 2 | 5 | 300 |
| 5 · Recheck of past deferrals and specialist catalogues | 2 | 5 | 11 | 300 |
| 6 · Specialist stock, operator and availability checks | 0 | 11 | 17 | 300 |

Round 1 yielded 8 additions from 76 decisions, including carryover reviews. The Swiss stamp dealers’ association and related first-party catalogues surfaced three historical stamp shops and justified raising the estimate. Rounds 2 and 3 yielded 2 additions each from 37 and 36 decisions. Round 4 yielded zero from seven. Round 5 yielded 2 from 18, including two leads with existing active sources, Igra Lignum and Esprit Art Déco. This targeted discovery supplements the earlier nationwide recapture. [Swiss stamp dealers’ association](https://sbhv.ch/page6.aspx?IDpage=8&Sprache=de)

Round 6 yielded zero additions from 28 decisions. A complete inventory check put KBShop below the historical-stock threshold, and Historian Lugano’s current catalogue includes dedicated made-to-order reproductions. Kartenplanet’s maintenance page and commercial register confirm Moviestar AG in Ettingen, with item stock and shipping still awaiting catalogue access. Art on Paper’s Lugano-area bookshop and gallery were verified, with its historical-stock share and contemporary programme still to resolve. [KBShop catalogue](https://kbshop.ch/wp-json/wc/store/v1/products?per_page=100&stock_status%5B%5D=instock) · [Historian catalogue](https://historianlugano.com/it/catalogo/svizzera-epoca/) · [Moviestar AG register entry](https://www.moneyhouse.ch/de/company/moviestar-ag-2901711761) · [Art on Paper](https://www.artonpaper.ch/)

The 14 additions have 17 verified locations, 12 geocoded at premises precision and 10 active shipping defaults. Five correspondence-only locations have no selected point. Four sources have no verified direct shipping terms. The canton for Schulé’s Sassel location was confirmed as Vaud and the original premises point was reselected. [Schulé contact](https://20th.ch/contact/) · [Canton of Vaud](https://www.vd.ch/dicirh/dgaic/fusions-de-communes/fusions-de-communes-en-chiffres-2024)

Broc & Peps offers Swiss postal delivery and handoff by appointment. Its Thônex address is for correspondence and the handoff site varies by arrangement. Brocante Mollard's Coldrerio showroom and stock site has a selected premises point. Its shipping and order-collection terms remain unknown. Both sources passed live readback with empty ingestion. [Broc & Peps delivery guide](https://brocnpeps.com/guide-pratique-livraison-paiement/) · [Brocante Mollard catalogue](https://brocantemollard.ch/categoria-prodotto/1000/)

Lightmotif Vintage sells historical photographs and publishes Swiss and international postal terms. The record distinguishes the Vésenaz registered office from any pickup or dispatch site. Antik-Schreinerei Fischer’s Hinwil showroom and warehouse display the furniture advertised in its own catalogue. Both new sources passed API readback with empty ingestion. [Lightmotif terms](https://lightmotif-vintage.com/pages/delivery) · [Fischer stock](https://antik-schreinerei.com/unrestaurierte-moebel/)

The root verification covers 246 sources and the country readback covers 247 including the Degussa record. Separate marketplace cleanup removed Castellino Fine Arts on Anticstore and Vintage Signature on Pamono. The run spent USD 0 on paid research tools. [Root verification](verification.json) · [Country readback](country-verification.json)

Open leads include Kitchen Brocante’s full contracting identity, the pre-1970 stock share at Wohnform60 and Studio Arca, and current availability at Posters We Love. L’Autographe’s current catalogue and the commercial register confirm a Mendrisio address. Its managed source still points to the older Geneva catalogue, so the address and storefront migration remain coupled for review. [Frontier](frontier.jsonl)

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
