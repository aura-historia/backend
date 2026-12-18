#!/usr/bin/env python3
"""Verify managed dealers or auction houses and save a dated full or incremental checkpoint."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import copy
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

from api import AuraApi, LISTING_SOURCE_TYPES, PRODUCTION, read_ledger
from inventory import (active_locations, can_hold_stock, expected_inventory, is_policy, same_inventory,
                       source_type)
from postal_subdivisions import reconciled_geography

ROOT = Path(__file__).resolve().parents[4]
LEDGER = ROOT / "data/dealer-discovery/countries/DE/dealers.jsonl"
# Default ledger per type; country agents pass their own --ledger.
LEDGERS = {"DEALER": LEDGER,
           "AUCTION_HOUSE": ROOT / "data/auction-house-discovery/countries/DE/auction-houses.jsonl"}


def now():
    return datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def value(row, field, default=None):
    return row["facts"].get(field, {}).get("value", default)


def check_identity(api, row, ids):
    source = api.request("GET", "/v1/admin/listing-sources/" + ids["listingSourceId"])
    party = api.request("GET", "/v1/admin/parties/" + ids["partyId"])
    check_identity_fields(source, party, row, ids)
    return source


def check_identity_fields(source, party, row, ids):
    require(source["operator"]["partyId"] == ids["partyId"], "Source operator differs")
    require(source.get("listingSourceType") == source_type(row), "Listing source type differs")
    check_party_fields(party, row)
    require(source["url"] == row["url"] and source["name"] == value(row, "name"),
            "Source presentation differs")
    # Discovery never enables ingestion, but the owner may enable it afterwards: record, don't assert.
    require(isinstance(source.get("ingestionMethods"), list), "Ingestion methods must be a list")
    require(source.get("platformTechnology") == value(row, "platformTechnology"),
            "Platform technology differs")
    require(source.get("image") == value(row, "logo", {}).get("url"), "Source image differs")


def check_party_fields(party, row):
    require(party["name"] == value(row, "operatorName"), "Party name differs")
    for field in ("email", "phone"):
        require(party.get("contact", {}).get(field) == value(row, field),
                "Party contact differs: " + field)


def observation_digest(row):
    fields = ("url", "facts", "backend", "ingestion", "inventoryEvidence", "collectionSiteIndex")
    raw = json.dumps({key: row.get(key) for key in fields}, sort_keys=True, ensure_ascii=False)
    return hashlib.sha256(raw.encode()).hexdigest()


def check_location(api, row, ids, index):
    location = api.request("GET", "/v1/parties/" + ids["partyId"] + "/locations/"
                           + ids["partyLocationIds"][index])
    expected = value(row, "locations", [])[index]
    require(location["partyId"] == ids["partyId"] and location["lifecycle"] == "ACTIVE",
            "Location owner or lifecycle differs")
    require(reconciled_geography(expected.get("geography"), location.get("geography")),
            "Location geography differs")
    require(set(location["roles"]) == set(expected["roles"])
            and len(location["roles"]) == len(expected["roles"]), "Location roles differ")


def policy_premises(api, party_id, assignment):
    """The selected site when the dealer inventory policy may have moved the default there: an
    active business premises, with a policy assertion or none rather than first-party evidence.
    The policy keeps it there whatever the operator later adds or becomes (a partner)."""
    inventory = assignment.get("advertisedInventory")
    if inventory and not is_policy(inventory):
        return None
    selected = assignment["partyLocationId"]
    site = next((l for l in active_locations(api, party_id) if l["id"] == selected), None)
    premises = site is not None and can_hold_stock(site) and "BUSINESS_PREMISES" in site["roles"]
    return selected if premises else None


def check_location_default(current, row, ids, inventory, premises_id=None):
    """The default selects a reviewed location, one that can hold stock when any can, or
    `premises_id` (policy_premises); and it carries the expected inventory assertion (the policy
    may move or coarsen it)."""
    expected = ids.get("partyLocationIds", [])
    assignment = current.get("assignment")
    if not expected:
        require(assignment is None, "Unexpected business location default")
        return
    moved_to_premises = bool(assignment) and premises_id is not None \
        and assignment["partyLocationId"] == premises_id
    require(assignment and (assignment["partyLocationId"] in expected or moved_to_premises)
            and current["eligibility"] == "ACTIVE", "Business location default differs")
    reviewed = value(row, "locations", [])
    if assignment["partyLocationId"] in expected:
        selected = reviewed[expected.index(assignment["partyLocationId"])]
        require(can_hold_stock(selected) or not any(map(can_hold_stock, reviewed)),
                "Location default selects a correspondence-only site although a stock site exists")
    require(same_inventory(assignment.get("advertisedInventory"), inventory),
            "Advertised inventory assertion differs")


def shipping_terms(row, ids):
    terms = copy.deepcopy(value(row, "shippingTerms"))
    index = row.get("collectionSiteIndex")
    # These three initial observations predate the explicit index field.
    if index is None and row["domain"] in {"antik-heymann.de", "antik-im-hof.de", "vintage-antik.shop"}:
        index = 0
    if terms and index is not None:
        terms["collection"]["site"] = {
            "kind": "PARTY_LOCATION", "party_location_id": ids["partyLocationIds"][index]}
    return terms


def normalized_shipping_terms(terms):
    normalized = copy.deepcopy(terms)
    shipping = normalized.get("shipping")
    if shipping and shipping["kind"] == "COVERAGE":
        for zone in shipping["coverage"]["zones"]:
            for service in zone["services"]:
                features = service["features"]
                require(isinstance(features, list)
                        and all(isinstance(feature, str) for feature in features)
                        and len(features) == len(set(features)), "Invalid delivery feature set")
                # shipping-core persists features as a set; geographic zones stay ordered.
                service["features"] = sorted(features)
    return normalized


def check_profile(api, row, ids):
    profile = api.request("GET", "/v1/listing-sources/" + ids["listingSourceId"]
                          + "/shipping-profiles/" + ids["shippingProfileId"])
    require(profile["lifecycle"] == "ACTIVE", "Delivery profile is not active")
    require(profile["content"]["attributedPartyId"] == ids["partyId"],
            "Delivery profile attribution differs")
    require(normalized_shipping_terms(profile["content"]["terms"])
            == normalized_shipping_terms(shipping_terms(row, ids)), "Delivery terms differ")


def check_shipping_default(current, ids):
    require(current.get("shippingProfileId") == ids.get("shippingProfileId"),
            "Shipping default differs")
    if ids.get("shippingProfileId"):
        require(current["eligibility"] == "ACTIVE", "Shipping default is not active")


def verify_dealer(api, row):
    ids = row["backend"]
    source = check_identity(api, row, ids)
    locations = ids.get("partyLocationIds", [])
    require(len(locations) == len(value(row, "locations", [])), "Incomplete location IDs")
    for index in range(len(locations)):
        check_location(api, row, ids, index)
    current_default = api.request("GET", "/v1/admin/listing-sources/"
                                  + ids["listingSourceId"] + "/location-default")
    selected = (current_default.get("assignment") or {}).get("partyLocationId")
    premises = policy_premises(api, ids["partyId"], current_default["assignment"]) \
        if selected and selected not in locations else None
    check_location_default(current_default, row, ids, expected_inventory(api, row, ids, selected), premises)
    default = api.request("GET", "/v1/listing-sources/" + ids["listingSourceId"] + "/shipping-default")
    require(bool(ids.get("shippingProfileId")) == bool(value(row, "shippingTerms")),
            "Delivery observation and profile presence differ")
    if ids.get("shippingProfileId"):
        check_profile(api, row, ids)
    check_shipping_default(default, ids)
    return {"domain": row["domain"], "listingSourceId": ids["listingSourceId"],
            "partyId": ids["partyId"], "locations": len(locations),
            "listingSourceType": source["listingSourceType"],
            "logo": bool(source.get("image")), "platform": source.get("platformTechnology"),
            "deliveryProfile": bool(ids.get("shippingProfileId")),
            "ingestionMethods": sorted(source["ingestionMethods"]),
            "verified": True, "verifiedAt": now(), "observationDigest": observation_digest(row)}


def verify_snapshots(added, parties, sources):
    party_by_id = {p["partyId"]: p for p in parties}
    source_by_id = {s["listingSourceId"]: s for s in sources}
    for row in added:
        ids = row["backend"]
        require(ids["partyId"] in party_by_id, "Managed Party missing from snapshot")
        require(ids["listingSourceId"] in source_by_id, "Managed source missing from snapshot")
        summary = source_by_id[ids["listingSourceId"]]
        source = summary | {"url": summary["presentation"].get("url"),
                            "image": summary["presentation"].get("image")}
        check_identity_fields(source, party_by_id[ids["partyId"]], row, ids)


def verify_with_baseline(api, added, baseline):
    cached = {r["domain"]: r for r in baseline.get("dealers", [])}
    changed = [r for r in added if cached.get(r["domain"], {}).get("observationDigest")
               != observation_digest(r)]
    with ThreadPoolExecutor(max_workers=3) as executor:
        fresh = list(executor.map(lambda row: verify_dealer(api, row), changed))
    cached.update({r["domain"]: r for r in fresh})
    results = [cached[r["domain"]] for r in added]
    require(all(r.get("verified") and r.get("verifiedAt") for r in results),
            "Baseline contains incomplete verification records")
    return results, len(fresh)


def require_ledger_type(ledger, listing_source_type):
    """A ledger holds one ListingSource type; a row of another type fails closed."""
    require(all(source_type(row) == listing_source_type for row in ledger.values()),
            "Ledger rows must all be of type " + listing_source_type)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", required=True, help="Checkpoint label")
    parser.add_argument("--listing-source-type", choices=LISTING_SOURCE_TYPES, default="DEALER",
                        help="Type every row of the ledger onboards (default DEALER)")
    parser.add_argument("--ledger", type=Path, help="Default: the type's DE ledger")
    parser.add_argument("--output", type=Path, help="Default: verification.json beside the type's DE ledger")
    parser.add_argument("--credential-file")
    parser.add_argument("--incremental", action="store_true",
                        help="Reuse unchanged location/profile checks; keep their original verification dates")
    parser.add_argument("--paid-data-spend-usd", type=float, required=True,
                        help="Actual cumulative paid data spend, explicitly supplied")
    args = parser.parse_args()
    require(args.paid_data_spend_usd >= 0, "Spend cannot be negative")
    args.ledger = args.ledger or LEDGERS[args.listing_source_type]
    args.output = args.output or LEDGERS[args.listing_source_type].parent / "verification.json"
    ledger = read_ledger(args.ledger)
    require_ledger_type(ledger, args.listing_source_type)
    api = AuraApi(credential_file=args.credential_file)
    parties = api.collection("/v1/admin/parties")
    sources = api.collection("/v1/admin/listing-sources")
    added = [r for r in ledger.values() if r["status"] == "ADDED"]
    verify_snapshots(added, parties, sources)
    baseline = {}
    if args.incremental:
        baseline = json.loads(args.output.read_text(encoding="utf-8"))
        require(baseline["environment"] == PRODUCTION, "Baseline environment differs")
    results, checked = verify_with_baseline(api, added, baseline)
    live_methods = {s["listingSourceId"]: sorted(s.get("ingestionMethods") or []) for s in sources}
    for result in results:  # reused baseline records carry the methods of their own run
        result["ingestionMethods"] = live_methods[result["listingSourceId"]]
    counts = {"parties": len({r["partyId"] for r in results}), "listingSources": len(results),
              "locations": len({location for row in added
                                for location in row["backend"].get("partyLocationIds", [])}),
              "logos": sum(r["logo"] for r in results),
              "identifiedPlatforms": sum(bool(r["platform"]) for r in results),
              "deliveryProfiles": sum(r["deliveryProfile"] for r in results),
              "emptyIngestionMethods": sum(not r["ingestionMethods"] for r in results),
              "ingestionConfigured": sum(bool(r["ingestionMethods"]) for r in results),
              "excluded": sum(r["status"] == "EXCLUDED" for r in ledger.values()),
              "deferred": sum(r["status"] == "DEFERRED" for r in ledger.values())}
    timestamp = now()
    summary = {"run": args.run, "listingSourceType": args.listing_source_type, "verifiedAt": timestamp,
               "scope": "INCREMENTAL" if args.incremental else "FULL", "environment": PRODUCTION,
               "fullVerifiedAt": baseline.get("fullVerifiedAt", baseline.get("verifiedAt"))
               if args.incremental else timestamp,
               "dealersCheckedThisRun": checked, "dealersReused": len(results) - checked,
               "counts": counts, "environmentCounts": {"parties": len(parties), "listingSources": len(sources)},
               "paidDataSpendUsd": args.paid_data_spend_usd,
               "checks": ["Live managed Party contacts and ownership match reviewed evidence",
                          "Location/default/profile readbacks dated individually; unchanged observations may reuse prior checks",
                          "Live ingestion methods recorded per dealer (discovery never enables them); platform metadata independent",
                          "Profile terms and active defaults match reviewed observations",
                          "Inventory inheritance has explicit evidence or, for dealers, the dealer inventory policy"],
               "dealers": results}
    temporary = args.output.with_suffix(".json.tmp")
    temporary.write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    temporary.replace(args.output)
    print(json.dumps(counts))


if __name__ == "__main__":
    main()
