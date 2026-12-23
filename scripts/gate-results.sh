#!/usr/bin/env bash
set -euo pipefail

results=$(jq -r 'to_entries[] | "\(.key) \(.value.result)"' | tr -d '\r')
if [[ -z "$results" ]]; then
  echo "no job results to judge" >&2
  exit 1
fi

status=0
while read -r job result; do
  printf '%s: %s\n' "$job" "$result"
  if [[ "$result" != success ]]; then
    printf '%s must be success, not %s\n' "$job" "$result" >&2
    status=1
  fi
done <<< "$results"
exit "$status"
