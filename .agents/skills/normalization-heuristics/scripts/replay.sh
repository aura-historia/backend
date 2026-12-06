#!/usr/bin/env bash
# Replays a corpus with one evaluator binary in parallel shards and merges them into one replay file.
#
#   replay.sh BIN CORPUS OUT [SHARDS]
#
# `split` deals the corpus lines round-robin to SHARDS replay processes (default: half the CPUs),
# each streaming its share, so neither the corpus nor a replay is ever held in memory.
# `analyze.py merge` then joins the shard outputs and adds up their summaries; the shards are
# removed. Exit status 1 means a shard did not complete.
set -euo pipefail
if [[ $# -lt 3 ]]; then
  echo "usage: $0 BIN CORPUS OUT [SHARDS]" >&2
  exit 2
fi
bin=$(realpath "$1") corpus=$2 out=$3 shards=${4:-$(( ($(nproc) + 1) / 2 ))}
here=$(dirname "$(realpath "$0")")
umask 077
rm -f "$out".shard.*
BIN="$bin" split -n "r/$shards" --filter='"$BIN" --input /dev/stdin --output "$FILE" >/dev/null' \
  "$corpus" "$out.shard."
status=0
python3 -I "$here/analyze.py" merge "$out" "$out".shard.* || status=$?
rm -f "$out".shard.*
exit "$status"
