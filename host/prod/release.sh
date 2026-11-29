#!/usr/bin/env bash
# Cuts a backend release (host/prod/README.md#deploys): an immutable GitHub release tagged
# backend-YYYYMMDD-HHMM (UTC, now) on a commit of develop, with GitHub's generated notes since the
# previous backend release. Publishing it starts the Deploy workflow, which then waits for a
# `prod` reviewer. Runs on an operator's workstation with an authenticated `gh`, inside a clone of
# the repository; never on the host.
#
#   release.sh [<commit>]   the commit to release; the tip of develop by default
set -euo pipefail
shopt -s inherit_errexit

readonly REPOSITORY=aura-historia/backend
readonly REPOSITORY_URL="https://github.com/${REPOSITORY}.git"
# Keep in sync with DEPLOY_BRANCHES in deploy.yml and deploy.sh.
readonly DEPLOY_BRANCH=develop
readonly TAG_PATTERN='^backend-[0-9]{8}-[0-9]{4}$'

fail() {
  echo "release.sh: $*" >&2
  exit 1
}

[[ $# -le 1 ]] || fail "usage: release.sh [<commit>]"

git fetch --quiet --no-tags "${REPOSITORY_URL}" "refs/heads/${DEPLOY_BRANCH}"
develop="$(git rev-parse FETCH_HEAD)"
commit="$(git rev-parse --verify --quiet "${1:-${develop}}^{commit}")" || fail "unknown commit ${1}"
git merge-base --is-ancestor "${commit}" "${develop}" || fail "${commit} is not on ${DEPLOY_BRANCH}"

tag="backend-$(date -u +%Y%m%d-%H%M)"
# gh would attach the release to an existing tag and ignore --target.
if git ls-remote --exit-code --tags "${REPOSITORY_URL}" "refs/tags/${tag}" >/dev/null; then
  fail "${tag} already exists; release again in the next minute"
fi

previous="$(gh release list --repo "${REPOSITORY}" --limit 1000 --exclude-drafts \
  --exclude-pre-releases --json tagName \
  --jq "[.[].tagName | select(test(\"${TAG_PATTERN}\"))] | sort | last // empty")"
notes=(--generate-notes)
if [[ -n ${previous} ]]; then
  previous_commit="$(gh api "repos/${REPOSITORY}/commits/${previous}" --jq .sha)"
  [[ ${previous_commit} != "${commit}" ]] ||
    fail "${previous} already released ${commit}; redeploy it with: gh workflow run deploy.yml --ref ${previous}"
  # Without it GitHub starts the notes at the newest release of any kind, such as the crawler's.
  notes+=(--notes-start-tag "${previous}")
  echo "Releasing ${commit} as ${tag}, notes since ${previous}"
else
  echo "Releasing ${commit} as ${tag}, the first backend release"
fi

gh release create "${tag}" --repo "${REPOSITORY}" --target "${commit}" --title "${tag}" "${notes[@]}"
