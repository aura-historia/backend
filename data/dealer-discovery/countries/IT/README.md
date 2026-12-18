# Italy dealer discovery

[Ledger](dealers.jsonl) · [Domain index](index.tsv) · [Search samples](searches.jsonl) · [Frontier](frontier.jsonl) · [Live verification](verification.json) · [Checkpoint](checkpoint.json)

## 2026-12-17 discovery

Three rounds added **9 independent sources** and verified **564 eligible sources across 560 Parties**, with **666 locations**, **436 original logos**, **444 identified platforms** and **274 delivery profiles**. The live ceiling is **635** (working range **600–690**), putting verified coverage at **88.8%**. The public map counts **555 monitored sources** with configured ingestion and Italian geography. The nine additions have empty ingestion configurations. Paid research spend was **USD 0**.

| Round | Leads | Known eligible | New eligible | Ineligible | Unresolved | Foreign | Live ceiling |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 · Regional fairs, trade directories and specialist catalogues | 213 | 112 | 6 | 69 | 23 | 3 | 620 |
| 2 · Restoration, Rome and Campania, philately and instruments | 96 | 31 | 3 | 39 | 23 | 0 | 635 |
| 3 · Sicilian and Sardinian dealers and restorers | 19 | 4 | 0 | 10 | 5 | 0 | 635 |

Across the three samples, **311 distinct candidate domains** yielded 9 additions. The ledger records 31 new exclusions and 34 new deferrals. The ceiling rose from 600 as later searches found a higher share of unknown eligible dealers than the December 10 revisit. Weighting unresolved leads at 10% eligibility and applying a 4% relative search-frame allowance to the pooled sample suggests about 638 eligible sources. The range reflects selective search results and uncertainty about shops with inaccessible or mixed stock. The final targeted sample had zero additions. The strongest remaining leads need new proof of current trade, own stock or a dated majority. [Search samples](searches.jsonl) · [Frontier](frontier.jsonl)

| Dealer | Geography | Delivery and collection |
| --- | --- | --- |
| [Millecartoline](https://www.millecartoline.com/negozio/) | Rome, Lazio. The merchant publishes conflicting civic addresses. | Worldwide shipping with a €100 free-shipping threshold, dispatch within three business days of payment and pickup by appointment in Rome. The per-order tariffs and ten-basket-item free-shipping rule are retained in the ledger. [Policy](https://www.millecartoline.com/modalita-di-spedizione/) |
| [Galleria Serrao](https://www.serraoantiques.it/shop/) | Naples showroom, postcode 80121. The geocoder did not supply an acceptable premises point. | Italy-wide courier quotes and separately arranged collection at the shop. The advertised average delivery times and packing requirements are in the ledger. [Terms](https://www.serraoantiques.it/condizioni-di-vendita/) |
| [China Art](https://www.chinaart.it/catalogo/) | Rome shop, postcode 00192. The geocoder did not supply an acceptable premises point. | Italy and unspecified neighbouring countries. Rates and collection are unverified. [Dealer FAQ](https://www.chinaart.it/contatti/) |
| [M&P Antichità](https://mepantichita.com/vetrina) | Castelverde, Rome showroom, postcode 00132, with a verified premises point. | Italy and a broader European service with unspecified countries. Rates and collection are unverified. [Dealer site](https://mepantichita.com/) |
| [Orologeria Casadei](https://www.orologeriacasadei.it/negozio/) | Rimini shop and workshop, postcode 47921. The geocoder returned multiple postcode matches. | Worldwide shipping priced at checkout and collection arranged at the shop. Native filters show 176 available pieces through the 1960s out of 348 available. [Terms](https://www.orologeriacasadei.it/termini-e-condizioni/) |
| [Saladaste](https://www.saladaste.com/it/products) | Fossano showroom and Boves registered address, with verified points for both and Piedmont inventory geography. | Insured, packed Italian and European delivery, with non-Italian destinations and rates unspecified. [Dealer site](https://www.saladaste.com/it) |
| [Chiazzese Ebanisteria Restauro](https://www.chiazzeseebanisteriarestauro.com/mobili-in-vendita/) | Palermo showroom and workshop, postcode 90145, with a verified premises point. | Dealer-arranged transport with destination and load exceptions. Rates, countries and pickup are unspecified. [Contact and terms](https://www.chiazzeseebanisteriarestauro.com/contatti/) |
| [Navona Antiquariato](https://www.navonaantiquariato.com/2023/) | Rome shop at Via Tacito 46, Lazio. The native site does not state the postcode. | Rome shop pickup by arrangement and delivery quoted for the requested destination. [Current offer](https://www.navonaantiquariato.com/2023/prodotto/amorino-mobile-in-bronzo-dorato-con-uovo-apribile-scultura-romantica-su-base-in-marmo-datata-1913/) |
| [Philaservice](https://www.philaservice.it/91-shop) | Registered address in Cava de’ Tirreni, postcode 84013, with a verified premises point. | Worldwide shipping with three fixed-price Italian services and free Italian delivery above €150. The USA and Canada start at €18. International checkout charges depend on destination and weight. Pickup is unverified. [Policy](https://www.philaservice.it/content/13-spedizioni) |

Galleria Ammendolea gained a Messina, Sicily location and an explicit business location default. Its terms and home page publish different civic numbers, so the record uses municipality and subdivision. The shipping page and order FAQ disagree on whether a standard price applies. Both observations are in the ledger and the live rate remains unspecified. Its existing Party, source and shipping profile passed readback. [Home](https://www.galleria-ammendolea.com/) · [Terms](https://www.galleria-ammendolea.com/termini-e-condizioni/) · [Shipping](https://www.galleria-ammendolea.com/spedizioni-e-pagamenti/)

The ledger confirms alternate domains for Bibliopathos and Old Paintings Online. It restores 325 December 9–10 events from the previous production onboarding, including 16 additions. Their identities, location and inventory defaults, shipping profiles and ingestion methods were checked in production. The old marketplace-only exclusions in the nested ledgers stand.

## Ownership and resumption

Follow [the current discovery skill](../../../../.agents/skills/discover-antique-dealers/SKILL.md) and [provider eligibility](../../../../docs/provider-eligibility.md). Scan all country and nested ledgers before assigning a new operator. Other-country records retain their owners. Use the Italy frontier to queue a foreign lead or a correction for another owner.

Pass explicit Italy ledger and output paths to the helpers. The [live verification](verification.json) covers the main ledger and eligible sources from nested journals. The domain index includes the main ledger and the four native sources managed under historical hosted ledgers. The shared-host exclusion and identity records remain available in [their respective hosted journals](hosted/). Match them by exact seller identity and catalogue path. A dealer with an old marketplace-only record needs a verified own catalogue and identity reconciliation before onboarding. Historical main-only snapshots and mutation audits remain available in this directory.

Existing sources may have ingestion configured by the owner. Discovery creates sources with empty ingestion configuration. All reviewed platforms, premises, delivery profiles and selected defaults are recorded with their first-party evidence and readback results.
