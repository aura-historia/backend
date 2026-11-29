#!/usr/bin/env python3
"""Reconcile top-level ISO 3166-2 subdivisions of active Party locations (#3187).

A location in a covered country without a subdivision gets the one its submitted postal code
derives (postal_subdivisions.py). Without a submitted postal code, the postal codes of the
location's geocoding candidates in the same country are used when they all derive the same
subdivision. A finer code such as FR-75C moves to its top-level parent (FR-IDF), so each
country keeps one level. Ambiguous or unrecognised postcodes are skipped and reported, and an
asserted subdivision is never overwritten by a derived one.

Writes go through the location-management API with revision checks, so listing geography and
search pick them up. A changed assertion starts a new geocoding resolution; a reviewed
candidate selection is re-applied to the candidate with the same position once the new
resolution has candidates. Read-only by default; --apply writes, --limit bounds a run.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import sys
import time
from urllib.parse import urlencode

from api import AuraApi
from inventory import read
from postal_subdivisions import derive, postal_key, table


def locations_path(party_id):
    return "/v1/parties/" + party_id + "/locations"


def resolution_path(party_id, location_id):
    return "/v1/admin/parties/" + party_id + "/locations/" + location_id + "/resolution"


def party_locations(api, party_id):
    found, after = [], None
    while True:
        params = {"limit": 100} | ({"after": after} if after else {})
        page = read(api, locations_path(party_id) + "?" + urlencode(params))
        found.extend(page["items"])
        after = page.get("next")
        if not after:
            return found


def candidate_subdivision(resolution, country):
    """The one subdivision every same-country candidate postal code derives, else None."""
    derived = {derive(country, c["geography"]["postalCode"]) for c in (resolution or {}).get("candidates", [])
               if (c.get("geography") or {}).get("country") == country
               and (c.get("geography") or {}).get("postalCode")}
    if len(derived) == 1 and None not in derived:
        return derived.pop(), None
    return None, "CANDIDATES_DISAGREE" if derived else "NO_POSTAL_CODE"


def decide(geography, resolution):
    """Return (subdivision to assert or None, reason)."""
    country = (geography or {}).get("country")
    if country not in table()["countries"]:
        return None, "COUNTRY_NOT_COVERED"
    current, postal = geography.get("subdivision"), geography.get("postalCode")
    if current:
        parent = table()["parents"].get(current)
        if parent:
            return parent, "FINER_SUBDIVISION"
        derived = derive(country, postal)
        return None, "ASSERTED_DIFFERS" if derived and derived != current else "CURRENT"
    if postal:
        derived = derive(country, postal)
        if derived:
            return derived, "POSTAL_CODE"
        return None, "AMBIGUOUS_POSTAL_CODE" if postal_key(country, postal) else "UNRECOGNISED_POSTAL_CODE"
    derived, reason = candidate_subdivision(resolution, country)
    return (derived, "GEOCODED_POSTAL_CODE") if derived else (None, reason)


def needs_resolution(geography):
    """Only a missing postal code needs the candidates to decide."""
    return bool(geography and geography.get("country") in table()["countries"]
                and not geography.get("subdivision") and not geography.get("postalCode"))


def current_resolution(api, party_id, location_id):
    return read(api, resolution_path(party_id, location_id)).get("resolution")


def selected_candidate(resolution):
    index = (resolution or {}).get("selectedCandidateIndex")
    if index is None:
        return None
    return next((c for c in resolution["candidates"] if c["index"] == index), None)


def inspect(api, location):
    geography = location.get("geography")
    resolution = None
    if needs_resolution(geography):
        resolution = current_resolution(api, location["partyId"], location["id"])
    subdivision, reason = decide(geography, resolution)
    plan = {"partyLocationId": location["id"], "partyId": location["partyId"],
            "country": (geography or {}).get("country"), "action": "SET" if subdivision else None,
            "subdivision": subdivision, "reason": reason, "revision": location["revision"]}
    if reason in {"AMBIGUOUS_POSTAL_CODE", "UNRECOGNISED_POSTAL_CODE", "ASSERTED_DIFFERS"}:
        plan.update(postalCode=geography.get("postalCode"), current=geography.get("subdivision"))
    if subdivision:
        resolution = resolution or current_resolution(api, location["partyId"], location["id"])
        plan["reselect"] = bool(selected_candidate(resolution))
    return plan


def same_position(a, b):
    return bool(a and b) and all(a.get(k) == b.get(k) for k in ("latitudeDegrees", "longitudeDegrees", "precision"))


def reselect(api, plan, previous, timeout):
    """Accept the candidate at the previously selected position once the new resolution has one."""
    path = resolution_path(plan["partyId"], plan["partyLocationId"])
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        resolution = current_resolution(api, plan["partyId"], plan["partyLocationId"])
        if resolution and resolution["status"] != "PENDING":
            if same_position((selected_candidate(resolution) or {}).get("position"), previous["position"]):
                return "ALREADY_SELECTED"
            match = next((c for c in resolution["candidates"]
                          if c["acceptable"] and same_position(c.get("position"), previous["position"])), None)
            if not match:
                return "NO_MATCHING_CANDIDATE"
            location = read(api, locations_path(plan["partyId"]) + "/" + plan["partyLocationId"])
            api.request("POST", path + "/accept-candidate", {
                "expectedRevision": location["revision"], "resolutionId": resolution["resolutionId"],
                "generation": resolution["generation"], "candidateIndex": match["index"]})
            return "RESELECTED"
        time.sleep(3)
    return "TIMEOUT"


def apply(api, plan, timeout):
    """Re-read, re-decide and assert the subdivision; returns the reselection outcome or None."""
    path = locations_path(plan["partyId"]) + "/" + plan["partyLocationId"]
    location = read(api, path)
    if location["lifecycle"] != "ACTIVE":
        raise ValueError("Location is no longer active")
    resolution = current_resolution(api, plan["partyId"], plan["partyLocationId"])
    subdivision, _ = decide(location.get("geography"), resolution)
    if subdivision != plan["subdivision"]:
        raise ValueError("Location changed since planning; rerun the plan")
    previous = selected_candidate(resolution)
    geography = location["geography"] | {"subdivision": subdivision}
    api.request("PATCH", path, {"expectedRevision": location["revision"], "correction": "SAME_SITE",
                                "geography": geography})
    if read(api, path).get("geography") != geography:
        raise ValueError("Location geography readback differs")
    if not previous:
        return None
    outcome = reselect(api, plan, previous, timeout)
    if outcome not in {"RESELECTED", "ALREADY_SELECTED"}:
        # The binding no longer holds the reviewed choice; keep it for a manual accept-candidate.
        plan["previousSelection"] = previous.get("position")
    return outcome


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--credential-file")
    parser.add_argument("--apply", action="store_true", help="Write changes; default is a read-only plan")
    parser.add_argument("--party", action="append", help="Restrict to Party IDs; repeatable")
    parser.add_argument("--country", action="append", help="Restrict to ISO alpha-2 countries; repeatable")
    parser.add_argument("--limit", type=int, help="Maximum number of writes in this run")
    parser.add_argument("--workers", type=int, default=4, help="Concurrent read workers")
    parser.add_argument("--pause", type=float, default=1.0, help="Seconds between writes")
    parser.add_argument("--reselect-timeout", type=float, default=600, help="Seconds to wait for a re-resolution")
    parser.add_argument("--report", help="Write every plan and outcome as JSON lines to this file")
    args = parser.parse_args()
    api = AuraApi(credential_file=args.credential_file)
    parties = args.party or [p["partyId"] for p in api.collection("/v1/admin/parties")]
    with ThreadPoolExecutor(max_workers=args.workers) as executor:
        locations = [l for found in executor.map(lambda p: party_locations(api, p), parties) for l in found
                     if l["lifecycle"] == "ACTIVE"
                     and (not args.country or (l.get("geography") or {}).get("country") in args.country)]
        plans = list(executor.map(lambda l: inspect(api, l), locations))
    pending = [p for p in plans if p["action"]][:args.limit]
    written, reselected, failures = Counter(), Counter(), 0
    if args.apply:
        for plan in pending:
            try:
                outcome = apply(api, plan, args.reselect_timeout)
                plan.update(written=True, reselect=outcome)
                written[plan["country"]] += 1
                if outcome:
                    reselected[outcome] += 1
                print("SET", plan["partyLocationId"], plan["subdivision"], outcome or "",
                      json.dumps(plan["previousSelection"]) if "previousSelection" in plan else "", flush=True)
            except (RuntimeError, ValueError) as error:
                failures += 1
                plan.update(error=str(error))
                print("STOP", plan["partyLocationId"], error, flush=True)
                if "HTTP 401" in str(error) or "HTTP 403" in str(error):
                    break
            time.sleep(args.pause)
    if args.report:
        with open(args.report, "w", encoding="utf-8") as stream:
            for plan in plans:
                stream.write(json.dumps(plan, ensure_ascii=False) + "\n")
    by_country = {}
    for plan in plans:
        by_country.setdefault(plan["country"] or "", Counter())[plan["reason"]] += 1
    print(json.dumps({"activeLocations": len(plans), "byCountry": {k: dict(v) for k, v in sorted(by_country.items())},
                      "pending": len([p for p in plans if p["action"]]),
                      "pendingReselect": sum(1 for p in pending if p.get("reselect")),
                      "written": dict(written), "reselected": dict(reselected), "failures": failures}))
    return bool(failures or set(reselected) - {"RESELECTED", "ALREADY_SELECTED"})


if __name__ == "__main__":
    sys.exit(main())
