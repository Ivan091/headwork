#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/gate-results.sh <event>, with the needs context of the gate job as JSON on standard input'
event=${1:?$usage}

results=$(jq -r 'to_entries[] | "\(.key) \(.value.result)"' | tr -d '\r')
if [[ -z "$results" ]]; then
  echo "no job results to judge" >&2
  exit 1
fi

status=0
while read -r job result; do
  printf '%s: %s\n' "$job" "$result"
  if [[ "$result" == success ]]; then
    continue
  fi
  if [[ "$job" == macos && "$result" == skipped && "$event" == pull_request ]]; then
    continue
  fi
  printf '%s must not be %s on a %s run\n' "$job" "$result" "$event" >&2
  status=1
done <<< "$results"
exit "$status"
