#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/docs-only.sh <event> [repository root] < changed-paths'
event=${1:?$usage}
root=${2:-$(cd "$(dirname "$0")/.." && pwd)}

full() {
  echo false
  exit 0
}

[[ "$event" == pull_request ]] || full
count=0
while IFS= read -r path || [[ -n "$path" ]]; do
  case "$path" in
    docs/*.md | README.md | CLAUDE.md) ;;
    *) full ;;
  esac
  found=0
  grep -rqF -- "../$path" "$root/crates" || found=$?
  (( found == 1 )) || full
  count=$((count + 1))
done
(( count > 0 )) || full
echo true
