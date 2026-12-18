#!/usr/bin/env python3
"""Reconcile the dealer inventory policy on source location defaults (docs/geography.md).

A DEALER source asserts advertised inventory from its operator Party's active locations that can
hold stock: every location except one whose only role is CORRESPONDENCE (PO box, mail address;
owner decision 2026-11-28). One such site gets inventory at SITE granularity; several sites that
share a subdivision get SUBDIVISION, several in one country COUNTRY (#3189). Sites in several
countries, or none that can hold stock, get no policy assertion. The source's default must select
a site that can hold stock; a default on a correspondence-only site is moved to one. The default
of an operator's only source, when not a partner's, moves from another site to the operator's
business premises when it has exactly one and that site has a map point, so the profile shows
where the dealer sells (#3352). Run points.py first. Onboarding's sibling reconciliation never
makes this move: a ledger row's default must stay on one of its own reviewed sites.

Assertions carry POLICY_REFERENCE so they stay distinguishable from first-party inventory
evidence. LEGACY_REFERENCE assertions remain current where the policy asserts SITE. Only policy
assertions are ever changed; explicit evidence and partner-managed selections are never touched.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import time
from urllib.parse import urlencode

from api import AuraApi

POLICY_REFERENCE = "aura-historia:policy/dealer-inventory/v2"
LEGACY_REFERENCE = "aura-historia:policy/single-location-dealer-inventory/v1"
SITE, SUBDIVISION, COUNTRY = "SITE", "SUBDIVISION", "COUNTRY"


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
    """Active locations of a Party as {id, roles, country, subdivision} in API order."""
    found, after = [], None
    while True:
        params = {"limit": 100} | ({"after": after} if after else {})
        page = read(api, "/v1/parties/" + party_id + "/locations?" + urlencode(params))
        for item in page["items"]:
            if item["lifecycle"] == "ACTIVE":
                geography = item.get("geography") or {}
                found.append({"id": item["id"], "roles": tuple(item.get("roles") or ()),
                              "country": geography.get("country"),
                              "subdivision": geography.get("subdivision")})
        after = page.get("next")
        if not after:
            return found


def can_hold_stock(location):
    return tuple(location["roles"]) != ("CORRESPONDENCE",)


def policy_granularity(source_type, locations):
    """Return (granularity, reason) the policy asserts; granularity is None when it asserts none."""
    if source_type != "DEALER":
        return None, "NOT_DEALER"
    if not locations:
        return None, "NO_ACTIVE_LOCATION"
    stock = [location for location in locations if can_hold_stock(location)]
    if not stock:
        return None, "CORRESPONDENCE_ONLY_LOCATIONS"
    if len(stock) == 1:
        return SITE, "SINGLE_STOCK_SITE"
    countries = {location["country"] for location in stock}
    if None in countries:
        return None, "STOCK_SITE_WITHOUT_COUNTRY"
    if len(countries) > 1:
        return None, "SEVERAL_COUNTRIES"
    subdivisions = {location["subdivision"] for location in stock}
    if None not in subdivisions and len(subdivisions) == 1:
        return SUBDIVISION, "SHARED_SUBDIVISION"
    return COUNTRY, "SHARED_COUNTRY"


def premises_site(locations):
    """The operator's business premises that can hold stock when it has exactly one, else None."""
    premises = [location for location in locations
                if can_hold_stock(location) and "BUSINESS_PREMISES" in location["roles"]]
    return premises[0] if len(premises) == 1 else None


def default_site(locations):
    """Site a default should select: the first business premises that can hold stock, else the
    first site that can hold stock, else None."""
    stock = [location for location in locations if can_hold_stock(location)]
    premises = [location for location in stock if "BUSINESS_PREMISES" in location["roles"]]
    return (premises or stock or [None])[0]


def policy_evidence(granularity):
    return {"reference": POLICY_REFERENCE, "scope": "ADVERTISED_INVENTORY", "granularity": granularity}


def is_policy(inventory):
    return bool(inventory) and inventory["reference"] in (POLICY_REFERENCE, LEGACY_REFERENCE)


def asserts(inventory, granularity):
    """Whether a policy assertion already states the policy's current granularity."""
    current = inventory.get("granularity", SITE)
    if inventory["reference"] == LEGACY_REFERENCE:
        return granularity == SITE and current == SITE
    return current == granularity


def decide(source_type, locations, default, partner=False, may_move_to_premises=False):
    """Return (action, reason); action is SET, CLEAR, MOVE or None. `may_move_to_premises` says
    whether the default may move from another stock site to the operator's only premises."""
    assignment = default.get("assignment")
    inventory = (assignment or {}).get("advertisedInventory")
    if inventory and not is_policy(inventory):
        return None, "EXPLICIT_EVIDENCE"
    if assignment is None:
        return None, "NO_DEFAULT"
    if default.get("eligibility") != "ACTIVE":
        return None, "POLICY_ON_RETIRED_REFERENCE" if inventory else "RETIRED_DEFAULT"
    granularity, reason = policy_granularity(source_type, locations)
    if granularity is None:
        return ("CLEAR", "POLICY_NO_LONGER_APPLIES") if inventory else (None, reason)
    selected = next((l for l in locations if l["id"] == assignment["partyLocationId"]), None)
    if selected is None:
        return None, "DEFAULT_SELECTS_UNKNOWN_LOCATION"
    if not can_hold_stock(selected):
        return (None, "PARTNER_DEFAULT_ON_CORRESPONDENCE") if partner else ("MOVE", reason)
    if may_move_to_premises and not partner and premises_site(locations) not in (None, selected):
        return "MOVE", "PREFER_BUSINESS_PREMISES"
    if inventory and asserts(inventory, granularity):
        return None, "POLICY_CURRENT"
    return "SET", reason


def source_type(row):
    """ListingSource type a ledger row onboards; rows without one are dealers."""
    return row.get("listingSourceType", "DEALER")


def expected_inventory(api, row, ids, selected_id):
    """Advertised inventory a managed source's selected default must carry, or None. A selected
    site that cannot hold stock carries none, whatever the operator's other sites are. Only a
    dealer gets the policy assertion; other types need first-party evidence."""
    locations = active_locations(api, ids["partyId"])
    selected = next((l for l in locations if l["id"] == selected_id), None)
    if selected is not None and not can_hold_stock(selected):
        return None
    if row.get("inventoryEvidence"):
        return {"reference": row["inventoryEvidence"], "scope": "ADVERTISED_INVENTORY", "granularity": SITE}
    granularity, _ = policy_granularity(source_type(row), locations)
    return policy_evidence(granularity) if granularity else None


def same_inventory(current, expected):
    """Compare assertions, treating a legacy SITE policy assertion as the current one."""
    if current is None or expected is None:
        return current is expected
    if current["reference"] == LEGACY_REFERENCE and expected["reference"] == POLICY_REFERENCE:
        return asserts(current, expected["granularity"])
    return (current["reference"], current.get("granularity", SITE)) \
        == (expected["reference"], expected.get("granularity", SITE))


def default_path(source_id):
    return "/v1/admin/listing-sources/" + source_id + "/location-default"


def has_point(api, party_id, location_id):
    """Whether the location's selected or accepted candidate carries a premises point."""
    # Imported here: points.py builds on this module.
    from points import pinned_point
    from subdivisions import current_resolution
    return pinned_point(current_resolution(api, party_id, location_id))


def inspect(api, source, party_locations, movable_parties=frozenset()):
    source_id = source["listingSourceId"]
    party_id = source["operator"]["partyId"]
    default = read(api, default_path(source_id))
    locations = party_locations(party_id)
    partner = bool(source["operator"].get("partner"))
    action, reason = decide(source["listingSourceType"], locations, default, partner,
                            may_move_to_premises=party_id in movable_parties)
    if reason == "PREFER_BUSINESS_PREMISES" and not has_point(api, party_id, premises_site(locations)["id"]):
        action, reason = decide(source["listingSourceType"], locations, default, partner)
    granularity, _ = policy_granularity(source["listingSourceType"], locations)
    assignment = default.get("assignment") or {}
    plan = {"listingSourceId": source_id, "action": action, "reason": reason,
            "revision": default["revision"], "activeLocations": len(locations),
            "granularity": granularity if action in ("SET", "MOVE") else None}
    if action == "MOVE":
        plan["partyLocationId"] = default_site(locations)["id"]
        plan["businessAssociation"] = assignment.get("businessAssociation")
    return plan


def apply(api, plan):
    path = default_path(plan["listingSourceId"])
    evidence = policy_evidence(plan["granularity"]) if plan["action"] in ("SET", "MOVE") else None
    if plan["action"] == "MOVE":
        body = {"expectedRevision": plan["revision"], "partyLocationId": plan["partyLocationId"],
                "advertisedInventory": evidence}
        if plan.get("businessAssociation"):
            body["businessAssociation"] = plan["businessAssociation"]
        api.request("PUT", path, body)
    else:
        api.request("PATCH", path, {"expectedRevision": plan["revision"], "advertisedInventory": evidence})
    current = read(api, path)
    assignment = current.get("assignment") or {}
    if plan["action"] == "MOVE" and assignment.get("partyLocationId") != plan["partyLocationId"]:
        raise ValueError("Location default readback differs")
    if not same_inventory(assignment.get("advertisedInventory"), evidence):
        raise ValueError("Advertised inventory readback differs")


def reconcile(api, sources, party_locations, apply_changes, limit=None, workers=2, log=print,
              movable_parties=frozenset()):
    """Plan every source and, when asked, write pending changes; returns (plans, written, failures).
    Only defaults of `movable_parties` may move to their operator's premises."""
    with ThreadPoolExecutor(max_workers=workers) as executor:
        plans = list(executor.map(lambda s: inspect(api, s, party_locations, movable_parties), sources))
    pending = [p for p in plans if p["action"]]
    written, failures = Counter(), 0
    if apply_changes:
        for plan in pending[:limit]:
            try:
                apply(api, plan)
                written[plan["action"]] += 1
                log(plan["action"], plan["listingSourceId"], plan["granularity"] or "", flush=True)
            except (RuntimeError, ValueError) as error:
                failures += 1
                log("STOP", plan["listingSourceId"], error, flush=True)
                if "HTTP 401" in str(error) or "HTTP 403" in str(error):
                    break
    return plans, written, failures


def sole_source_parties(sources):
    """Operator Parties with exactly one listing source."""
    counts = Counter(source["operator"]["partyId"] for source in sources)
    return frozenset(party for party, count in counts.items() if count == 1)


def cached_locations(api):
    cache = {}

    def party_locations(party_id):
        if party_id not in cache:
            cache[party_id] = active_locations(api, party_id)
        return cache[party_id]
    return party_locations


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--credential-file")
    parser.add_argument("--apply", action="store_true", help="Write changes; default is a read-only plan")
    parser.add_argument("--source", action="append", help="Restrict to listing source IDs; repeatable")
    parser.add_argument("--party", action="append", help="Restrict to operator Party IDs; repeatable")
    parser.add_argument("--limit", type=int, default=400,
                        help="Maximum number of writes in this run (default 400: one paced batch)")
    parser.add_argument("--workers", type=int, default=2, help="Concurrent read workers")
    args = parser.parse_args()
    api = AuraApi(credential_file=args.credential_file)
    sources = api.collection("/v1/admin/listing-sources")
    movable = sole_source_parties(sources)
    if args.source:
        sources = [s for s in sources if s["listingSourceId"] in set(args.source)]
    if args.party:
        sources = [s for s in sources if s["operator"]["partyId"] in set(args.party)]
    plans, written, failures = reconcile(api, sources, cached_locations(api), args.apply,
                                         args.limit, args.workers, movable_parties=movable)
    pending = Counter(p["action"] + ":" + (p["granularity"] or "-") for p in plans if p["action"])
    left = sum(pending.values()) - sum(written.values())
    if args.apply and left > 0:
        print("LEFT", left, "changes; rerun after the queues drain", flush=True)
    print(json.dumps({"listingSources": len(plans),
                      "byReason": dict(Counter(p["reason"] for p in plans)),
                      "pending": dict(pending), "written": dict(written), "failures": failures}))
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
