#!/usr/bin/env bash
set -euo pipefail

snapshot_file="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/system-temp-before.txt"

system_temp() {
  local dir=${SYSTEM_TEMP:-${TEMP:-${TMPDIR:-/tmp}}}
  if command -v cygpath > /dev/null 2>&1; then
    dir=$(cygpath -u "$dir")
  fi
  printf '%s\n' "$dir"
}

list() {
  find "$(system_temp)" -maxdepth 1 -name '.tmp*' 2> /dev/null | sort
}

case "${1:-}" in
  snapshot)
    list > "$snapshot_file"
    ;;
  check)
    added=$(list | comm -13 "$snapshot_file" -)
    if [[ -n "$added" ]]; then
      printf 'tests wrote temporary folders to the system temp:\n%s\n' "$added" >&2
      exit 1
    fi
    ;;
  *)
    printf 'usage: scripts/system-temp.sh snapshot|check\n' >&2
    exit 2
    ;;
esac
