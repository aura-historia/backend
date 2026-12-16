#!/usr/bin/env bash
# Exercises package-release.sh, deploy.sh and autodeploy.sh against fake systemctl and curl.
# Run: bash src/crawler/scripts/linux/deploy.test.sh
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail() { echo "FAIL: $*" >&2; cat "$tmp/log/autodeploy.out" >&2 2>/dev/null || true; exit 1; }

sha_a="$(printf 'a%.0s' {1..40})"
sha_b="$(printf 'b%.0s' {1..40})"

# Fake host tools: systemctl logs calls, curl serves the release files and the health check.
mkdir -p "$tmp/fakebin" "$tmp/build" "$tmp/releases-out" "$tmp/log"
# The fake systemctl keeps each unit's state as a file in $FAKE_UNITS: present means active.
# FAKE_MISSING_UNITS names units that are not installed, FAKE_STUCK_UNITS units that ignore a stop,
# FAKE_FAILING_UNITS units whose start fails, and FAKE_FAIL_DAEMON_RELOAD makes daemon-reload fail.
cat > "$tmp/fakebin/systemctl" <<'T'
#!/usr/bin/env bash
echo "systemctl $*" >> "$FAKE_LOG"
cmd="$1"; shift
listed() { [[ " $2 " == *" ${1%.service} "* ]]; }
case "$cmd" in
  show) if listed "${!#}" "${FAKE_MISSING_UNITS:-}"; then echo not-found; else echo loaded; fi ;;
  is-active) [[ -f "$FAKE_UNITS/${!#%.service}" ]] ;;
  stop|start)
    for unit in "$@"; do ! listed "$unit" "${FAKE_MISSING_UNITS:-}" || exit 5; done
    if [[ "$cmd" == start ]]; then for unit in "$@"; do ! listed "$unit" "${FAKE_FAILING_UNITS:-}" || exit 1; done; fi
    for unit in "$@"; do
      if [[ "$cmd" == start ]]; then touch "$FAKE_UNITS/${unit%.service}"
      elif ! listed "$unit" "${FAKE_STUCK_UNITS:-}"; then rm -f "$FAKE_UNITS/${unit%.service}"; fi
    done ;;
  daemon-reload) [[ -z "${FAKE_FAIL_DAEMON_RELOAD:-}" ]] ;;
esac
T
cat > "$tmp/fakebin/curl" <<'T'
#!/usr/bin/env bash
out=""; url=""
while [[ $# -gt 0 ]]; do case "$1" in -o) out="$2"; shift 2 ;; -*) shift ;; *) url="$1"; shift ;; esac; done
if [[ "$url" == */health ]]; then
  fails="$(cat "$FAKE_HEALTH_FAILS" 2>/dev/null || echo 0)"
  if [[ "$fails" -gt 0 ]]; then echo $((fails - 1)) > "$FAKE_HEALTH_FAILS"; exit 22; fi
  # The crawler's real body: serde_json pretty-prints it. FAKE_HEALTH_BODY replaces it.
  body="${FAKE_HEALTH_BODY:-}"
  [[ -n "$body" ]] || body=$'{\n  "ok": true\n}'
  printf '%s\n' "$body"; exit 0
fi
if [[ "$url" == */api ]]; then [[ -z "${FAKE_API_FAIL:-}" ]] || exit 22; cat "$FAKE_API_JSON"; exit 0; fi
# The compare API: FAKE_COMMIT_ORDER lists the test SHAs in develop's commit order.
if [[ "$url" == */compare/* ]]; then
  [[ -z "${FAKE_COMPARE_FAIL:-}" ]] || exit 22
  pair="${url##*/compare/}"; pair="${pair%%\?*}"
  base_index=-1; head_index=-1; i=0
  for sha in $FAKE_COMMIT_ORDER; do
    [[ "$sha" != "${pair%%...*}" ]] || base_index=$i
    [[ "$sha" != "${pair##*...}" ]] || head_index=$i
    i=$((i + 1))
  done
  ahead=0; behind=0
  if ((head_index > base_index)); then ahead=$((head_index - base_index)); else behind=$((base_index - head_index)); fi
  printf '{"status": "x", "ahead_by": %s, "behind_by": %s, "files": [{"status": "modified"}]}\n' "$ahead" "$behind"
  exit 0
fi
cp "$FAKE_RELEASES/$(basename "$url")" "$out"
T
chmod +x "$tmp"/fakebin/*
export PATH="$tmp/fakebin:$PATH" FAKE_LOG="$tmp/log/calls" FAKE_RELEASES="$tmp/releases-out"
export FAKE_HEALTH_FAILS="$tmp/log/health-fails" FAKE_API_JSON="$tmp/log/api.json" FAKE_UNITS="$tmp/state"
mkdir -p "$FAKE_UNITS"; touch "$FAKE_UNITS/crawler-server" "$FAKE_UNITS/review-agent-runner"
active() { [[ -f "$FAKE_UNITS/$1" ]]; }

for bin in server review-mcp review-agent-runner; do echo "$bin" > "$tmp/build/$bin"; done
bash "$SCRIPT_DIR/package-release.sh" "$sha_a" "$tmp/build" "$tmp/releases-out" >/dev/null
bash "$SCRIPT_DIR/package-release.sh" "$sha_b" "$tmp/build" "$tmp/releases-out" >/dev/null
first_sum="$(cat "$tmp/releases-out/crawler-$sha_a.tar.gz.sha256")"
bash "$SCRIPT_DIR/package-release.sh" "$sha_a" "$tmp/build" "$tmp/releases-out" >/dev/null
[[ "$first_sum" == "$(cat "$tmp/releases-out/crawler-$sha_a.tar.gz.sha256")" ]] || fail "package is not reproducible"
tar -xzOf "$tmp/releases-out/crawler-$sha_a.tar.gz" "crawler-$sha_a/MIGRATIONS" > "$tmp/log/migrations"
if [[ ! -s "$tmp/log/migrations" ]] || grep -Evq '^[a-f0-9]{64}  [0-9]{14}_[a-z0-9_]+\.sql$' "$tmp/log/migrations"; then
  fail "MIGRATIONS does not record a sha256 per migration"
fi

echo 'LOCAL_DB_URL=postgres://u:p@127.0.0.1/db' > "$tmp/crawler.env"
export CRAWLER_ROOT="$tmp/opt" CRAWLER_RELEASE_BASE_URL="https://example.test/dl" \
  CRAWLER_ENV_FILE="$tmp/crawler.env" CRAWLER_UNIT_DIR="$tmp/units" \
  CRAWLER_HEALTH_TIMEOUT=0 CRAWLER_HEALTH_INTERVAL=0
mkdir -p "$tmp/units" "$CRAWLER_ROOT/bin"; echo legacy > "$CRAWLER_ROOT/bin/server"
deploy() { bash "$SCRIPT_DIR/deploy.sh" "$@"; }
bin_is() { [[ "$(readlink -f "$CRAWLER_ROOT/bin")" == "$CRAWLER_ROOT/releases/$1" ]]; }
backed_up() { grep -qx "systemctl start crawler-backup.service" "$FAKE_LOG"; }

deploy "$sha_a" >/dev/null
[[ "$(readlink -f "$CRAWLER_ROOT/bin")" == "$CRAWLER_ROOT/releases/$sha_a" ]] || fail "symlink not switched"
[[ -x "$CRAWLER_ROOT/bin/server" ]] || fail "binary missing behind symlink"
ls "$CRAWLER_ROOT"/releases/legacy-* >/dev/null || fail "legacy binaries not kept"

deploy "$sha_b" >/dev/null
grep -q "stop review-agent-runner crawler-server" "$FAKE_LOG" || fail "services not stopped together"

# A migration the running build applied and the target lacks blocks the rollback.
# Releases published before checksums listed names only: they are still read.
awk '{ print $2 }' "$CRAWLER_ROOT/releases/$sha_b/MIGRATIONS" > "$tmp/log/names" && mv "$tmp/log/names" "$CRAWLER_ROOT/releases/$sha_b/MIGRATIONS"
echo 99990101000000_new.sql >> "$CRAWLER_ROOT/releases/$sha_b/MIGRATIONS"
if deploy "$sha_a" >/dev/null 2>&1; then fail "rollback over a migration was allowed"; fi
deploy --db-restored "$sha_a" >/dev/null

# A release that adds a migration is backed up first, with the services stopped, so the dump is the
# database its migrations start from.
: > "$FAKE_LOG"; deploy "$sha_b" >/dev/null
[[ "$(grep -E '^systemctl (stop|start) ' "$FAKE_LOG")" == $'systemctl stop review-agent-runner crawler-server\nsystemctl start crawler-backup.service\nsystemctl start crawler-server\nsystemctl start review-agent-runner' ]] \
  || fail "a release with migrations was not backed up between the stop and the start"
: > "$FAKE_LOG"; deploy "$sha_b" >/dev/null
! backed_up || fail "a build without new migrations was backed up"

# A failed backup deploys nothing and starts the running build again; exit 4, like any failure
# with the services stopped.
deploy --db-restored "$sha_a" >/dev/null
status=0; FAKE_FAILING_UNITS=crawler-backup deploy "$sha_b" >/dev/null 2>&1 || status=$?
[[ "$status" -eq 4 ]] || fail "a failed backup exited ${status}, not 4"
bin_is "$sha_a" || fail "a failed backup still switched the build"
if ! active crawler-server || ! active review-agent-runner; then fail "the services stayed stopped after a failed backup"; fi

# Without the backup unit, a release with migrations is refused before anything stops, unless
# --skip-backup leaves the backup to the operator.
: > "$FAKE_LOG"
if FAKE_MISSING_UNITS=crawler-backup deploy "$sha_b" >/dev/null 2>&1; then fail "a release with migrations was deployed without a backup unit"; fi
! grep -q "systemctl stop" "$FAKE_LOG" || fail "the services were stopped although no backup could be taken"
FAKE_MISSING_UNITS=crawler-backup deploy --skip-backup "$sha_b" >/dev/null 2>&1 || fail "--skip-backup did not deploy"
bin_is "$sha_b" && ! backed_up || fail "--skip-backup still backed up or did not switch"

# A restored database is not dumped again: it is the backup it came from, or empty after a squash.
deploy --db-restored "$sha_a" >/dev/null
: > "$FAKE_LOG"; deploy --db-restored "$sha_b" >/dev/null
bin_is "$sha_b" && ! backed_up || fail "a deploy onto a restored database dumped it again"

# A tampered archive is refused.
echo tampered >> "$tmp/releases-out/crawler-$sha_b.tar.gz"; rm -rf "$CRAWLER_ROOT/releases/$sha_b"
if deploy "$sha_b" >/dev/null 2>&1; then fail "checksum mismatch accepted"; fi

# --- Automatic deploys: autodeploy.sh and deploy.sh --unattended on a fresh host root. ---
sha_c="$(printf 'c%.0s' {1..40})"
sha_d="$(printf 'd%.0s' {1..40})"
sha_e="$(printf 'e%.0s' {1..40})"
sha_f="$(printf 'f%.0s' {1..40})"; sha_g="$(printf '1%.0s' {1..40})"; sha_h="$(printf '2%.0s' {1..40})"
export FAKE_COMMIT_ORDER="$sha_a $sha_b $sha_c $sha_d $sha_e $sha_f $sha_g $sha_h"
bash "$SCRIPT_DIR/package-release.sh" "$sha_b" "$tmp/build" "$tmp/releases-out" >/dev/null  # the tamper test corrupted it
bash "$SCRIPT_DIR/package-release.sh" "$sha_c" "$tmp/build" "$tmp/releases-out" >/dev/null
# A release that adds a crawler-local migration, packaged from a copy of the crawler directory.
alt="$tmp/alt"; mkdir -p "$alt/scripts"
cp -r "$SCRIPT_DIR/../../migrations" "$alt/migrations"; cp -r "$SCRIPT_DIR" "$alt/scripts/linux"
touch "$alt/migrations/99990101000000_extra.sql"
bash "$alt/scripts/linux/package-release.sh" "$sha_d" "$tmp/build" "$tmp/releases-out" >/dev/null

export CRAWLER_ROOT="$tmp/opt2" CRAWLER_RELEASES_API_URL="https://example.test/api"
mkdir -p "$CRAWLER_ROOT"
# The releases list as GitHub serves it: one line, a release's tag before its publication time and
# its assets' own times. api_dated takes <sha>@<published_at> pairs in list order; api lists newest
# first, as GitHub mostly does.
api_dated() {
  local entry sep="" id=0
  printf '['
  for entry in "$@"; do
    id=$((id + 1))
    printf '%s{"id":%s,"tag_name":"crawler-%s","name":"x","draft":false,"created_at":"2000-01-01T00:00:00Z","published_at":"%s","assets":[{"name":"a","created_at":"2099-01-01T00:00:00Z","updated_at":"2099-01-01T00:00:00Z"}],"body":"\\"published_at\\": \\"2099-01-01T00:00:00Z\\""}' \
      "$sep" "$id" "${entry%@*}" "${entry#*@}"
    sep=","
  done
  printf ']\n'
} > "$FAKE_API_JSON"
api() { local i=$# entries=(); for sha in "$@"; do entries+=("${sha}@2026-01-01T00:00:$(printf '%02d' "$i")Z"); i=$((i - 1)); done; api_dated "${entries[@]}"; }
autodeploy() { bash "$SCRIPT_DIR/autodeploy.sh" > "$tmp/log/autodeploy.out" 2>&1; }

deploy "$sha_a" >/dev/null 2>&1
bin_is "$sha_a" || fail "setup of the autodeploy host failed"
[[ -x "$CRAWLER_ROOT/bin/autodeploy.sh" && -f "$CRAWLER_ROOT/bin/systemd/crawler-autodeploy.timer" ]] || fail "release lacks the autodeploy files"

api "$sha_b" "$sha_a"
autodeploy || fail "autodeploy of a newer release failed"
bin_is "$sha_b" || fail "autodeploy did not deploy the newest release"
: > "$FAKE_LOG"; autodeploy
[[ ! -s "$FAKE_LOG" && ! -s "$tmp/log/autodeploy.out" ]] || fail "autodeploy acted or logged although the newest release runs"

# An unreachable releases API fails the unit, so it shows in systemctl --failed, and changes nothing.
: > "$FAKE_LOG"
FAKE_API_FAIL=1 autodeploy && fail "autodeploy reported success although the releases API failed"
! grep -q "systemctl" "$FAKE_LOG" || fail "autodeploy acted although the releases API failed"

# After a manual rollback the timer stays quiet until a newer release is published.
deploy --db-restored "$sha_a" >/dev/null 2>&1
: > "$FAKE_LOG"; autodeploy
bin_is "$sha_a" || fail "autodeploy undid a manual rollback"

# An unhealthy release is rolled back and left to an operator.
api "$sha_c" "$sha_b"
echo 1 > "$FAKE_HEALTH_FAILS"
if autodeploy; then fail "an unhealthy release was reported as deployed"; fi
bin_is "$sha_a" || fail "an unhealthy release was not rolled back"
[[ "$(cat "$CRAWLER_ROOT/autodeploy.handled")" == "$sha_c" ]] || fail "an unhealthy release would be retried"

# A release that adds migrations is deployed unattended, backed up first.
api "$sha_d" "$sha_c"
: > "$FAKE_LOG"
autodeploy || fail "autodeploy did not deploy a release with migrations"
bin_is "$sha_d" || fail "autodeploy did not switch to the release with migrations"
backed_up || fail "autodeploy deployed a release with migrations without a backup"

# An unhealthy release that brought migrations is not rolled back: the build it replaced cannot run
# on the migrated database. It stays, exit 4, with the restore to go back.
sha_i="$(printf '3%.0s' {1..40})"
touch "$alt/migrations/99990102000000_more.sql"
bash "$alt/scripts/linux/package-release.sh" "$sha_i" "$tmp/build" "$tmp/releases-out" >/dev/null
rm "$alt/migrations/99990102000000_more.sql"
echo 1 > "$FAKE_HEALTH_FAILS"
status=0; deploy --unattended "$sha_i" > "$tmp/log/unhealthy.out" 2>&1 || status=$?
[[ "$status" -eq 4 ]] || fail "an unhealthy unattended release with migrations exited ${status}, not 4"
bin_is "$sha_i" || fail "an unhealthy release with migrations was rolled back onto its migrated database"
grep -q -- "--db-restored ${sha_d}" "$tmp/log/unhealthy.out" || fail "an unhealthy release with migrations printed no restore hint"
deploy --db-restored "$sha_d" >/dev/null 2>&1 || fail "the rollback after a restore failed"


# Unattended mode leaves a rollback over applied migrations to an operator (exit 3), so autodeploy
# does not retry it like a lock conflict.
status=0; deploy --unattended "$sha_a" >/dev/null 2>&1 || status=$?
[[ "$status" -eq 3 ]] || fail "an unattended rollback over applied migrations exited ${status}, not 3"
bin_is "$sha_d" || fail "an unattended rollback over applied migrations switched"

# Migration checksums: a release that changes an applied migration cannot run on the migrated
# database, so it is refused in both directions until the database is restored, never deployed
# unattended.
echo 'SELECT 1;' > "$alt/migrations/99990101000000_extra.sql"
bash "$alt/scripts/linux/package-release.sh" "$sha_e" "$tmp/build" "$tmp/releases-out" >/dev/null
status=0; deploy --unattended "$sha_e" >/dev/null 2>&1 || status=$?
[[ "$status" -eq 3 ]] || fail "a release that changes a migration was deployed unattended (exit ${status})"
if deploy "$sha_e" >/dev/null 2>&1; then fail "a release that changes an applied migration was deployed"; fi
deploy --db-restored "$sha_e" >/dev/null 2>&1 || fail "the release that changes a migration was not deployed"
if deploy "$sha_d" >/dev/null 2>&1; then fail "a rollback over a changed migration was allowed"; fi
bin_is "$sha_e" || fail "a refused rollback switched"

# The health check waits CRAWLER_HEALTH_TIMEOUT seconds, long enough for startup migrations.
echo 40 > "$FAKE_HEALTH_FAILS"
CRAWLER_HEALTH_TIMEOUT=60 deploy "$sha_e" >/dev/null 2>&1 || fail "a build that became healthy within CRAWLER_HEALTH_TIMEOUT was rolled back"
rm -f "$FAKE_HEALTH_FAILS"

# A health body that answers but does not say ok is unhealthy, whatever its whitespace.
status=0; FAKE_HEALTH_BODY=$'{\n  "ok": false\n}' deploy "$sha_e" >/dev/null 2>&1 || status=$?
[[ "$status" -eq 4 ]] || fail "a health body with \"ok\": false was taken as healthy (exit ${status})"

# The timer never downgrades: a release of an older commit, published later, is skipped once,
# and a failed comparison is retried.
api "$sha_c" "$sha_e"
: > "$FAKE_LOG"
FAKE_COMPARE_FAIL=1 autodeploy && fail "autodeploy went on without comparing the commits"
[[ "$(cat "$CRAWLER_ROOT/autodeploy.handled")" != "$sha_c" ]] || fail "a failed comparison would not be retried"
autodeploy || fail "skipping an older release failed the unit"
bin_is "$sha_e" || fail "autodeploy downgraded to an older commit"
! grep -q "stop" "$FAKE_LOG" || fail "autodeploy stopped the services for an older commit"
[[ "$(cat "$CRAWLER_ROOT/autodeploy.handled")" == "$sha_c" ]] || fail "an older release would be compared again every run"

# A host without the agent runner stops and starts only the server.
rm -f "$FAKE_UNITS/review-agent-runner"
FAKE_MISSING_UNITS=review-agent-runner deploy "$sha_e" >/dev/null 2>&1 || fail "a deploy failed on a host without review-agent-runner.service"
active crawler-server || fail "crawler-server not started on a host without the agent runner"
touch "$FAKE_UNITS/review-agent-runner"

# A server that does not stop is not switched under, and is left running.
if FAKE_STUCK_UNITS=crawler-server deploy --db-restored "$sha_d" >/dev/null 2>&1; then fail "deployed while crawler-server was still active"; fi
bin_is "$sha_e" || fail "switched while crawler-server was still active"

# A failure between the switch and the start (here daemon-reload) switches back to the running
# build and starts it again: the new build was never health-checked. Exit 4, so autodeploy does not
# stop the services again at every run.
status=0; FAKE_FAIL_DAEMON_RELOAD=1 deploy --db-restored --install-units "$sha_d" >/dev/null 2>&1 || status=$?
[[ "$status" -eq 4 ]] || fail "a failed daemon-reload exited ${status}, not 4"
bin_is "$sha_e" || fail "a failed deploy left the build it switched to, not the one it replaced"
if ! active crawler-server || ! active review-agent-runner; then fail "the services stayed stopped after a failed deploy"; fi

# GitHub does not list releases in date order (#3403): the release published last is deployed, even
# when the running one is listed first, and a draft or another workflow's release does not count.
bash "$alt/scripts/linux/package-release.sh" "$sha_f" "$tmp/build" "$tmp/releases-out" >/dev/null
api_dated "${sha_e}@2026-02-01T10:00:00Z" "${sha_f}@2026-02-01T16:00:00Z" "${sha_c}@2026-02-01T11:00:00Z"
sed -i 's/}\]$/},{"tag_name":"crawler-'"$sha_g"'","draft":true,"published_at":null},{"tag_name":"backend-1","published_at":"2099-01-01T00:00:00Z"}]/' "$FAKE_API_JSON"
autodeploy || fail "autodeploy of a release published after the listed-first running one failed"
bin_is "$sha_f" || fail "autodeploy took the first listed release, not the one published last"

# A newest release that stays undeployed says so at every run, without failing the unit.
deploy "$sha_e" >/dev/null 2>&1 || fail "the manual rollback to ${sha_e} failed"
: > "$FAKE_LOG"; autodeploy || fail "a newest release left to an operator failed the unit"
bin_is "$sha_e" && ! grep -q "systemctl" "$FAKE_LOG" || fail "autodeploy undid a manual rollback"
grep -q "the newest release ${sha_f} does not run" "$tmp/log/autodeploy.out" || fail "an undeployed newest release was not logged"

# An answer that is not a whole list, a release tag it cannot read or that has no publication time
# after it, or a crawler release with an unreadable one fails the unit and changes nothing, even when
# a release it names is packaged.
bash "$alt/scripts/linux/package-release.sh" "$sha_g" "$tmp/build" "$tmp/releases-out" >/dev/null
unreadable_lists=(
  '{"message": "API rate limit exceeded"}'
  "[{\"published_at\":\"2026-03-01T00:00:00Z\",\"tag_name\":\"crawler-${sha_g}\"}]"
  "[{\"tag_name\":\"crawler-${sha_g}\",\"published_at\":\"2026-03-01T00:00:00.5Z\"},{\"tag_name\":\"crawler-${sha_c}\",\"published_at\":\"2026-01-01T00:00:00Z\"}]"
  "[{\"tag_name\":\"crawler-${sha_g}\",\"published_at\":\"\"},{\"tag_name\":\"crawler-${sha_c}\",\"published_at\":\"2026-01-01T00:00:00Z\"}]"
  "[{\"tag_name\":\"crawler-${sha_c}\"},{\"tag_name\":\"crawler-${sha_g}\",\"published_at\":\"2026-03-01T00:00:00Z\"}]"
  "[{\"tag_name\":\"crawler-${sha_g}\",\"published_at\":\"2026-03-01T00:00:00Z\"},{\"tag_name\":\"backend-1\"}]"
  "[{\"published_at\":\"2026-03-01T00:00:00Z\"},{\"tag_name\":\"crawler-${sha_c}\",\"published_at\":\"2026-01-01T00:00:00Z\"}]"
  "[{\"tag_name\" : \"crawler-${sha_g}\",\"published_at\" : \"2026-03-01T00:00:00Z\"}]"
  "[{\"tag_name\":\"crawler-${sha_g}\",\"published_at\":\"2026-03-01T00:00:00Z\",\"body\":\"cut"
)
for list in "${unreadable_lists[@]}"; do
  printf '%s\n' "$list" > "$FAKE_API_JSON"
  : > "$FAKE_LOG"
  autodeploy && fail "autodeploy took an unreadable releases list for one without a newer release: ${list}"
  grep -q "could not read the releases list" "$tmp/log/autodeploy.out" || fail "an unreadable releases list was not reported as one: ${list}"
  bin_is "$sha_e" && ! grep -q "systemctl" "$FAKE_LOG" || fail "autodeploy acted on an unreadable releases list: ${list}"
done

# A pretty-printed list is read like a compact one, and a release text that says "tag_name" is not a
# tag: the newest release, which runs, is found and nothing happens.
printf '[\n  {\n    "tag_name": "crawler-%s",\n    "name": "tag_name",\n    "published_at": "2026-04-01T00:00:00Z"\n  },\n  {\n    "tag_name": "crawler-%s",\n    "published_at": "2026-03-01T00:00:00Z"\n  }\n]\n' "$sha_e" "$sha_g" > "$FAKE_API_JSON"
: > "$FAKE_LOG"
autodeploy || fail "autodeploy failed on a pretty-printed releases list"
[[ ! -s "$FAKE_LOG" && ! -s "$tmp/log/autodeploy.out" ]] || fail "autodeploy did not find the running release in a pretty-printed list"

# An empty list, or one without crawler releases, is readable: the run succeeds and deploys nothing.
for list in '[]' '[{"tag_name":"backend-1","published_at":"2026-03-01T00:00:00Z"}]'; do
  printf '%s\n' "$list" > "$FAKE_API_JSON"
  autodeploy || fail "autodeploy failed on a readable list without crawler releases: ${list}"
  grep -q "no crawler release found" "$tmp/log/autodeploy.out" || fail "a list without crawler releases was not reported as one: ${list}"
done

# --- A legacy host: rollback to the adopted binaries, partial releases and pruning. ---
export CRAWLER_ROOT="$tmp/opt3"
mkdir -p "$CRAWLER_ROOT/bin"; echo legacy > "$CRAWLER_ROOT/bin/server"
echo 1 > "$FAKE_HEALTH_FAILS"
status=0; deploy "$sha_a" > "$tmp/log/legacy.out" 2>&1 || status=$?
[[ "$status" -eq 4 ]] || fail "an unhealthy first deploy exited ${status}, not 4"
legacy_name="$(basename "$(ls -d "$CRAWLER_ROOT"/releases/legacy-*)")"
grep -q -- "--db-restored ${legacy_name}" "$tmp/log/legacy.out" || fail "the first deploy on a legacy host printed no usable rollback hint"
if deploy "$legacy_name" >/dev/null 2>&1; then fail "a rollback to binaries with unknown migrations was allowed"; fi
deploy --db-restored "$legacy_name" >/dev/null 2>&1 || fail "the rollback to the legacy binaries failed"
bin_is "$legacy_name" && [[ "$(cat "$CRAWLER_ROOT/bin/server")" == legacy ]] || fail "not rolled back to the legacy binaries"

# A release directory an interrupted deploy left without its completion marker is fetched again,
# and an abandoned download directory is removed.
mkdir -p "$CRAWLER_ROOT/releases/$sha_b" "$CRAWLER_ROOT/releases/.incoming-old"
echo "$sha_b" > "$CRAWLER_ROOT/releases/$sha_b/SOURCE_SHA"
deploy "$sha_b" >/dev/null 2>&1 || fail "the deploy over a partial release failed"
[[ -x "$CRAWLER_ROOT/bin/server" && -f "$CRAWLER_ROOT/bin/.complete" ]] || fail "a partial release directory was trusted"
if compgen -G "$CRAWLER_ROOT/releases/.*-*" >/dev/null; then fail "temporary release directories were left behind"; fi

# More than five releases: the least recently deployed go, the legacy binaries stay, and a healthy
# deploy exits 0 even when the last directory pruning looks at is kept. $sha_a was unpacked before
# $sha_b but is deployed again after it, so $sha_b goes.
for sha in "$sha_f" "$sha_g" "$sha_h"; do bash "$SCRIPT_DIR/package-release.sh" "$sha" "$tmp/build" "$tmp/releases-out" >/dev/null; done
touch -d 2020-01-01 "$CRAWLER_ROOT/releases/$legacy_name"
for sha in "$sha_a" "$sha_c" "$sha_f" "$sha_g" "$sha_d"; do
  deploy "$sha" > "$tmp/log/prune.out" 2>&1 || { cat "$tmp/log/prune.out" >&2; fail "a healthy deploy of ${sha} failed while pruning"; }
done
[[ "$(ls -d "$CRAWLER_ROOT"/releases/*/ | wc -l)" -eq 6 && -d "$CRAWLER_ROOT/releases/$legacy_name" ]] || fail "pruning kept the wrong releases"
[[ ! -d "$CRAWLER_ROOT/releases/$sha_b" ]] || fail "the least recently deployed release was not pruned"

# Pruning follows deploys, not unpacking: after a rollback to the oldest unpacked release and a
# new deploy, the rollback target stays and the least recently deployed release goes.
deploy --db-restored "$sha_a" >/dev/null 2>&1 || fail "the rollback to ${sha_a} failed"
deploy "$sha_h" >/dev/null 2>&1 || fail "the deploy after the rollback failed"
[[ -d "$CRAWLER_ROOT/releases/$sha_a" ]] || fail "the build a deploy replaced was pruned"
[[ ! -d "$CRAWLER_ROOT/releases/$sha_c" ]] || fail "the least recently deployed release was kept"
[[ -d "$CRAWLER_ROOT/releases/$legacy_name" ]] || fail "the legacy binaries were pruned"

# The shipped timer's only trigger is OnCalendar, so a drop-in can replace the schedule.
timer="$SCRIPT_DIR/crawler-autodeploy.timer"
if ! grep -q '^OnCalendar=' "$timer" || grep -Eq '^On(Boot|Startup|Active|UnitActive|UnitInactive)Sec=' "$timer"; then
  fail "the timer has triggers besides OnCalendar"
fi

echo "deploy.test.sh: all checks passed"
