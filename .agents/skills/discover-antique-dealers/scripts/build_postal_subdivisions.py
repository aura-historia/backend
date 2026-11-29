#!/usr/bin/env python3
"""Build references/postal-subdivisions.json from GeoNames postal-code dumps.

Download https://download.geonames.org/export/zip/{CC}.zip for AT BE CH DE ES FR IT US and
GB_full.csv.zip and NL_full.csv.zip, unzip each into DIR/{name}/ and run:

    python3 -I build_postal_subdivisions.py DIR --release YYYY-MM-DD

GeoNames postal codes are CC BY 4.0 (GB contains Royal Mail data). Each postcode's
state-level admin code is mapped to ISO 3166-2 and checked against the vendored iso-codes
release. The table keeps the shortest prefixes whose postcodes all share one subdivision;
postcodes listed under several subdivisions never match.
"""

import argparse
import hashlib
import json
from pathlib import Path
import sys

from postal_subdivisions import TABLE, postal_key

ISO = Path(__file__).resolve().parents[4] / "src/geo/reference/iso-codes-4.20.1/iso_3166-2.json"
FILES = {"AT": "AT/AT.txt", "BE": "BE/BE.txt", "CH": "CH/CH.txt", "DE": "DE/DE.txt",
         "ES": "ES/ES.txt", "FR": "FR/FR.txt", "GB": "GB_full/GB_full.txt", "IT": "IT/IT.txt",
         "NL": "NL_full/NL_full.txt", "US": "US/US.txt"}
# GeoNames admin1 codes that are not the ISO 3166-2 suffix.
ADMIN1 = {
    "AT": {f"0{n}": str(n) for n in range(1, 10)},
    "FR": {"84": "ARA", "27": "BFC", "53": "BRE", "24": "CVL", "94": "20R", "44": "GES",
           "32": "HDF", "11": "IDF", "28": "NOR", "75": "NAQ", "76": "OCC", "52": "PDL", "93": "PAC"},
    "IT": {"01": "65", "02": "77", "03": "78", "04": "72", "05": "45", "06": "36", "07": "62",
           "08": "42", "09": "25", "10": "57", "11": "67", "12": "21", "13": "75", "14": "88",
           "15": "82", "16": "52", "17": "32", "18": "55", "19": "23", "20": "34"},
    "NL": {"01": "DR", "02": "FR", "03": "GE", "04": "GR", "05": "LI", "06": "NB", "07": "NH",
           "09": "UT", "10": "ZE", "11": "ZH", "15": "OV", "16": "FL"},
}
AMBIGUOUS = "?"


def iso_entries():
    return json.loads(ISO.read_text(encoding="utf-8"))["3166-2"]


def top_level_codes(entries):
    return {entry["code"] for entry in entries if not entry.get("parent")}


def top_level_parents(entries, countries):
    """Each finer subdivision of a covered country mapped to its top-level ancestor."""
    parents = {entry["code"]: entry.get("parent") for entry in entries}
    result = {}
    for code, parent in parents.items():
        if parent and code.split("-")[0] in countries:
            while parents.get(parent):
                parent = parents[parent]
            result[code] = parent
    return dict(sorted(result.items()))


def read_country(path, country, valid):
    """Map each canonical postcode to the set of ISO codes GeoNames lists for it."""
    found, skipped = {}, 0
    for line in path.open(encoding="utf-8"):
        fields = line.rstrip("\n").split("\t")
        admin = fields[4]
        code = f"{country}-{ADMIN1.get(country, {}).get(admin, admin)}"
        key = postal_key(country, fields[1])
        if code not in valid or not key:
            # Rows without a state (Crown dependencies, military mail) carry no evidence.
            skipped += 1
            continue
        found.setdefault(key, set()).add(code)
    return found, skipped


def compact(postcodes):
    """Shortest prefixes whose postcodes share one subdivision. Ambiguous postcodes block."""
    marked = {key: next(iter(codes)) if len(codes) == 1 else AMBIGUOUS
              for key, codes in postcodes.items()}
    emitted = {}

    def visit(prefix, keys):
        codes = {marked[key] for key in keys}
        if prefix and len(codes) == 1 and AMBIGUOUS not in codes:
            emitted[prefix] = codes.pop()
            return
        children = {}
        for key in keys:
            if len(key) > len(prefix):
                children.setdefault(key[:len(prefix) + 1], []).append(key)
        for child, members in sorted(children.items()):
            visit(child, members)

    visit("", sorted(marked))
    return emitted, sorted(key for key, code in marked.items() if code == AMBIGUOUS)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--release", required=True, help="GeoNames download date, YYYY-MM-DD")
    args = parser.parse_args()
    entries = iso_entries()
    valid = top_level_codes(entries)
    countries, ambiguous, sources = {}, {}, {}
    for country, name in sorted(FILES.items()):
        path = args.directory / name
        postcodes, skipped = read_country(path, country, valid)
        countries[country], ambiguous[country] = compact(postcodes)
        sources[country] = {"file": name, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
        print(country, len(postcodes), "postcodes,", len(countries[country]), "prefixes,",
              len(ambiguous[country]), "ambiguous,", skipped, "rows skipped", file=sys.stderr)
    TABLE.write_text(json.dumps({
        "source": "GeoNames postal codes, https://download.geonames.org/export/zip/",
        "licence": "CC BY 4.0, https://creativecommons.org/licenses/by/4.0/; GB contains Royal Mail data",
        "release": args.release, "referenceRelease": "iso-codes-4.20.1", "files": sources,
        "countries": countries, "ambiguous": ambiguous,
        "parents": top_level_parents(entries, FILES),
    }, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
