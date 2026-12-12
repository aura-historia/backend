#!/usr/bin/env python3
"""Refresh the vendored upstream list of disposable email domains that sign-up refuses.

Replaces src/user-core/disposable-email-domains/upstream.txt with the current upstream list and
prints how many domains it gained and lost. The list is refused only if it fails the same shape
the crate's tests require, so a broken download never reaches the file. With --check, nothing is
written and the exit status is 1 when the vendored list is behind. docs/infra.md owns the upkeep.
"""

import argparse
import pathlib
import re
import sys
import urllib.request

UPSTREAM_URL = (
    "https://raw.githubusercontent.com/disposable-email-domains/"
    "disposable-email-domains/main/disposable_email_blocklist.conf"
)
VENDORED = pathlib.Path(__file__).resolve().parents[1] / "src/user-core/disposable-email-domains/upstream.txt"
LABEL = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
DOMAIN = re.compile(rf"{LABEL}(?:\.{LABEL})+")
# The upstream list holds several thousand domains; far fewer means a truncated download.
MINIMUM_DOMAINS = 1_000


def fetch(url):
    with urllib.request.urlopen(url, timeout=30) as response:
        return response.read().decode("utf-8")


def domains(text):
    entries = [line.strip() for line in text.splitlines() if line.strip()]
    invalid = [entry for entry in entries if not DOMAIN.fullmatch(entry)]
    if invalid:
        raise ValueError(f"upstream lists {len(invalid)} invalid domains, such as {invalid[0]!r}")
    if len(set(entries)) != len(entries):
        raise ValueError("upstream lists a domain twice")
    if len(entries) < MINIMUM_DOMAINS:
        raise ValueError(f"upstream lists only {len(entries)} domains")
    return entries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="only report whether the list is behind")
    args = parser.parse_args()

    current = domains(fetch(UPSTREAM_URL))
    vendored = [line.strip() for line in VENDORED.read_text().splitlines() if line.strip()]
    gained = sorted(set(current) - set(vendored))
    lost = sorted(set(vendored) - set(current))
    print(f"upstream lists {len(current)} domains: {len(gained)} new, {len(lost)} removed")
    if current == vendored:
        return 0
    if args.check:
        return 1
    VENDORED.write_text("\n".join(current) + "\n")
    print(f"updated {VENDORED}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        print(f"refresh-disposable-email-domains: {error}", file=sys.stderr)
        sys.exit(2)
