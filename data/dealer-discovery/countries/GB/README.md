# GB dealer discovery

Ongoing GB/UK country run. Only this directory and its GB-owned API resources are managed here. Read all country ledgers for duplicates. Records owned by other agents remain with their owners; proposed enrichment and foreign leads go in this frontier.

## December 17–18 discovery

The public GB catalogue started at **1,434 dealer sources**. The production estimate is **1,690 eligible dealers**. It follows the December 10 recapture estimate and December 15 own-domain cleanup. The corrected frozen catalogue base of 1,380 divided by estimated adjusted coverage of 0.815 gives 1,693, rounded to 1,690. The earlier plausible range of 1,540–1,720 predates the cleanup. Round yields below are measured after duplicate screening and cannot independently estimate coverage.

| Round | Added | Excluded | Deferred | Catalogue | Ceiling |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 · Regional, specialist, prior deferrals, fairs and design press | 10 | 19 | 7 | 1,444 (85.4%) | 1,690 |
| 2 · Collectables, jewellery and earlier deferrals | 11 | 12 | 3 | 1,455 (86.1%) | 1,690 |

The first two rounds added 25 locations and 15 delivery profiles. Five sites qualified for premises point selection. Candidate selection requires a single acceptable premises result with the same submitted postal code. The run retained published locality, registered-office and correspondence assertions when finer geography was unavailable. The Hergova delivery profile now resolves its expressly advertised European Union zone to the 27 member countries. Paid research spend for this run is **$0**.

The [verification report](verification.json) covers the native ledger and active historical hosted-ledger records. The live catalogue also includes dealers outside that managed set and uses the source location for country assignment. The initial comparison identified 57 live sources with differently classified older GB rows. Reconcile those against live IDs before any future write. The Garret & Hurst BADA and own-domain sources still share one live Party. The BADA source predates the current marketplace rule. No historical source was withdrawn in this run.

[Native-domain ledger](dealers.jsonl), [hosted merchant ledgers](hosted/), [index](index.tsv), [frontier](frontier.jsonl), [live verification](verification.json). Latest verification is incremental; last full readback: 2026-11-03T08:41:07.997457Z. All Party/source metadata is freshly checked; unchanged resource checks retain their dates. Full checks every fifth batch.

Next frontier: niche collectables, recent fair exhibitors, and earlier identity and availability deferrals with newly accessible first-party evidence. Use the dated [search log](searches.jsonl) and frontier before repeating a search. Pass explicit country ledger and output paths to the shared commands. Credentials use the external owner-only `/tmp/aura-dealer-credential` file. Public page caches for this run are in `/tmp/aura-gb-dec17`.

Historical hosted merchants have one nested `hosted/<merchant>/dealers.jsonl` per catalogue, with an explicit `sourceScope`. Use the catalogue URL, merchant name and contacts when checking those records for duplicates. `verification-root.json` covers the native-domain ledger. Each active hosted component has its own report. `verification.json` and `index.tsv` aggregate all GB-owned components. New dealer onboarding requires the merchant's own domain under the current eligibility policy.

Lessons and enrichment gaps:

- Mainland UK free delivery is not all GB; preserve remote/island/regional exceptions. Omit unsupported rates and item-class generalizations. Unspecified destination areas may be retained as unresolved partial coverage.
- Office, returns and registered addresses establish no showroom, pickup or stock. Locality-only evidence remains locality-only; no coordinates or postal codes guessed.
- Separate stock owners require operator allocation; cross-linked shops with the same verified owner and catalogue may be one operator with multiple premises. Never import generic marketplace logos as dealer brands.
- A branch closure or retirement plan is not business closure. Temporary HTTP401/409 is an access gap; reconcile through public first-party pages, never authentication bypass.
- Advice on external auctions and buying at external auctions are distinct from operating an auction house. Preserve unresolved current auction scope as a deferral.
- Platform facts require actual runtime assets or explicit provider attribution; developer credits and form hosts are insufficient. Retain logo-review revisit dates to avoid repeated failed asset fetches.
- Verify the current legal seller separately from its trading name and any dissolved predecessor. A named seller in current sale terms can resolve a shared family brand; related companies and representatives do not automatically need new Parties.

Lessons from the second wave (2026-11-27; apply to GB, FR and IT):

- Keyword searches saturate; **new frames** keep finding dealers: trade-association member lists (ABA, BNTA, BADA via CINOA, PBFA, SLAM, CNES), fair exhibitor lists, and above all the **client list of a web designer or platform for antiques dealers** (about 40% of those leads qualified). Crosslinks pages of live dealers mostly list societies, museums and parked domains; a platform directory such as LoveAntiques yields about 15%.
- Measure the pre-1970 share on a **spread sample or an exact census**: shop JSON feeds (Shopify `products.json`, WooCommerce store API, Squarespace `?format=json`), sitemaps with product slugs, the site's own year filter. Home pages and "vintage" labels mislead; many book dealers fail (modern firsts), coin dealers fail on bullion and new coins.
- A **dedicated new-goods section or category** counts as a breach even when it is a few items (owner's no-mix rule); a model-railway section above about 5% excludes a dealer.
- A **town-only location** was the most common blocker for otherwise qualifying UK dealers; the owner ruled on 2026-11-28 that a best-effort location is enough (see the third-wave lessons below).
- Before writing a row, run `known.py name` and check the **final redirect host**: it exposed second storefronts and mirrors (a sister site that repeats the owner's items is an alias, not a source). A native site of an operator onboarded through a hosted catalogue needs the `existingOperator` handoff on that hosted ledger; a reused location with empty roles blocks it.
- `onboard.py` must be run without `-I` (it imports a sibling module); a stored bare-host URL needs the trailing slash; UNRESOLVED area text must stay under 255 characters.
- Many sites reset the generic fetcher but answer one bounded `curl` with an ordinary browser User-Agent, the `www` host or plain HTTP; bot challenges (Cloudflare, Anubis, IONOS) are deferred, never bypassed.

Lessons from the third wave (2026-11-28; apply to GB, FR and IT):

- **Address and shipping are best-effort (owner ruling).** Missing street address, postcode or shipping terms never justify DEFERRED or EXCLUDED. Build the best first-party location: street address, else town/region plus country, else the registered office of a company the site itself names, else country only (`location(..., address_text=None, ...)` creates a country-only location; the live API accepts it, stored without `addressText` or postcode). Roles: `BUSINESS_PREMISES` when the site says the dealer trades or is based there, `REGISTERED_ADDRESS` for an imprint or registry address, `CORRESPONDENCE` only for a PO box. No email and no phone remains `CONTACT_UNPUBLISHED`; UK home country must still be evidenced first-party (phone, VAT, company number, domestic delivery), a GBP price list alone is not enough.
- Earlier "address unpublished" verdicts often missed addresses: read the **footer** (the fetcher's `text`, not `mainText`), privacy policy ("write to"), terms, FAQ and delivery pages. Shopify `/meta.json` gives the shop's city, province and country; a page title or meta description often names the town. A Companies House company is usable only when the site names it or the name, incorporation year and directors match exactly (same-name companies are common); a dissolved company named in a footer does not make the dealer a legal entity.
- A reused location needs **non-empty roles**: onboarding a second storefront under a Party whose location has empty roles is rejected; fix the owner's location with a roles-only `PATCH /v1/parties/{id}/locations/{id}` (`correction: SAME_SITE`, current `expectedRevision`).
- When a dealer's address changes, **relocate** (create the new location with `relocates`, then `PUT` the source's location-default again), do not correct in place; check every sister storefront first, since they may still publish the old address. With two active locations the single-location inventory policy no longer applies: clear the policy reference with `inventory.py --apply --source <id>` or supply first-party inventory evidence.
- Human remains (bones, skulls) are excluded regardless of age; check a sister site item by item before onboarding (antiqurio.co.uk was clean after 1,750 products).
- In a predominantly antique dealer, works by living artists are tolerated up to about 10% of items; newly made furniture, objects and reproductions follow the 5% new-goods limit. Count deceased artists and historical pieces separately before excluding: a full census halved one dealer's apparent contemporary share.
- Shopify and Wix bot-challenge `products.json` and sitemap requests after a few quick calls; measure from the HTML collection pages, or one slow worker, and use the ordinary headless browser once. A sold archive is not stock: count current items only.

