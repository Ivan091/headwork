#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: release-ancestry.sh <release-commit> <prs.json>" >&2
  exit 2
fi
head=$1
prs=$2

missing=0
while IFS=$'\t' read -r number oid; do
  [[ -n "$number" ]] || continue
  if [[ -z "$oid" ]] || ! git merge-base --is-ancestor "$oid" "$head" 2> /dev/null; then
    printf 'pull request #%s (merge commit %s) is not in %s\n' "$number" "${oid:-none}" "$head" >&2
    missing=1
  fi
done < <(jq -r '.[] | [.number, (.mergeCommit.oid // "")] | @tsv' "$prs" | tr -d '\r')
exit "$missing"
