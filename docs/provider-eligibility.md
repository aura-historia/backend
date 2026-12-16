# Provider eligibility

Which businesses Aura Historia lists, who may apply to the partner program and what the crawler
may crawl. This document owns the criteria; the discovery skill, the webapp's partner pages and other guides link here instead of restating them. Procedure (how an
agent gathers evidence, records a decision or onboards) stays with the code that performs it.

## Layers

Every layer applies the [scope](#scope) first and may only add to it, except that the crawler
applies the [old-stock test](#old-stock-test) not at all. The layers differ on purpose.

| Layer | Question | Decided by |
| --- | --- | --- |
| [Partner admission](#partner-admission) | May this business apply to the partner program? | A member of the team reads every application |
| [Discovery onboarding](#discovery-onboarding) | Do we add this dealer on our own initiative? | The discovery agent, on first-party evidence |
| [Crawl eligibility](#crawl-eligibility) | May the crawler crawl this ListingSource? | The admin API's crawl scope, which the crawler follows |

Partners apply themselves and a person reviews them, so auction houses and platforms may join.
Discovery chooses whom to add unasked, so it onboards only independent dealers selling their own
stock. Neither choice changes what the other layers admit.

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

## Crawl eligibility

The admin API sends the crawler only the ListingSources enabled for crawling, and those are the
ones in the scope. The crawler does not judge what a shop sells: it crawls every source the scope
sends it and labels one only when it cannot crawl it. The mechanics are owned by the
[crawler guide](crawler/README.md#listingsource-scope).

- Independent dealers, galleries, auction houses and platforms of many sellers all pass the
  scope; who sells and how an item is bought (cart, enquiry or bid) do not matter.
- The [old-stock test](#old-stock-test) is not part of it: stock is never dated item by item.
- The crawler reads only the crawl root's host. A source with no usable presentation URL, or
  whose host another crawl-enabled source presents (typically a marketplace), gets no crawl root
  and is not crawled.
- Bot protection, JavaScript-only pages, a login and the failed extraction approaches do not
  make a source ineligible. They park a source that is in scope until they clear.
- A source whose robots.txt or own terms refuse automated access is not crawled, whatever it
  sells: see [shop terms](#shop-terms).

### Shop terms

> **Draft, awaiting legal sign-off.** The crawler applies these rules; legal confirms or amends
> them here, and a change follows [changing a criterion](#changing-a-criterion).

Before the crawler crawls a source it reads the shop's own terms (AGB, terms and conditions,
terms of use, the legal notice where it holds terms of use) and stays away when they refuse
automated access. robots.txt is read first: a shop whose robots.txt refuses the crawler is
`ROBOTS_DISALLOWED`, and its terms are not read. The mechanics are owned by the
[crawler guide](crawler/README.md#terms-check).

The terms refuse the crawler (`TERMS_DISALLOWED`) when a clause holds any of:

- an explicit ban on automated access, scraping, crawlers, spiders, robots or bots;
- a ban on the systematic or automated extraction, copying or reuse of the catalogue or its data;
- a reservation of text and data mining rights (§ 44b UrhG, Art. 4 of Directive 2019/790),
  a reservation against AI training or machine-readable use included.

These do not refuse it: a general copyright notice ("all rights reserved"), a ban on reusing
images, photos or texts, a ban on commercial use of the content without a text and data mining
reservation, and ordinary sales, payment, delivery and withdrawal terms. A shop that publishes no
terms is crawled. Terms that cannot be read or judged keep the source uncrawled until they can.

A partner's written consent overrides its terms; only a human records it, and it stands until a
human changes it. Terms that allow crawling are read again every 30 days, and a change in their
text is decided anew; a shop found without terms is looked at again after 30 days. A
`TERMS_DISALLOWED` decision stands until a human clears it. A source that turns
`TERMS_DISALLOWED` stops being crawled; the listings it already published are not withdrawn by
this rule.

## Changing a criterion

Change it here first. Then update, in the same release, the discovery skill and index, the
choice of the ListingSources enabled for crawling and the webapp's partner copy
(`partnerProgram.howEasy.standards`, `partnerProgram.faq.items.admission`).
