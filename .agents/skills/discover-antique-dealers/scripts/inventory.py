#!/usr/bin/env python3
"""Reconcile the single-location dealer inventory policy on source location defaults.

A DEALER source whose operator Party has exactly one active location, and whose active
default selects that location, also asserts advertised inventory there. The assertion
carries POLICY_REFERENCE so it stays distinguishable from first-party inventory evidence.
Only policy assertions are ever removed; explicit evidence is never changed.
A location whose only role is CORRESPONDENCE (PO box, mail address) establishes no stock: the policy never asserts
inventory there (owner decision 2026-11-28).
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import time
from urllib.parse import urlencode

from api import AuraApi

POLICY_REFERENCE = "aura-historia:policy/single-location-dealer-inventory/v1"
POLICY_EVIDENCE = {"reference": POLICY_REFERENCE, "scope": "ADVERTISED_INVENTORY"}


def read(api, path, attempts=4):
    """GET with bounded backoff on temporary unavailability; writes are never retried."""
    for attempt in range(attempts):
        try:
            return api.request("GET", path)
        except RuntimeError as error:
            if "HTTP 503" not in str(error) or attempt == attempts - 1:
                raise
            time.sleep(2 ** attempt)


def active_locations(api, party_id):
    """Active locations of a Party as (id, roles) pairs."""
    found, after = [], None
    while True:
        params = {"limit": 100} | ({"after": after} if after else {})
        page = read(api, "/v1/parties/" + party_id + "/locations?" + urlencode(params))
        found.extend((item["id"], tuple(item.get("roles") or ())) for item in page["items"]
                     if item["lifecycle"] == "ACTIVE")
        after = page.get("next")
        if not after:
            return found


def active_location_ids(api, party_id):
    return [location_id for location_id, _ in active_locations(api, party_id)]


def mail_only_ids(locations):
    """Ids of locations whose only role is CORRESPONDENCE."""
    return {location_id for location_id, roles in locations if tuple(roles) == ("CORRESPONDENCE",)}


def qualifies(source_type, location_ids, default, mail_only=()):
    assignment = default.get("assignment")
    return (source_type == "DEALER" and len(location_ids) == 1 and assignment is not None
            and assignment["partyLocationId"] == location_ids[0]
            and location_ids[0] not in mail_only
            and default.get("eligibility") == "ACTIVE")


def decide(source_type, location_ids, default, mail_only=()):
    """Return (action, reason); action is SET, CLEAR or None."""
    assignment = default.get("assignment")
    inventory = (assignment or {}).get("advertisedInventory")
    eligible = qualifies(source_type, location_ids, default, mail_only)
    if inventory and inventory["reference"] != POLICY_REFERENCE:
        return None, "EXPLICIT_EVIDENCE"
    if inventory:
        if eligible:
            return None, "POLICY_CURRENT"
        if default.get("eligibility") != "ACTIVE":
            return None, "POLICY_ON_RETIRED_REFERENCE"
        return "CLEAR", "POLICY_NO_LONGER_APPLIES"
    if eligible:
        return "SET", "SINGLE_LOCATION_DEALER"
    if source_type != "DEALER":
        return None, "NOT_DEALER"
    if assignment is None:
        return None, "NO_DEFAULT"
    if default.get("eligibility") != "ACTIVE":
        return None, "RETIRED_DEFAULT"
    if not location_ids:
        return None, "NO_ACTIVE_LOCATION"
    if len(location_ids) > 1:
        return None, "MULTIPLE_LOCATIONS"
    if location_ids[0] in mail_only:
        return None, "CORRESPONDENCE_ONLY_LOCATION"
    return None, "DEFAULT_SELECTS_OTHER_LOCATION"


def expected_inventory_reference(api, row, ids):
    """Inventory reference a managed dealer's selected default must carry, or None."""
    if row.get("inventoryEvidence"):
        return row["inventoryEvidence"]
    selected = ids.get("partyLocationIds", [])[:1]
    active = active_locations(api, ids["partyId"])
    if selected and [location_id for location_id, _ in active] == selected \
            and selected[0] not in mail_only_ids(active):
        return POLICY_REFERENCE
    return None


def default_path(source_id):
    return "/v1/admin/listing-sources/" + source_id + "/location-default"


def inspect(api, source, party_locations):
    source_id = source["listingSourceId"]
    default = read(api, default_path(source_id))
    locations = party_locations(source["operator"]["partyId"])
    ids = [location_id for location_id, _ in locations]
    action, reason = decide(source["listingSourceType"], ids, default, mail_only_ids(locations))
    return {"listingSourceId": source_id, "action": action, "reason": reason,
            "revision": default["revision"], "activeLocations": len(ids)}


def apply(api, plan):
    path = default_path(plan["listingSourceId"])
    evidence = POLICY_EVIDENCE if plan["action"] == "SET" else None
    api.request("PATCH", path, {"expectedRevision": plan["revision"], "advertisedInventory": evidence})
    current = read(api, path)
    inventory = (current.get("assignment") or {}).get("advertisedInventory")
    if inventory != evidence:
        raise ValueError("Advertised inventory readback differs")


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--credential-file")
    parser.add_argument("--apply", action="store_true", help="Write changes; default is a read-only plan")
    parser.add_argument("--source", action="append", help="Restrict to listing source IDs; repeatable")
    parser.add_argument("--limit", type=int, help="Maximum number of writes in this run")
    parser.add_argument("--workers", type=int, default=2, help="Concurrent read workers")
    args = parser.parse_args()
    api = AuraApi(credential_file=args.credential_file)
    sources = api.collection("/v1/admin/listing-sources")
    if args.source:
        sources = [s for s in sources if s["listingSourceId"] in set(args.source)]
    cache = {}

    def party_locations(party_id):
        if party_id not in cache:
            cache[party_id] = active_locations(api, party_id)
        return cache[party_id]

    with ThreadPoolExecutor(max_workers=args.workers) as executor:
        plans = list(executor.map(lambda s: inspect(api, s, party_locations), sources))
    pending = [p for p in plans if p["action"]]
    written, failures = Counter(), 0
    if args.apply:
        for plan in pending[:args.limit]:
            try:
                apply(api, plan)
                written[plan["action"]] += 1
                print(plan["action"], plan["listingSourceId"], flush=True)
            except (RuntimeError, ValueError) as error:
                failures += 1
                print("STOP", plan["listingSourceId"], error, flush=True)
                if "HTTP 401" in str(error) or "HTTP 403" in str(error):
                    break
    print(json.dumps({"listingSources": len(plans),
                      "byReason": dict(Counter(p["reason"] for p in plans)),
                      "byActiveLocations": dict(Counter(min(p["activeLocations"], 2) for p in plans)),
                      "pending": dict(Counter(p["action"] for p in pending)),
                      "written": dict(written), "failures": failures}))
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
