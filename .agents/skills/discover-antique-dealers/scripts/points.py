#!/usr/bin/env python3
"""Select geocoded points for dealer and auction house sites by rule (#3352, docs/geography.md).

The PRECISION_FIRST_V1 policy accepts only country and subdivision for a Party location, even
from a unique premises candidate, so a point needs a candidate selection. This reconciler makes
that selection for an active site of a non-partner DEALER or AUCTION_HOUSE operator that can
hold stock (every site except one whose only role is CORRESPONDENCE), when the site has no submitted position and
no reviewed selection, and exactly one candidate carries the submitted postal code (a US ZIP+4 counts
as its ZIP) and is acceptable at PREMISES precision. Everything else is reported and left for review.

Selection reuses the retained evidence, so it costs no provider call. It re-derives the listing
geography of every source whose inventory sits at the site and reindexes those listings: run
bulk changes in batches of at most 400 selections, waiting between batches until the
listing-geography work and the OpenSearch queue have drained. Read-only by default; --apply
writes, --party and --limit bound a run.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import time

from api import AuraApi, LISTING_SOURCE_TYPES
from inventory import can_hold_stock, read
from subdivisions import current_resolution, locations_path, party_locations, resolution_path

SELECT = "UNIQUE_POSTAL_MATCH"


def postal(country, code):
    """Postal code compared without spaces, hyphens or case, a US ZIP+4 as its ZIP; None when
    absent."""
    key = "".join((code or "").replace("-", " ").split()).upper() or None
    return key[:5] if key and country == "US" else key


def premises(candidate):
    return bool(candidate) and (candidate.get("position") or {}).get("precision") == "PREMISES"


def candidate_at(resolution, index):
    return next((c for c in resolution["candidates"] if c["index"] == index), None) \
        if index is not None else None


def pinned_point(resolution):
    """Whether the selected, else the accepted, candidate carries a premises point."""
    if not resolution:
        return False
    index = resolution.get("selectedCandidateIndex")
    return premises(candidate_at(resolution, resolution.get("acceptedCandidateIndex") if index is None else index))


def decide(location, resolution):
    """Return (candidate index to select or None, reason)."""
    if location["lifecycle"] != "ACTIVE":
        return None, "NOT_ACTIVE"
    if not can_hold_stock({"roles": tuple(location.get("roles") or ())}):
        return None, "CORRESPONDENCE_ONLY"
    if location.get("position"):
        return None, "SUBMITTED_POSITION"
    if resolution is None:
        return None, "NO_RESOLUTION"
    if resolution["status"] not in ("ACCEPTED", "AMBIGUOUS"):
        return None, resolution["status"]
    if resolution.get("selectedCandidateIndex") is not None:
        return None, "REVIEWED"
    if pinned_point(resolution):
        return None, "POINT_ACCEPTED"
    geography = location.get("geography") or {}
    submitted = postal(geography.get("country"), geography.get("postalCode"))
    if not submitted:
        return None, "NO_SUBMITTED_POSTAL_CODE"
    matches = [c for c in resolution["candidates"] if postal(geography.get("country"),
                                               (c.get("geography") or {}).get("postalCode")) == submitted]
    if not matches:
        return None, "NO_POSTAL_MATCH"
    if len(matches) > 1:
        return None, "SEVERAL_POSTAL_MATCHES"
    if not (matches[0]["acceptable"] and premises(matches[0])):
        return None, "MATCH_NOT_PREMISES"
    return matches[0]["index"], SELECT


def inspect(api, location):
    resolution = current_resolution(api, location["partyId"], location["id"]) \
        if location["lifecycle"] == "ACTIVE" else None
    index, reason = decide(location, resolution)
    plan = {"partyId": location["partyId"], "partyLocationId": location["id"],
            "country": (location.get("geography") or {}).get("country"), "reason": reason,
            "candidateIndex": index}
    if index is not None:
        plan.update(resolutionId=resolution["resolutionId"], generation=resolution["generation"])
    return plan


def apply(api, plan):
    """Re-read and re-decide, then select the planned candidate and read the selection back."""
    path = locations_path(plan["partyId"]) + "/" + plan["partyLocationId"]
    location = read(api, path)
    resolution = current_resolution(api, plan["partyId"], plan["partyLocationId"])
    index, _ = decide(location, resolution)
    if index != plan["candidateIndex"] or (resolution["resolutionId"], resolution["generation"]) \
            != (plan["resolutionId"], plan["generation"]):
        raise ValueError("Location or resolution changed since planning; rerun the plan")
    selection = resolution_path(plan["partyId"], plan["partyLocationId"]) + "/accept-candidate"
    api.request("POST", selection, {"expectedRevision": location["revision"],
                                    "resolutionId": resolution["resolutionId"],
                                    "generation": resolution["generation"], "candidateIndex": index})
    selected = (current_resolution(api, plan["partyId"], plan["partyLocationId"]) or {}).get("selectedCandidateIndex")
    if selected != index:
        raise ValueError("Candidate selection readback differs")


def discovery_parties(sources):
    """Operator Parties of DEALER and AUCTION_HOUSE sources, without any Party one of its sources
    reports as a partner (a source created in this run does not carry the flag)."""
    partners = {s["operator"]["partyId"] for s in sources if s["operator"].get("partner")}
    return sorted({s["operator"]["partyId"] for s in sources
                   if s["listingSourceType"] in LISTING_SOURCE_TYPES} - partners)


def plan_parties(api, parties, workers=4):
    with ThreadPoolExecutor(max_workers=workers) as executor:
        locations = [location for found in executor.map(lambda p: party_locations(api, p), parties)
                     for location in found]
        return list(executor.map(lambda location: inspect(api, location), locations))


def write(api, plans, limit=None, pause=0.0, log=print):
    """Select every planned candidate up to `limit`; returns (written, failures)."""
    written, failures = 0, 0
    for plan in [p for p in plans if p["candidateIndex"] is not None][:limit]:
        try:
            apply(api, plan)
            written += 1
            plan["written"] = True
            log("SELECT", plan["partyLocationId"], plan["country"] or "", flush=True)
        except (RuntimeError, ValueError) as error:
            failures += 1
            plan["error"] = str(error)
            log("STOP", plan["partyLocationId"], error, flush=True)
            if "HTTP 401" in str(error) or "HTTP 403" in str(error):
                break
        time.sleep(pause)
    return written, failures


def settle(api, parties, timeout, poll=5.0):
    """Plans for `parties` once no site waits for a PENDING resolution, or the last plans at
    `timeout`. A failed resolution is retried by the worker; rerun the reconciler for it."""
    deadline = time.monotonic() + timeout
    while True:
        plans = plan_parties(api, parties)
        if not any(p["reason"] == "PENDING" for p in plans) or time.monotonic() >= deadline:
            return plans
        time.sleep(poll)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--credential-file")
    parser.add_argument("--apply", action="store_true", help="Write changes; default is a read-only plan")
    parser.add_argument("--party", action="append", help="Restrict to Party IDs; repeatable")
    parser.add_argument("--limit", type=int, default=400,
                        help="Maximum number of selections in this run (default 400: one paced batch)")
    parser.add_argument("--workers", type=int, default=4, help="Concurrent read workers")
    parser.add_argument("--pause", type=float, default=1.0, help="Seconds between selections")
    parser.add_argument("--report", help="Write every plan and outcome as JSON lines to this file")
    args = parser.parse_args()
    api = AuraApi(credential_file=args.credential_file)
    parties = discovery_parties(api.collection("/v1/admin/listing-sources"))
    if args.party:
        ignored = sorted(set(args.party) - set(parties))
        if ignored:
            print("IGNORED partner, platform or unknown Parties:", " ".join(ignored), flush=True)
        parties = [p for p in parties if p in set(args.party)]
    plans = plan_parties(api, parties, args.workers)
    written, failures = 0, 0
    try:
        if args.apply:
            written, failures = write(api, plans, args.limit, args.pause)
    finally:
        if args.report:
            with open(args.report, "w", encoding="utf-8") as stream:
                for plan in plans:
                    stream.write(json.dumps(plan, ensure_ascii=False) + "\n")
    by_country = {}
    for plan in plans:
        by_country.setdefault(plan["country"] or "", Counter())[plan["reason"]] += 1
    pending = sum(1 for p in plans if p["candidateIndex"] is not None)
    if args.apply and pending - written > 0:
        print("LEFT", pending - written, "selections; rerun after the queues drain", flush=True)
    print(json.dumps({"parties": len(parties), "locations": len(plans),
                      "byCountry": {k: dict(v) for k, v in sorted(by_country.items())},
                      "pending": pending,
                      "written": written, "failures": failures}))
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
