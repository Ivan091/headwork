#!/usr/bin/env bash
set -euo pipefail

needs=$(cat)
results=$(jq -r 'to_entries[] | "\(.key) \(.value.result)"' <<< "$needs" | tr -d '\r')
if [[ -z "$results" ]]; then
  echo "no job results to judge" >&2
  exit 1
fi

docs_only=$(jq -r '.["build-linux"] | .result == "success" and .outputs.docs_only == "true"' <<< "$needs" | tr -d '\r')

status=0
while read -r job result; do
  printf '%s: %s\n' "$job" "$result"
  if [[ "$job" == test-linux && "$result" == skipped && "$docs_only" == true ]]; then
    continue
  fi
  if [[ "$result" != success ]]; then
    printf '%s must be success, not %s\n' "$job" "$result" >&2
    status=1
  fi
done <<< "$results"
exit "$status"
