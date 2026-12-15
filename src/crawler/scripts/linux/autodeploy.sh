#!/usr/bin/env bash
# Deploys the newest published crawler release, for crawler-autodeploy.timer. It asks GitHub for
# the crawler-<sha> release published last, skips it when it is the one it last handled (saying so
# in the journal at every run), and otherwise runs deploy.sh --unattended on it, which backs the
# database up first when the release adds migrations. A rollback over applied migrations is left
# for an operator, and the newest release is handled once: after a manual rollback the timer deploys
# nothing until a newer release is published. It never downgrades: a release whose commit does not
# come after the running one on develop (an older commit released later) is skipped.
# Stop it with: systemctl disable --now crawler-autodeploy.timer
# Contract: docs/crawler/operations.md#automatic-deploys
set -euo pipefail

ROOT="${CRAWLER_ROOT:-/opt/crawler}"
REPOSITORY="${CRAWLER_RELEASE_REPOSITORY:-aura-historia/backend}"
API_URL="${CRAWLER_RELEASES_API_URL:-https://api.github.com/repos/${REPOSITORY}/releases?per_page=100}"
COMPARE_URL="${CRAWLER_COMPARE_API_URL:-https://api.github.com/repos/${REPOSITORY}/compare}"
SEEN_FILE="${ROOT}/autodeploy.handled"
DEPLOY="$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/deploy.sh"

# Prints the commit of the crawler-<sha> release published last in the releases list on stdin, or
# nothing when it holds none. The API does not list releases in date order (#3403), so the position
# in the list says nothing. A draft (no publication time) is not a release yet and is skipped.
# Returns 1, printing nothing but the reason on stderr, when the answer is not a whole list, holds a
# release tag it cannot read, or a tag cannot be paired with the publication time that follows it in
# each release object: an unreadable list must not pass for one without a newer release.
newest_release() {
  local list pairs tag_keys readable_tags dated crawler
  list="$(cat)"
  [[ "$list" == "["*"]" ]] || { echo "autodeploy: the releases answer is not a whole list" >&2; return 1; }
  pairs="$(grep -oE '"tag_name": *"[^"]*"|"published_at": *("[^"]*"|null)' <<< "$list" || true)"
  tag_keys="$(grep -oE '"tag_name"[[:space:]]*:' <<< "$list" | wc -l)"
  readable_tags="$(grep -c '^"tag_name"' <<< "$pairs" || true)"
  [[ -n "$tag_keys" && "$tag_keys" == "$readable_tags" ]] \
    || { echo "autodeploy: a release tag in the list is unreadable" >&2; return 1; }
  [[ -n "$pairs" ]] || return 0
  dated="$(awk -F'"' '
    $2 == "tag_name" { if (tag != "") exit 1; tag = $4; next }
    { if (tag == "") exit 1; if ($3 !~ /null/) print $4, tag; tag = "" }
    END { if (tag != "") exit 1 }' <<< "$pairs")" \
    || { echo "autodeploy: a release tag in the list has no publication time after it" >&2; return 1; }
  crawler="$(grep -E ' crawler-[a-f0-9]{40}$' <<< "$dated" || true)"
  [[ -n "$crawler" ]] || return 0
  if grep -Evq '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z ' <<< "$crawler"; then
    echo "autodeploy: a crawler release in the list has an unreadable publication time" >&2
    return 1
  fi
  sort -r <<< "$crawler" | head -n1 | grep -o '[a-f0-9]\{40\}$' || true
}

# A failed request fails the unit (it shows in systemctl --failed) and is retried at the next run.
releases="$(curl -fsSL --retry 3 --max-time 30 "$API_URL")" \
  || { echo "autodeploy: could not list the releases; retrying at the next run" >&2; exit 1; }
latest="$(newest_release <<< "$releases")" \
  || { echo "autodeploy: could not read the releases list; retrying at the next run" >&2; exit 1; }
[[ -n "$latest" ]] || { echo "autodeploy: no crawler release found"; exit 0; }

running=""
[[ ! -f "${ROOT}/bin/SOURCE_SHA" ]] || running="$(cat "${ROOT}/bin/SOURCE_SHA")"
handled=""
[[ ! -f "$SEEN_FILE" ]] || handled="$(cat "$SEEN_FILE")"
[[ "$latest" != "$running" ]] || exit 0
# Said at every run, so a newest release that stays undeployed shows in the journal.
if [[ "$latest" == "$handled" ]]; then
  echo "autodeploy: the newest release ${latest} does not run (running: ${running:-a build without SOURCE_SHA}); it was handled before, so it is left to an operator"
  exit 0
fi

# The host has no Git, so GitHub says whether the release's commit comes after the running one.
# A legacy build carries no SOURCE_SHA and is always replaced.
if [[ -n "$running" ]]; then
  comparison="$(curl -fsSL --retry 3 --max-time 30 "${COMPARE_URL}/${running}...${latest}?per_page=1")" \
    || { echo "autodeploy: could not compare ${latest} with the running ${running}; retrying at the next run" >&2; exit 1; }
  ahead="$(grep -o '"ahead_by": *[0-9]*' <<< "$comparison" | head -n1 | grep -o '[0-9]*$' || true)"
  behind="$(grep -o '"behind_by": *[0-9]*' <<< "$comparison" | head -n1 | grep -o '[0-9]*$' || true)"
  [[ -n "$ahead" && -n "$behind" ]] \
    || { echo "autodeploy: unreadable comparison of ${latest} with ${running}; retrying at the next run" >&2; exit 1; }
  if ((behind > 0 || ahead == 0)); then
    printf '%s\n' "$latest" > "$SEEN_FILE"
    echo "autodeploy: ${latest} does not come after the running ${running}; not downgrading (deploy it by hand)"
    exit 0
  fi
fi

echo "autodeploy: deploying ${latest}"
status=0
"$DEPLOY" --unattended "$latest" || status=$?
case "$status" in
  0) printf '%s\n' "$latest" > "$SEEN_FILE" ;;
  3|4)
    # Decided about (needs an operator, failed backup, or unhealthy: rolled back, or left for a
    # restore when it applied migrations), not to be retried every tick. This run fails the unit;
    # later runs succeed, and log the release while it does not run. Exit 1 (a lock conflict, a
    # missing backup unit) is retried.
    printf '%s\n' "$latest" > "$SEEN_FILE"
    echo "autodeploy: ${latest} needs an operator (exit ${status}); see the journal" >&2
    exit 1 ;;
  *) echo "autodeploy: ${latest} not deployed (exit ${status}); retrying at the next run" >&2; exit 1 ;;
esac
