#!/usr/bin/env bash
# Publishes the RAID and NVMe health of the host as two AuraHistoria/Host metrics
# (host/prod/README.md#monitoring). Run as root: SMART needs it. The 15-minute timer
# aura-prod-disk-health runs it.
#
# Usage: sudo host/prod/disk-health.sh
#   DiskFaults       missing RAID members, plus drives with an NVMe critical warning (spare
#                    below threshold, temperature, degraded reliability, read-only), plus
#                    drives or arrays it could not read
#   DiskWearPercent  the highest NVMe "percentage used" (rated endurance consumed)
set -euo pipefail

readonly NAMESPACE=AuraHistoria/Host
readonly AWS_ENV=/etc/aura-historia/prod/secrets/aws.env

log() { printf '==> %s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

# The value of KEY in an env file; empty when unset. Values are never printed.
value_of() { sed -n "s/^$1=//p" "$2" | tail -n 1; }

main() {
  [[ ${EUID} -eq 0 ]] || fail "run as root (sudo $0)"
  local faults=0 wear=0 missing drive smart warning used drives=0

  # A member status like [U_] marks each missing member with an underscore; no status at all
  # (no array, or /proc/mdstat unreadable) counts as one fault.
  missing="$(grep -oE '\[[U_]+\]' /proc/mdstat | tr -cd '_' | wc -c)" || missing=1
  faults=$((faults + missing))
  log "RAID: ${missing} missing member(s)"

  for drive in /dev/nvme[0-9] /dev/nvme[0-9][0-9]; do
    [[ -c ${drive} ]] || continue
    drives=$((drives + 1))
    if ! smart="$(nvme smart-log "${drive}" --output-format=json)"; then
      log "${drive}: SMART log unreadable"; faults=$((faults + 1)); continue
    fi
    # nvme-cli prints critical_warning as a number, or as an object with --verbose.
    warning="$(jq '.critical_warning | if type == "object" then .value else . end' <<<"${smart}")"
    used="$(jq '.percent_used // .percentage_used' <<<"${smart}")"
    log "${drive}: critical_warning=${warning} percent_used=${used}" \
      "available_spare=$(jq '.avail_spare' <<<"${smart}") media_errors=$(jq '.media_errors' <<<"${smart}")"
    [[ ${warning} == 0 ]] || faults=$((faults + 1))
    [[ ${used} =~ ^[0-9]+$ ]] || { faults=$((faults + 1)); continue; }
    if ((used > wear)); then wear=${used}; fi
  done
  ((drives > 0)) || { log "no NVMe drive found"; faults=$((faults + 1)); }

  AWS_ACCESS_KEY_ID="$(value_of AWS_ACCESS_KEY_ID "${AWS_ENV}")" \
  AWS_SECRET_ACCESS_KEY="$(value_of AWS_SECRET_ACCESS_KEY "${AWS_ENV}")" \
  AWS_REGION=eu-central-1 AWS_EC2_METADATA_DISABLED=true \
    aws cloudwatch put-metric-data --namespace "${NAMESPACE}" --metric-data \
      "MetricName=DiskFaults,Value=${faults},Unit=Count" \
      "MetricName=DiskWearPercent,Value=${wear},Unit=Percent"
  log "published DiskFaults=${faults} DiskWearPercent=${wear}"
}

main "$@"
