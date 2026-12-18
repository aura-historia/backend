---
name: discover-auction-houses
description: Research independent auction houses of art and antiques and onboard verified parties, AUCTION_HOUSE listing sources, locations and advertised shipping through the Aura Historia API. Continue the repository auction house discovery ledger when asked to find more auction houses. Never onboards auction platforms or any multi-auctioneer platform, nor an auction house whose lots exist only on one. Fixed-price dealers belong to discover-antique-dealers.
---

# Discover auction houses

Grow the independent auction house catalogue, starting in Germany, then Central Europe, the
rest of Europe, the US and Canada. Add suitable auction houses encountered outside the current
region. First read [the auction house discovery index](../../../data/auction-house-discovery/README.md)
and its ledger; consult [auction API notes](references/api.md) before writes. The platform
overview is `https://aura-historia.com/llms.txt`.

This skill is the auction house counterpart of
[discover-antique-dealers](../discover-antique-dealers/SKILL.md) and shares its scripts. Where
this file says a dealer rule **applies unchanged**, read it there; this file holds only what
differs for auction houses. Do not edit the dealer skill, its scripts or its ledgers during a
run.

When assigned a country alongside other agents, follow the index's country ownership rules.
Read all auction house ledgers and all dealer ledgers for duplicates, but write only your
assigned country files and pass explicit ledger/output paths to the commands. Queue foreign
leads, dealer leads and enrichment for another ledger's records instead of changing their
records or API state.

Invoking this workflow to find more auction houses authorizes research and API onboarding;
do not seek redundant confirmation. Credentials must be supplied for the environment. Never
save them in this skill, the ledger, shell history or reports. This workflow does not authorize
contacting auction houses, registering as a bidder, bidding, consigning, subscriptions,
partnerships, buying data subscriptions or changing backend runtime code.

## Eligibility

[Provider eligibility](../../../docs/provider-eligibility.md#auction-house-discovery) owns the
criteria: the shared scope, the old-stock test applied to the lots of the past year, and the
auction house rules (its own sales, never a platform, lots on its own domain, still holding
sales, a catalogue under 300,000 listings, evidence above 0.95). Read it before judging an
auction house. This skill holds the procedure.

## Platforms: the check

An auction house's page, storefront or catalogue on a platform carrying many auctioneers is not
its own catalogue, even when it shows the house's name and logo. Known platforms and aggregators:
invaluable.com, lot-tissimo.com, the-saleroom.com, liveauctioneers.com, drouot.com,
interencheres.com, auction.fr, catawiki.com, lotsearch.net, barnebys.com, auctionet.com,
bidspirit.com, hibid.com, numisbids.com, sixbid.com, biddr.com, philasearch.com and ebay.

- A platform itself is `EXCLUDED` with `AUCTION_PLATFORM`. A house without its own domain is
  `MARKETPLACE_HOSTED`; a house with its own website whose lots exist only on a platform is
  `LOTS_ONLY_ON_PLATFORM`. Create nothing through the API for any of them (no Party, no listing
  source, no location).
- Check before every `ADDED`: open a lot page from the candidate URL. It must lie on the house's
  own domain, name the house as auctioneer, and the host must not carry other auctioneers' sales
  (an auctioneer directory, "list your auction", a different auctioneer per sale). A "bid live"
  button that leads to a platform is fine and recorded in `liveBiddingPlatforms`. If in doubt,
  defer; never add.
- Judge by the URL host, not by technology. White-label auction software on the house's own
  domain or subdomain stays eligible.
- The crawler reads only the crawl root's host. When the lots lie on a subdomain or another own
  domain than the brochure site (`auktion.house.example`, `house-auctions.example`), the source
  `url` is the lot catalogue on that host, the ledger `domain` follows it, and the brochure
  domain is a confirmed alias.

## Qualification and evidence

- Judge each house against [Provider eligibility](../../../docs/provider-eligibility.md) and
  record an exclusion as `EXCLUDED` with its reason code: `OUTSIDE_SPECIALIST_ANTIQUES_SCOPE`
  (the old-stock test; estate clearance, general household, vehicle, industrial, real estate,
  wine and insolvency auctioneers), `CONTEMPORARY_ART`, `AUCTION_PLATFORM`,
  `LOTS_ONLY_ON_PLATFORM`, `MARKETPLACE_HOSTED`, `DEALER_BUSINESS` or
  `CATALOGUE_TOO_LARGE_PARTNER_CANDIDATE` with the estimated size.
- Apply the old-stock test over the sales of the past twelve months: sample lot dates across
  several sales and departments, not one themed sale, and record the sample in the basis.
  Collectibles count when old (coins, stamps, militaria, maps, books, toys, cameras); bullion
  and modern issues do not. Judge by lots, not by "Kunstauktionen" or "Fine Art" in the name.
- A business that mainly sells at fixed prices with occasional auctions is a dealer: record
  `DEALER_BUSINESS` and queue the domain in your frontier with `targetSkill:
  discover-antique-dealers`. A dealer with a sister auction company on its own domain gives two
  sources: the dealer ledger keeps the shop and this ledger the auction site.
- Activity: record the last held and the next announced sale (`salesActivity`) with their
  evidence. Past results alone, a calendar without a date in the past twelve months, or a sale
  announced only on a platform do not show current activity; defer with a `reviewAfter` date
  instead of guessing. Between sales, a house may show only results: record that in the notes
  (the crawler parks such sources as `NEEDS_HUMAN` until lots come online) and add it anyway when
  it qualifies.
- Defer unclear identities, contradictions and a house of 20th-century modern or post-war
  masters (for the owner).
- **Applies unchanged** from the dealer skill's Qualification and evidence: evidence strictly
  above 0.95 from first-party statements, activity reviews, legal operator and trading name,
  existing operators, logos, locations and roles, and shipping representation.

Auction-specific facts:

- **Locations.** Record the saleroom, viewing and collection sites as `BUSINESS_PREMISES`, an
  external depot as `WAREHOUSE`, and every branch office as its own location. A house with
  salerooms in several cities gets them all, with accurate roles.
- **Inventory.** The dealer inventory policy does not apply to auction houses; onboarding asserts
  advertised inventory only from first-party evidence. Record `inventoryEvidence` (with the
  saleroom first among the reviewed locations) when the house states that the lots are viewed
  and collected at that site, for example "preview and collection at our premises, address".
  A house with several salerooms, lots viewed at the consignor's or no such statement gets
  none.
- **Shipping.** Many houses do not ship themselves. Represent who arranges delivery: the house
  (`arranger` `LISTING_SOURCE`), the buyer's own shipper (`BUYER`), or a recommended shipping
  partner that quotes the buyer directly. Keep collection deadlines and storage fees in the
  ledger. Never encode the buyer's premium, VAT, artist's resale right or export licence fees
  as shipping charges. Everything else in shipping **applies unchanged**.
- **Platform technology.** Identify the auction software from direct site evidence (script
  hosts, white-label catalogue markup, bidding widgets), often the white-label product of a
  bidding platform. Reuse a code already established on live sources or in the ledgers;
  otherwise use a well-formed descriptive code. Record `liveBiddingPlatforms` separately in the
  ledger; they are not `platformTechnology`. Omit uncertain classifications.

## Cost and execution

**Applies unchanged** from the dealer skill's Cost and execution, with the auction house cache
outside the repository:

```sh
python3 .agents/skills/discover-antique-dealers/scripts/fetch.py --cache-dir /tmp/aura-auction-house-discovery/pages https://auction.example/
```

Lead sources, all leads and never write evidence:

- `AUCTION_BUSINESS` exclusions in every dealer ledger (`data/dealer-discovery/countries/*/`),
  with their evidence URLs. Work through them first; they are already partly reviewed.
- National auctioneer associations and registers, for example the Bundesverband Deutscher
  Kunstversteigerer, SOFAA in Great Britain, ANCA in Italy and the French register of
  opérateurs de ventes volontaires.
- Auctioneer directories of the platforms above: a house listed there may run its own catalogue
  on its own domain.

Choose a bounded initial batch when none is specified. When the user requests ongoing
discovery, checkpoint completed batches and continue into the next without ending the task
merely because one batch is complete. Honor a stop request or a real blocker. Check canonical
domains and aliases in the auction house and dealer ledgers, then current backend sources of
every type and Party name/contact matches. Reuse confirmed identities; a matching name alone is
insufficient.

## Onboarding and verification

The dealer skill's scripts onboard and verify auction houses when every ledger row carries
`"listingSourceType": "AUCTION_HOUSE"` and the commands get `--listing-source-type
AUCTION_HOUSE`. A row without the type, or a ledger mixing types, fails closed. Everything else,
the ledger journal, `pendingOperation` reconciliation, empty `ingestionConfiguration`, shipping
creation keys, operator reuse, readbacks and incremental verification, **applies unchanged**.

```sh
S=.agents/skills/discover-antique-dealers/scripts
L=data/auction-house-discovery/countries/DE
python3 $S/onboard.py --listing-source-type AUCTION_HOUSE --ledger $L/auction-houses.jsonl --run RUN --dry-run
python3 $S/onboard.py --listing-source-type AUCTION_HOUSE --ledger $L/auction-houses.jsonl --run RUN
python3 $S/verify.py --listing-source-type AUCTION_HOUSE --ledger $L/auction-houses.jsonl --output $L/verification.json --run RUN --paid-data-spend-usd 0
```

Supply credentials through the environment or `--credential-file` with an external owner-only
file. Replace `RUN`, the country and the cumulative spend with actual values.

- Onboarding creates an `AUCTION_HOUSE` source and selects a default site that can hold stock,
  business premises first, with business-association evidence and inventory only from
  `inventoryEvidence`. It never enables ingestion, creates Auctions or imports lots.
- An auction house run by the legal operator of a dealer already `ADDED` in a dealer ledger
  reuses that Party: declare `existingOperator` with `ownerLedger` set to the dealer ledger's
  repository path. It may reuse only the owner's existing locations: list them all as the row's
  locations. A site that only the auction house uses, such as a separate saleroom, cannot be
  added to another ledger's Party: defer the row and queue it for that ledger's owner.
- Onboarding selects map points for the added houses' sites, like for dealers. The point,
  subdivision and inventory reconcilers cover auction houses; the inventory reconciler leaves
  their defaults alone because no policy applies to them.

## Market estimate

The coverage map's auction house share is monitored auction houses divided by
`estimatedEligible.auctionHouses`. The country's auction house agent owns that number. The
dealer skill's market estimate rules **apply unchanged**, with these differences:

- Estimate eligible auction houses only: independent houses that pass the qualification above,
  whether onboarded or not. Not platforms, not general or estate auctioneers, not dealers.
- The country's estimate and its one note are shared with the dealer agent. Read right before
  writing, resend the live `dealers` value unchanged, and keep the note's dealer part; write
  yours as a separate paragraph starting "Auction houses:". If the live auction house estimate
  or note differs from your last write, an administrator corrected it: do not overwrite it
  without new evidence.

Read back every created resource and selected defaults. Validate the ledger with
`scripts/api.py audit`, update the index's run summary, frontier and lessons, and report
added/excluded/deferred counts, enrichment gaps and actual paid-tool spend. Configuring a
listing source does not mean lots have been crawled.
