# Auction house onboarding API notes

The [dealer API notes](../../discover-antique-dealers/references/api.md) apply unchanged:
credentials and scopes, sources, Parties, locations, location defaults, `SHIP_TERMS_V1` shipping
profiles and defaults, and coverage estimates. Recheck `docs/swagger.yaml`, `docs/geography.md`
and `docs/shipping.md` if contracts change. These notes hold only what differs.

- `POST /v1/admin/listing-sources` with `listingSourceType: "AUCTION_HOUSE"`; `url` is the lot
  catalogue on the host that carries the lot pages. Always `ingestionConfiguration: []`. The type
  is descriptive: it does not create Auctions, enable ingestion or affect listing validation.
  `PATCH` can reclassify a source's type; never reclassify a source owned by another ledger.
- `PUT /v1/admin/listing-sources/{id}/location-default`: `businessAssociation` as for dealers.
  The `aura-historia:policy/dealer-inventory/v2` assertion is for `DEALER` sources only; an
  auction house carries `advertisedInventory` only with the first-party `reference` that states
  where the lots are viewed and collected (`scope: ADVERTISED_INVENTORY`, `granularity: SITE`).
  Without it, the house's lots inherit no geography from the default.
- A public profile pins a point only for a `BUSINESS_PREMISES` site of an auction house, never
  its warehouse or registered address (`docs/geography.md`).
- Shipping actors (`arranger`, `performer`) are `{"kind": "LISTING_SOURCE"}`, `{"kind": "BUYER"}`
  or a Party. Leave `performer` null for an unnamed shipping partner; never create a Party for a
  carrier. A recommended shipper that quotes the buyer directly makes delivery available on
  request, not an on-request price of the house.
- `PUT /v1/admin/listing-source-estimates/{country}` with
  `{"estimatedEligible":{"dealers":D,"auctionHouses":A},"note":"…"}`. Omitting `dealers` unsets
  the dealer estimate: resend its live value. `DELETE
  /v1/admin/listing-source-estimates/{country}/AUCTION_HOUSE` removes only the auction house
  estimate.

```sh
python3 .agents/skills/discover-antique-dealers/scripts/api.py request GET '/v1/admin/listing-sources?listingSourceType=AUCTION_HOUSE&size=100'
python3 .agents/skills/discover-antique-dealers/scripts/api.py audit data/auction-house-discovery/countries/DE/auction-houses.jsonl
```
