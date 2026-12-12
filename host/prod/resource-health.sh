#!/usr/bin/env bash
# Publishes the host's resource health as four AuraHistoria/Host metrics
# (host/prod/README.md#monitoring). Run as root: Docker's restart counts need it. The 5-minute
# timer aura-prod-resource-health runs it.
#
# Usage: sudo host/prod/resource-health.sh
#   OomKills               processes the OOM killer ended in the serving and pipeline tiers
#                          since the last run
#   ContainerRestarts      restarts of all containers since the last run, by their restart
#                          policy; deploys and new containers do not count
#   MemoryPressurePercent  Tier=serving: the share of the last 5 minutes in which a serving task
#   IoPressurePercent      waited for memory or I/O (PSI "some" avg300)
# The first run only records the counters, so it publishes no OOM kills or restarts.
set -euo pipefail

readonly NAMESPACE=AuraHistoria/Host
readonly AWS_ENV=/etc/aura-historia/prod/secrets/aws.env
readonly CGROUP=/sys/fs/cgroup
readonly STATE=/var/lib/aura-historia/prod/resource-health

log() { printf '==> %s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

# The value of KEY in an env file; empty when unset. Values are never printed.
value_of() { sed -n "s/^$1=//p" "$2" | tail -n 1; }

# Hierarchical, so a container that hits its own memory limit counts in its tier.
oom_kills() { sed -n 's/^oom_kill //p' "${CGROUP}/$1.slice/memory.events"; }

# The "some" avg300 of a tier's pressure file, a percentage.
pressure() { sed -n 's/^some .*avg300=\([0-9.]*\) .*/\1/p' "${CGROUP}/$1.slice/$2.pressure"; }

main() {
  [[ ${EUID} -eq 0 ]] || fail "run as root (sudo $0)"
  install -d -m 0700 "${STATE}"
  local oom now_oom memory io restarts=0 first=false
  [[ -f ${STATE}/oom && -f ${STATE}/restarts ]] || first=true

  now_oom=$(($(oom_kills aura_serving) + $(oom_kills aura_pipeline)))
  # The counter restarts at zero with the host.
  oom=$((now_oom - $(cat "${STATE}/oom" 2>/dev/null || echo 0)))
  ((oom >= 0)) || oom=${now_oom}

  # Restarts per container ID: a container not seen before counts the restarts it has had.
  # An ops job's container may be removed between the listing and the inspection.
  # shellcheck disable=SC2046
  docker inspect --format '{{.Id}} {{.RestartCount}}' $(docker ps -aq) >"${STATE}/restarts.new" || true
  [[ -s ${STATE}/restarts.new ]] || fail "no container could be inspected"
  if [[ ${first} == false ]]; then
    restarts="$(awk 'NR == FNR { seen[$1] = $2; next }
      { delta = $2 - seen[$1]; if (delta > 0) sum += delta } END { print sum + 0 }' \
      "${STATE}/restarts" "${STATE}/restarts.new")"
  fi
  [[ ${first} == false ]] || oom=0

  memory="$(pressure aura_serving memory)"
  io="$(pressure aura_serving io)"
  [[ -n ${memory} && -n ${io} ]] || fail "serving tier pressure unreadable"

  AWS_ACCESS_KEY_ID="$(value_of AWS_ACCESS_KEY_ID "${AWS_ENV}")" \
  AWS_SECRET_ACCESS_KEY="$(value_of AWS_SECRET_ACCESS_KEY "${AWS_ENV}")" \
  AWS_REGION=eu-central-1 AWS_EC2_METADATA_DISABLED=true \
    aws cloudwatch put-metric-data --namespace "${NAMESPACE}" --metric-data \
      "MetricName=OomKills,Value=${oom},Unit=Count" \
      "MetricName=ContainerRestarts,Value=${restarts},Unit=Count" \
      "MetricName=MemoryPressurePercent,Dimensions=[{Name=Tier,Value=serving}],Value=${memory},Unit=Percent" \
      "MetricName=IoPressurePercent,Dimensions=[{Name=Tier,Value=serving}],Value=${io},Unit=Percent"
  # Only a published round advances the counters, so a failed publish is counted next time.
  echo "${now_oom}" >"${STATE}/oom"
  mv "${STATE}/restarts.new" "${STATE}/restarts"
  log "published OomKills=${oom} ContainerRestarts=${restarts} MemoryPressurePercent=${memory} IoPressurePercent=${io}"
}

main "$@"
