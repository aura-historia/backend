#!/usr/bin/env bash
# Replays a corpus with one evaluator binary in parallel shards and merges them into one replay file.
#
#   replay.sh BIN CORPUS OUT [SHARDS]
#
# `split` deals the corpus lines round-robin to SHARDS replay processes (default: half the CPUs),
# each streaming its share, so the corpus is never held in memory. `analyze.py merge` then joins
# the shard outputs and adds up their summaries. OUT exists only after a run in which every shard
# completed; any failure exits nonzero and leaves no OUT, so a later step cannot read a stale one.
set -euo pipefail
if [[ $# -lt 3 ]]; then
  echo "usage: $0 BIN CORPUS OUT [SHARDS]" >&2
  exit 2
fi
bin=$(realpath "$1") corpus=$2 out=$3 shards=${4:-$(( ($(nproc) + 1) / 2 ))}
here=$(dirname "$(realpath "$0")")
if [[ -e "$out" && "$(realpath "$out")" == "$(realpath "$corpus")" ]]; then
  echo "replay.sh: OUT must not be the corpus" >&2
  exit 2
fi
umask 077
rm -f "$out" "$out".shard.*
trap 'rm -f "$out".shard.*' EXIT
BIN="$bin" split -n "r/$shards" --filter='"$BIN" --input /dev/stdin --output "$FILE" >/dev/null' \
  "$corpus" "$out.shard."
python3 -I "$here/analyze.py" merge "$out" "$out".shard.*
