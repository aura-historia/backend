# Switzerland dealer discovery

Owner: Switzerland (CH), continuous discovery started 2026-11-03. Research and API onboarding are authorized until stopped. Write only this directory and its managed identities.

Country assignment uses verified business home country. CH is Switzerland’s ISO 3166-1 alpha-2 code. All other ledgers, including nested hosted ledgers, are read for duplicates. Earlier Swiss records in Germany’s ledger remain owned there.

Evidence and API checkpoints: `dealers.jsonl`; queued leads, exclusions and dated follow-ups: `frontier.jsonl`; free search coverage: `searches.jsonl`; generated lookup: `index.tsv`; explicit live readback: `verification.json`. Raw evidence and API snapshots are under `/tmp/aura-dealer-discovery/CH/`. Credentials remain external.

Only first-party facts assessed strictly above 95% confidence are imported. Auctions and marketplaces are excluded. Ingestion stays empty. Addresses, premises, stock, dispatch and collection are reviewed separately. Unknown shipping remains unknown.

Research targets must have direct art and antiques relevance, demonstrated by their own specific art, antique or original vintage-design stock. General secondhand goods, recent fashion, restoration services and directory categories alone do not qualify a dealer.

## Latest run · 2026-12-15 to 2026-12-17

The live catalogue has **277 dealer sources** against an estimated 300 eligible dealers, or **92.3%**. The public coverage map counts **259 monitored dealers**, or about 86% of the estimate. The working estimate range is 280–320.

Active country discovery closed on 2026-12-17. The last six rounds produced one addition from 72 ledger decisions across national professional directories, smaller cantons and specialist catalogues. The two rounds after Piano Perrenoud yielded zero additions from 31 decisions. The remaining candidates depend on new evidence of current inventory, stock age or the contracting seller. The coverage estimate still allows for eligible dealers that the searches did not surface.

| Round | Added | Excluded | Deferred | Dealer estimate |
| --- | ---: | ---: | ---: | ---: |
| 1 · Regional and historical philately | 8 | 31 | 37 | 300, up from 290 |
| 2 · Underrepresented cantons and specialist follow-up | 2 | 17 | 18 | 300 |
| 3 · Historic photography, furniture and collectibles | 2 | 17 | 17 | 300 |
| 4 · Targeted follow-up of promising catalogues | 0 | 2 | 5 | 300 |
| 5 · Recheck of past deferrals and specialist catalogues | 2 | 5 | 11 | 300 |
| 6 · Specialist stock, operator and availability checks | 0 | 11 | 17 | 300 |
| 7 · Period clocks, ceramic stoves and other specialist stock | 2 | 6 | 11 | 300 |
| 8 · Historical instruments, audio and specialist collectibles | 0 | 14 | 9 | 300 |
| 9 · Historical textiles, lighting and regional catalogues | 1 | 5 | 6 | 300 |
| 10 · Professional associations and specialist paper, art and coin catalogues | 0 | 5 | 2 | 300 |
| 11 · Smaller cantons, period frames and architectural salvage | 0 | 8 | 4 | 300 |
| 12 · Mechanical collectibles and rare-object shops | 0 | 8 | 4 | 300 |
| 13 · Alpine collectibles, small antiques and historical instruments | 1 | 7 | 2 | 300 |
| 14 · Historical instrument specialists and regional furniture | 0 | 11 | 2 | 300 |
| 15 · Historical textiles, folk collectibles and regional trade lists | 0 | 15 | 3 | 300 |

Round 1 yielded 8 additions from 76 decisions, including carryover reviews. The Swiss stamp dealers’ association and related first-party catalogues surfaced three historical stamp shops and justified raising the estimate. Rounds 2 and 3 yielded 2 additions each from 37 and 36 decisions. Round 4 yielded zero from seven. Round 5 yielded 2 from 18, including two leads with existing active sources, Igra Lignum and Esprit Art Déco. This targeted discovery supplements the earlier nationwide recapture. [Swiss stamp dealers’ association](https://sbhv.ch/page6.aspx?IDpage=8&Sprache=de)

Round 6 yielded zero additions from 28 decisions. A complete inventory check put KBShop below the historical-stock threshold, and Historian Lugano’s current catalogue includes dedicated made-to-order reproductions. Kartenplanet’s maintenance page and commercial register confirm Moviestar AG in Ettingen, with item stock and shipping still awaiting catalogue access. Art on Paper’s Lugano-area bookshop and gallery were verified, with its historical-stock share and contemporary programme still to resolve. [KBShop catalogue](https://kbshop.ch/wp-json/wc/store/v1/products?per_page=100&stock_status%5B%5D=instock) · [Historian catalogue](https://historianlugano.com/it/catalogo/svizzera-epoca/) · [Moviestar AG register entry](https://www.moneyhouse.ch/de/company/moviestar-ag-2901711761) · [Art on Paper](https://www.artonpaper.ch/)

Round 7 yielded two additions from 19 decisions. Darms Antike Uhren’s dedicated sales exhibition lists period clocks in Ilanz. Daniel Reichenbach AG’s antique catalogue offers reservations for individual tile stoves in Grund bei Gstaad. Both showrooms have verified premises points and explicit inventory evidence. Shipping and order collection remain unknown. Both sources passed readback with empty ingestion. [Darms sales exhibition](https://www.antike-uhr.com/ausstellung.html) · [Daniel Reichenbach catalogue](https://holzofenbau.ch/occasionen/)

Round 8 yielded no additions from 23 decisions. Cantonal and commercial records confirm that the operator of Swiss Musicbox entered bankruptcy even though its sale pages remain accessible. Radio a Valvole’s live storefront returns a store-unavailable response. First Art publishes postal terms from La Chaux-de-Fonds and quotes for international shipping. Its 42-entry catalogue leaves the historical-stock majority unverified, and its current auction role is unresolved. The Antique Ski Shop’s dedicated reproduction range is flagged for review in the frontier. Its published PO box is a contact address. [Cantonal bankruptcy register](https://so.ch/verwaltung/finanzdepartement/kantonales-konkursamt/konkursverzeichnis/) · [First Art catalogue](https://www.firstart.ch/fr/2-collection) · [First Art terms](https://www.firstart.ch/fr/content/3-conditions-generales-de-vente) · [Antique Ski Shop prints](https://antiqueskishop.com/34-high-quality-prints) · [Frontier](frontier.jsonl)

Round 9 added FICHU, Barbara Kurth’s historical textile shop in Biel/Bienne. The native catalogue had 176 explicitly pre-1970 fabrics among 234 available entries. Live readback confirmed the premises point at Kontrollstrasse 28 and tracked shipping to Switzerland, the EU, the United Kingdom and the United States. The parcel rates, free-shipping thresholds and delivery times were verified. Order pickup remains unknown. Bricklebrit has individual period lighting offers and direct shipping terms. Its legal seller is still unverified. Patts Lampenfieber has inspectable native stock and a named operator, with the pre-1970 majority still to establish. [FICHU catalogue](https://fichu.eu/collections/all) · [Showroom](https://fichu.eu/pages/laden) · [Shipping terms](https://fichu.eu/policies/shipping-policy) · [Bricklebrit catalogue](https://www.bricklebrit.ch/produkt-kategorie/leuchten/) · [Patts Lampenfieber catalogue](https://www.pattslampenfieber.ch/shop)

Rounds 10–12 matched the VEBUKU, VSAK and VSAR websites against prior records without finding a newly eligible source. Regional checks found active workshops and mixed retail catalogues. The mechanical-collectible pass confirmed Speedbicycles had ended sales and Maison Miki’s individual offers were available only through a marketplace. Objets rares Genève displayed historical items, with the direct seller and pre-1970 majority unresolved. [VEBUKU members](https://www.vebuku.ch/mitglieder/) · [VSAK members](https://vsak.ch/en/members/) · [VSAR members](https://www.vsar.ch/mitglieder) · [Speedbicycles sale notice](https://www.speedbicycles.ch/offer/index.html) · [Objets rares sale terms](https://shop.edt.ch/index.php?information_id=5&route=information/information)

Round 13 added Piano Perrenoud, Fabian Perrenoud’s Olten showroom and restoration business. The old Sarbachpiano site redirects to the current shop, which publishes 17 priced pianos, including 11 explicitly dated before 1970. Live readback confirmed a premises-level map point at Unterführungsstrasse 29 in Solothurn. The dealer includes delivery for certain instruments and leaves destination, general rates, dispatch and order collection unspecified. The item terms are recorded in the ledger. [Grand pianos](https://piano-perrenoud.ch/angebot/) · [Upright pianos](https://piano-perrenoud.ch/angebot-klaviere/) · [Operator](https://piano-perrenoud.ch/ueber-uns/)

Round 14 resolved three prior deferrals. Violini sells new and recent stock, Punto Verde’s antiques are a small department of its general retail business, and Antic Atelier Cresta’s registered operator ceased trading. No additional historical instrument or furniture shop met the full criteria. Innen-Deko and Seeland Antic require further evidence of the seller or eligible individual stock. The active Kitchen Brocante source lists the trading name as operator. The full contracting name remains open in the frontier. [Violini catalogue](https://violini.ch/ventes) · [Punto Verde shop](https://www.puntoverdebignasco.ch/de/shop/antiquitaten) · [Innen-Deko](https://innen-deko.ch/home.html) · [Seeland Antic](https://seeland-antic.ch/) · [Frontier](frontier.jsonl)

Round 15 checked original textiles, vintage glass, historical ephemera and regional trade listings. The kimono shop’s six available garments are undated and form a side offer of a contemporary artist’s studio. Lazertis and Tonart publish historical examples with current individual sales still unverified. Bonvin Barras’s historical domain does not resolve. [Atelier Margot catalogue](https://www.m-olejniczak.ch/kimonos-boutique) · [Lazertis](https://www.lazertisgalerie.ch/) · [Tonart current sales](https://www.tonartjd.com/current-sales)

Le Magasin Pittoresque already has a monitored source. Its direct catalogue and terms confirm priced historical books and quoted postal delivery. The stored business premises use Neuchâtel, while its current marketplace profile gives La Chaux-de-Fonds as its business and return town. The frontier records the location discrepancy and the evidence still needed to assert stock, dispatch or pickup geography. [Direct catalogue](http://lemagasinpittoresque.ch/catalogue/technique.html) · [Direct terms](http://lemagasinpittoresque.ch/contact.html) · [Seller profile](https://www.abebooks.co.uk/pittoresque.ch-La-Chaux-de-Fonds/58731014/sf) · [Frontier](frontier.jsonl)

Petrollampen-Shop’s current shipping page and terms restrict delivery to Switzerland and Liechtenstein and provide collection by appointment in Immensee. Its stored profile also contains a worldwide zone. The source remains in the Germany ledger. The frontier records the discrepancy for that owner. [Seller shipping terms](https://www.petrollampen-shop.ch/common/info/versand.html) · [Frontier](frontier.jsonl)

The 18 additions have 21 verified locations, 16 geocoded at premises precision and 11 active shipping defaults. Five correspondence-only locations have no selected point. Seven sources have no verified source-wide shipping terms. The canton for Schulé’s Sassel location was confirmed as Vaud and the original premises point was reselected. [Schulé contact](https://20th.ch/contact/) · [Canton of Vaud](https://www.vd.ch/dicirh/dgaic/fusions-de-communes/fusions-de-communes-en-chiffres-2024)

Broc & Peps offers Swiss postal delivery and handoff by appointment. Its Thônex address is for correspondence and the handoff site varies by arrangement. Brocante Mollard's Coldrerio showroom and stock site has a selected premises point. Its shipping and order-collection terms remain unknown. Both sources passed live readback with empty ingestion. [Broc & Peps delivery guide](https://brocnpeps.com/guide-pratique-livraison-paiement/) · [Brocante Mollard catalogue](https://brocantemollard.ch/categoria-prodotto/1000/)

Lightmotif Vintage sells historical photographs and publishes Swiss and international postal terms. The record distinguishes the Vésenaz registered office from any pickup or dispatch site. Antik-Schreinerei Fischer’s Hinwil showroom and warehouse display the furniture advertised in its own catalogue. Both new sources passed API readback with empty ingestion. [Lightmotif terms](https://lightmotif-vintage.com/pages/delivery) · [Fischer stock](https://antik-schreinerei.com/unrestaurierte-moebel/)

The root verification covers 250 sources and the country readback covers 251 including the Degussa record. Separate marketplace cleanup removed Castellino Fine Arts on Anticstore and Vintage Signature on Pamono. The run spent USD 0 on paid research tools. [Root verification](verification.json) · [Country readback](country-verification.json)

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
