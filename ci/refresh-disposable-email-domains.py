#!/usr/bin/env python3
"""Refresh the vendored upstream list of disposable email domains that sign-up refuses.

Replaces src/user-core/disposable-email-domains/upstream.txt with the current upstream list and
prints how many domains it gained and lost. A download that is not a complete list of distinct
lowercase domains, holds implausibly few or drops more than a tenth of the vendored ones is
refused and nothing is written; --allow-shrink accepts a large drop after review. The crate's
tests then check the result, including that no common mailbox provider is refused.

Exit status: 0 when the vendored list is current or was updated, 3 when --check finds it behind,
2 when the refresh fails. docs/infra.md#disposable-email-domains owns the upkeep.
"""

import argparse
import contextlib
import os
import pathlib
import re
import shutil
import sys
import tempfile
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
# Upstream removes domains a few at a time; losing more than this share needs a reviewer's eye.
MAXIMUM_LOSS = 0.1
BEHIND = 3
FAILED = 2


def fetch(url):
    with urllib.request.urlopen(url, timeout=30) as response:
        return response.read().decode("utf-8")


def domains(text):
    if not text.endswith("\n"):
        raise ValueError("upstream list does not end with a newline, so its last line may be cut")
    entries = [line.strip() for line in text.splitlines() if line.strip()]
    invalid = [entry for entry in entries if not DOMAIN.fullmatch(entry)]
    if invalid:
        raise ValueError(f"upstream lists {len(invalid)} invalid domains, such as {invalid[0]!r}")
    if len(set(entries)) != len(entries):
        raise ValueError("upstream lists a domain twice")
    if len(entries) < MINIMUM_DOMAINS:
        raise ValueError(f"upstream lists only {len(entries)} domains")
    return entries


def write_atomically(path, text):
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as temporary:
        try:
            temporary.write(text)
            temporary.close()
            shutil.copymode(path, temporary.name)
            os.replace(temporary.name, path)
        except BaseException:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(temporary.name)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="only report whether the list is behind")
    parser.add_argument("--allow-shrink", action="store_true", help="accept losing more than a tenth of the domains")
    args = parser.parse_args()

    current = domains(fetch(UPSTREAM_URL))
    vendored = [line.strip() for line in VENDORED.read_text().splitlines() if line.strip()]
    gained = sorted(set(current) - set(vendored))
    lost = sorted(set(vendored) - set(current))
    print(f"upstream lists {len(current)} domains: {len(gained)} new, {len(lost)} removed")
    if current == vendored:
        return 0
    if args.check:
        return BEHIND
    if len(lost) > MAXIMUM_LOSS * len(vendored) and not args.allow_shrink:
        raise ValueError(f"upstream dropped {len(lost)} of {len(vendored)} domains; review it, then pass --allow-shrink")
    write_atomically(VENDORED, "\n".join(current) + "\n")
    print(f"updated {VENDORED}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:  # noqa: BLE001 - every failure must exit FAILED, never look like BEHIND
        print(f"refresh-disposable-email-domains: {error}", file=sys.stderr)
        sys.exit(FAILED)
