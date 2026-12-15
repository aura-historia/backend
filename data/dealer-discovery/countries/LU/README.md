# Luxembourg antique dealer discovery

The 13–14 December 2026 run added and verified 16 independent dealers, including four
from the reopened searches. That is 94% of the published ceiling of 17, with an estimated
range of 16–19. The two ledgers contain 20 exclusions and 20 deferrals. The frontier
records additional hosted accounts, legacy leads and cross-border referrals. Paid
research data spend was USD 0.

| Scope | Evidence ledger | Index | Live readback |
| --- | --- | --- | --- |
| Own sites | [Ledger](dealers.jsonl) | [Index](index.tsv) | [Verification](verification.json) |
| Momoyama Gallery's exact Trocadero store | [Ledger](hosted/momoyama/dealers.jsonl) | [Index](hosted/momoyama/index.tsv) | [Verification](hosted/momoyama/verification.json) |

Both ledgers are required for national totals. The Momoyama entry owns the exact merchant
catalogue. The Trocadero marketplace root remains outside Luxembourg ownership.

## Market estimate

| Round | Cumulative verified dealers | Ceiling | Range | Basis |
| --- | ---: | ---: | --- | --- |
| Initial survey and first native shops | 3 | 14 | 10–18 | STATEC's historical cohort and early French, German and English searches |
| Specialist and design catalogues | 7 | 13 | 11–16 | Fair and marketplace overlap, auctions, modern stock and a Belgian operator referral |
| Dealer-site and geographic follow-ups | 9 | 13 | 11–16 | Decker's current catalogue and Nostalgie's sampled historical stock |
| Direct and hosted confirmation, final checks | 12 | 13 | 12–16 | In Tempo, L’Atelier Anne-Marie Frère and Momoyama Gallery added; final stock and auction checks produced deferrals and exclusions |
| Reopened specialist and marketplace search | 13 | 16 | 14–19 | Horlogerie Hansen added. Historical painting and collectibles leads indicated additional dealers outside the original sources. |
| Exhibitor and dealer catalogue verification | 15 | 16 | 15–19 | Crouzet Fine Art and LMA SARL added. These three additions establish the new lower bound. |
| Expanded stock and merchant checks | 15 | 16 | 15–19 | Further native, Etsy and 1stDibs checks found stock-age and operator gaps. |
| Faience, specialist shops and exact hosted catalogues | 16 | 17 | 16–19 | Maison Margo qualified with 76 explicitly dated historical pieces among 103 available items. |
| Professional fairs, specialist stock and operator checks | 16 | 17 | 16–19 | Brocante Anno Tubak and Antiques Trade Gallery remain credible leads requiring new sales or operator evidence. |

The historical STATEC code 47.791 listed 20 entities in 2018 and 16 in 2020. The cohort
includes an auction operator and stale names and omits specialist sellers under other
codes. The 2026 fair catalogue corroborated three reviewed Luxembourg dealer identities
or premises, several of which were already known, and uncovered a further name without
current stock evidence. The four named Proantic Luxembourg accounts provided two
onboarded native dealers, one operator/auction deferral and one empty catalogue.
All three Luxembourg AbeBooks sellers had predominantly modern stock. A 204-row
Delcampe country sample contained ten professional flags and produced no verified local
professional seller. A separate EXPHIMO exhibitor lookup found one local professional
whose own catalogue had 210 auction entries and seven fixed-price offers.
[STATEC 2018](https://statistiques.public.lu/dam-assets/catalogue-publications/repertoire/2018/repertoire-entreprises-18.pdf#page=231),
[STATEC 2020](https://statistiques.public.lu/dam-assets/catalogue-publications/repertoire/2020/repertoire-entreprises-20.pdf#page=234),
[2026 fair](https://www.antiquaires.lu/fr/),
[Proantic](https://www.proantic.com/en/antiquaires.php?page=728&paysfiltre=33),
[AbeBooks](https://www.abebooks.com/booksellers/country/lux/luxembourg),
[EXPHIMO](https://philcolux.lu/2019/Depliant2019.pdf#page=33).

The reopened search added an antique clock specialist in Born, an Old Master paintings
dealer with Luxembourg correspondence, and a historical collectibles dealer in Wemperhardt.
Specialist jewellery and marketplace checks identified a verified Luxembourg operator
with predominantly later jewellery, a historical 1stDibs storefront that now redirects,
and two active Etsy shops with unresolved stock age and operator identity.
[Horlogerie Hansen](https://www.horlogeriehansen.com/),
[Crouzet Fine Art](https://www.crouzetfineart.com/en/old-paintings.html),
[LMA SARL](https://www.lux-military-antiques.com/en/about-us/legal-notice.htm),
[European Vintage Jewelry](https://www.europeanvintagejewelry.com/112-shop).

The [frontier](frontier.jsonl) records the remaining opportunities. Brocante Anno Tubak
advertises toys made up to 1970 and publishes a 2026 market calendar. Its older
illustrated examples have no current availability evidence. Antiques Trade Gallery has
current period offers and shares contact information with Lux-Auction. Its contracting
and sales boundaries remain unresolved. China Collection has 134 purchasable items,
with at most 66 supported as pre-1970 before considering two undated carvings. Further
review also found an untagged stand whose date may refer to a reissued design.
Le Musée Chez Soi had 15 clearly historical items among 65 public offers. ROB Vintage's
exact Pamono shop had seven clearly pre-1970, 18 later and two without production dates
among 27 priced items.
[Anno Tubak](http://threemar.webplaza.lu/AnnoTubak/toys.html),
[Antiques Trade Gallery](https://www.antiquestradegallery.com/en/about-us/),
[China Collection](https://china.lu/fr/nos-engagements-et-nos-services-45),
[Le Musée Chez Soi](https://letzshop.lu/fr/vendors/le-musee-chez-soi),
[ROB Vintage](https://www.pamono.eu/dealers/rob-vintage).

Further checks of municipal market listings, antique and design fair rosters, the
Ministry's antiques expert list, classifieds and specialist catalogues yielded no
additional verified operator. The working estimate retains room for a dealer among
offline stalls or unresolved public leads.

## Shipping and geography

All 16 sources were read back with empty ingestion. The public coverage endpoint
returned the ceiling of 17 and zero monitored Luxembourg dealers at verification time.
The discovery tally counts onboarded sources by verified business home. The public
coverage numerator counts sources with a configured ingestion method.
[Public coverage](https://api.aura-historia.com/v1/listing-sources/coverage).

Nine verified shipping profiles include five independently advertised collection options.
Destination gaps, item-specific tariffs and ambiguous availability remain explicit in the
ledgers. Oddhaus Vintage's active US suspension takes precedence over its parcel tariff
tables. LMA SARL advertises tracked parcel delivery with rates calculated by destination.
Its delivery countries, dispatch origin and collection eligibility remain unresolved.
Maison Margo advertises European parcel delivery and appointment pickup at its Bonnevoie
showroom. Its published delivery terms give no exhaustive country list, rates or
dispatch origin.
Antiquités Garrel's Clervaux collection is separate from its Luxembourg City
premises, and the Fireplace Bank's advertised Ex Works collection is located only at
country level.

Nineteen active locations were verified, with eleven premises-precision geocoding
selections and one point from the Luxembourg cadastre. The latter is the entrance of
LMA SARL's published Wemperhardt business address. Crouzet's Luxembourg PO box is
correspondence only, with no attributed stock or pickup site. Maison Margo's returns
address is correspondence only. Its showroom and pickup geography are recorded at
Bonnevoie neighbourhood level. The remaining records
without premises points preserve the published geography for Garrel's Clervaux
collection, Luxvintage, Formaforma's southern Belgian showroom and Momoyama Gallery.
Formaforma's Belgian premises and Luxembourg registered address prevent a single-country
inventory default. Government address records resolved the competing Bourglinster
postcodes for Decker. The Fireplace Bank's affiliated Belgian showroom belongs to a
separately named operator and is queued to the Belgian ledger owner.
[Wemperhardt address](https://map.geoportail.lu/addresses/Wemperhardt/Op%20der%20Haart/28/?lang=de),
[Maison Margo showroom](https://maisonmargo.lu/pages/contact),
[Maison Margo returns policy](https://maisonmargo.lu/policies/refund-policy).
