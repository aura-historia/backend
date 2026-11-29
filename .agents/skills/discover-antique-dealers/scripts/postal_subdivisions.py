#!/usr/bin/env python3
"""Derive the top-level ISO 3166-2 subdivision of a location from its country and postal code.

The table (references/postal-subdivisions.json) maps the shortest postal-code prefixes that
GeoNames assigns to exactly one state-level subdivision. Postcodes that GeoNames assigns to
several subdivisions are absent, so they, unknown shapes and unsupported countries derive
nothing instead of a guess. build_postal_subdivisions.py regenerates the table.
"""

import functools
import json
from pathlib import Path
import re

TABLE = Path(__file__).resolve().parent.parent / "references" / "postal-subdivisions.json"

# Digits per numeric postcode. A leading country prefix such as "D-" or "CH-" is tolerated.
NUMERIC = {"AT": 4, "BE": 4, "CH": 4, "DE": 5, "ES": 5, "FR": 5, "IT": 5, "US": 5}
COUNTRY_PREFIX = re.compile(r"^[A-Z]{1,3}\s*-\s*|^[A-Z]{1,3}\s+(?=\d)")
# Full postcode, sector ("SW1A 2", as geocoders return it; needs the space) or outward code.
GB = re.compile(r"^([A-Z]{1,2}\d[A-Z\d]?)(?:\s*(\d[A-Z]{2})|\s(\d))?$")
NL = re.compile(r"^(\d{4})\s*([A-Z]{2})?$")
US = re.compile(r"^(\d{5})(?:\s*-?\s*\d{4})?$")
# CEDEX business codes keep the département in their leading digits.
CEDEX = re.compile(r"\s*CEDEX(\s*\d{1,2})?$")


def postal_key(country, postal):
    """Canonical lookup key, or None when the value is not a recognisable postcode."""
    if not postal:
        return None
    value = " ".join(postal.upper().split())
    if country == "GB":
        match = GB.match(value)
        return match and match.group(1) + " " + (match.group(2) or match.group(3) or "")
    if country == "NL":
        match = NL.match(COUNTRY_PREFIX.sub("", value))
        return match and match.group(1) + (match.group(2) or "")
    if country == "US":
        match = US.match(value)
        return match and match.group(1)
    digits = NUMERIC.get(country)
    if digits is None:
        return None
    if country == "FR":
        value = CEDEX.sub("", value)
    value = COUNTRY_PREFIX.sub("", value).replace(" ", "")
    return value if re.fullmatch(r"\d{%d}" % digits, value) else None


@functools.cache
def table():
    return json.loads(TABLE.read_text(encoding="utf-8"))


def derive(country, postal):
    """Top-level ISO 3166-2 code for a postal code, or None when it is unknown or ambiguous."""
    prefixes = table()["countries"].get(country)
    key = postal_key(country, postal)
    if not prefixes or not key:
        return None
    # Emitted prefixes never nest, so at most one of them matches.
    for end in range(len(key), 0, -1):
        code = prefixes.get(key[:end])
        if code:
            return code
    return None


def with_derived_subdivision(geography):
    """API geography with the subdivision its postal code derives, when it has none yet."""
    if not geography or geography.get("subdivision"):
        return geography
    code = derive(geography.get("country"), geography.get("postalCode"))
    return geography | {"subdivision": code} if code else geography


def reconciled_geography(expected, live):
    """Whether live geography equals the reviewed one apart from a reconciled subdivision.

    The reconciler (subdivisions.py) and onboarding add a top-level subdivision the reviewed
    observation lacked, or replace a finer one with its parent; anything else is drift.
    """
    if live == expected:
        return True
    if not expected or not live or not live.get("subdivision"):
        return False
    rest = lambda geography: {k: v for k, v in geography.items() if k != "subdivision"}
    previous = expected.get("subdivision")
    return rest(live) == rest(expected) and (
        previous is None and live["subdivision"].split("-")[0] == live.get("country")
        or table()["parents"].get(previous) == live["subdivision"])
