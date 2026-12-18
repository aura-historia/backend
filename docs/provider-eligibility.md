# Provider eligibility

Which businesses Aura Historia lists, who may apply to the partner program and what the crawler
may crawl. This document owns the criteria; the discovery skill, the crawler's qualifier, the
webapp's partner pages and other guides link here instead of restating them. Procedure (how an
agent gathers evidence, records a decision or onboards) stays with the code that performs it.

## Layers

Every layer applies the [scope](#scope) first and may only add to it, except that the crawler
applies the [old-stock test](#old-stock-test) not at all. The layers differ on purpose.

| Layer | Question | Decided by |
| --- | --- | --- |
| [Partner admission](#partner-admission) | May this business apply to the partner program? | A member of the team reads every application |
| [Discovery onboarding](#discovery-onboarding) | Do we add this dealer on our own initiative? | The dealer discovery agent, on first-party evidence |
| [Auction house discovery](#auction-house-discovery) | Do we add this auction house on our own initiative? | The auction house discovery agent, on first-party evidence |
| [Crawl eligibility](#crawl-eligibility) | May the crawler crawl this ListingSource? | The crawler's qualifier agent and scope sync, failing closed |

Partners apply themselves and a person reviews them, so platforms may join. Discovery chooses
whom to add unasked, so it onboards only independent dealers selling their own stock and
independent auction houses holding their own sales, never a platform. Neither choice changes what
the other layers admit.

## Scope

A business is in scope when all of these hold:

- **Items for sale online.** It publishes a catalogue of individual items, each with a page or
  entry of its own that shows it can be bought, enquired about or bid on, by a price, "price on
  request", an estimate or an availability status. Prices are optional. A brochure site, a
  museum or collection, an artist's portfolio and a record of sold items only are not catalogues.
- **Art and antiques.** Art, antiques, design objects and collectibles are a significant part of
  what it sells, not one shelf in a general store. Antique and vintage collectibles such as old
  coins, historic maps, antiquarian books and vintage cameras count. Ordinary second-hand goods,
  new goods, new collectibles and reproductions do not. Historical militaria is not an exclusion.
- **No contemporary art.** A business of contemporary art is out of scope: galleries and dealers
  whose stock is mainly works by living or recently active artists (roughly after 1970), artists
  and studios selling their own current work, and shops of new prints, editions, reproductions or
  decorative wall art. Judge by the stock, not by "Galerie" in the name. A dealer of antiques,
  old masters or 19th-century and earlier art stays in scope when it also shows some
  contemporary work. A dealer of 20th-century modern or post-war masters is a case for a human,
  never decided by an agent.
- **Own website, still trading.** It is an identifiable business with its own domain. A seller
  that exists only as a page on another host is not a business of its own for any layer. A
  parked or for-sale domain or a closure notice ends eligibility; a failed fetch does not.

Where the evidence cannot show a rule, a layer defers instead of guessing.

### Old-stock test

Partner admission and discovery onboarding add a stricter test: more than half of the stock is
antique or vintage, meaning made before about 1970. Contemporary art never counts towards that
share. General used goods, used modern books and nostalgia items from the 1970s on do not count
either, even when part of the stock is old. The crawler does not apply this test: dating a
shop's stock is too expensive at crawl scale, so it relies on the scope's lighter "significant
part" test.

## Partner admission

Dealers, auction houses and platforms that meet the scope and the old-stock test may apply. Size,
auction format and platform status do not exclude a partner. A person admits or rejects each
application on these standards, which are also all the webapp may state publicly (it shows them
translated; a change here changes its copy):

- **A specialist offer.** Old, non-contemporary art, antiques, design objects or collectibles
  are at the heart of what the business sells.
- **Careful descriptions.** Attribution, dating and condition are described with care.
- **A business of your own.** An identifiable business with its own website, where buyers
  complete their purchase or place their bid.
- **Fair dealing.** Clear terms of sale and good standing with the buyers it already serves.

## Discovery onboarding

The discovery agent adds a dealer only when it also meets the old-stock test and every rule
below. Its procedure, evidence handling and ledger are in the
[discovery skill](../.agents/skills/discover-antique-dealers/SKILL.md) and the
[discovery index](../data/dealer-discovery/README.md).

- **An independent dealer selling its own stock** at fixed prices through an own inspectable
  shop. Auctions as a side activity (occasional own auctions, an auction channel next to the
  shop, a sister auction company with its own site) are fine and noted. A business that mainly
  is an auction is excluded (`AUCTION_BUSINESS`): auction houses, auction platforms and brokerage,
  sellers offering their stock mainly in auction format, and the retail corner of an auction house.
- **Never a marketplace or any multi-seller platform, nor a seller whose only URL is a page on
  one** (`MARKETPLACE_HOSTED`; nothing is created). That covers antiques and design
  marketplaces, dealer directories with a catalogue, book marketplaces, classifieds, auction
  platforms and antiques centres with a page per dealer. The host decides, not the technology: a
  dealer on its own domain running marketplace-vendor shop software is eligible. The crawler
  follows links across a whole host, so one seller page on a marketplace once made it ingest the
  entire marketplace as that seller's listings.
- **No very large catalogue.** A catalogue of 300,000 or more product listings becomes a partner
  later and is not onboarded (`CATALOGUE_TOO_LARGE_PARTNER_CANDIDATE`).
- **Evidence above 0.95.** Persist only facts with assessed confidence strictly above 0.95 from
  first-party statements, consistent identity and contact details and inspectable stock. Exclude
  obviously untrustworthy sites; defer unclear identities, contradictions and uncertain activity.
- **Address and shipping are not criteria.** A town, region or country alone is a valid
  location; a qualified dealer is never deferred only for a missing address or shipping terms.

Exclusions record the codes `OUTSIDE_SPECIALIST_ANTIQUES_SCOPE` (the old-stock test) and
`CONTEMPORARY_ART`. Discovery never enables ingestion; that is a separate decision.

## Auction house discovery

The auction house discovery agent adds an auction house only when its lots meet the old-stock
test and every rule below. Its procedure and ledger are in the
[auction house discovery skill](../.agents/skills/discover-auction-houses/SKILL.md) and the
[auction house discovery index](../data/auction-house-discovery/README.md). The rules of
[discovery onboarding](#discovery-onboarding) on marketplaces, catalogue size, evidence and
address and shipping apply unchanged.

- **An independent auction house holding its own sales.** One auctioneer sells consigned or own
  goods in sales it runs, live, live online or timed online. Its after-sale and occasional
  fixed-price offers belong to the same source. A business that mainly sells at fixed prices is
  a dealer (`DEALER_BUSINESS`), left to dealer discovery.
- **Never an auction platform.** A platform or aggregator carrying the sales of many auctioneers
  is excluded (`AUCTION_PLATFORM`). An auction house's own catalogue on its own domain stays
  eligible when it runs on white-label auction software or offers live bidding through a platform.
- **Lots on its own domain.** Each lot has a page on the auction house's own domain. An auction
  house whose lot catalogue exists only on a platform is excluded (`LOTS_ONLY_ON_PLATFORM`;
  nothing is created): the crawler reads only the crawl root's host.
- **Old lots.** More than half of the lots across the sales of the past year, not of one themed
  sale, were made before about 1970. Estate clearances, general household, vehicle, industrial,
  real estate, wine and insolvency sales do not count (`OUTSIDE_SPECIALIST_ANTIQUES_SCOPE`);
  contemporary art sales count against the share (`CONTEMPORARY_ART` when they dominate).
- **Still holding sales.** A sale held in the past twelve months or one announced. Past results
  alone do not show that the house still trades; defer instead of guessing.

## Crawl eligibility

The crawler crawls only sources in the scope. In `agent` mode a qualifier agent decides each
ListingSource once, before its first crawl, deciding in this order and stopping at the first
failing step: robots.txt allows the crawler (by its rules and a `Crawl-delay` of at most 60
seconds; `ROBOTS_DISALLOWED`), the shop is still there (`SHOP_CLOSED`), it offers items for sale
(`NOT_AN_ESHOP`), it sells art and antiques as a significant part of its stock and not only
contemporary art (`NOT_AN_ANTIQUE_SHOP`, with contemporary art named in the note). A source it
cannot decide is `NEEDS_HUMAN` and stays uncrawled. The rest is mechanics owned by the
[crawler guide](crawler/README.md#listingsource-qualification).

- Independent dealers, galleries, auction houses and platforms of many sellers all pass the
  scope; who sells and how an item is bought (cart, enquiry or bid) do not matter.
- The qualifier judges from what the pages show and never dates stock item by item, so the
  [old-stock test](#old-stock-test) is not part of it.
- The crawler reads only the crawl root's host. A source whose item pages lie on another host,
  and an auction house showing only past results between sales, are `NEEDS_HUMAN`. A source with
  no usable presentation URL, or whose host another crawl-enabled source presents (typically a
  marketplace), gets no crawl root and is not crawled.
- Bot protection, JavaScript-only pages, a login and the failed extraction approaches do not
  make a source ineligible. They park a source that is in scope until they clear.

## Changing a criterion

Change it here first. Then update, in the same release, the dealer and auction house discovery
skills and indexes, the crawler's qualifier and author prompts and tool descriptions, the crawler guide and the webapp's
partner copy (`partnerProgram.howEasy.standards`, `partnerProgram.faq.items.admission`). A
change to a criterion does not re-decide a qualification that already stands; the crawler
decides again only when a qualification is cleared.
