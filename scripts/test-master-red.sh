#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/failing-tests.sh"

got="$(failing_tests <"$here/fixtures/master-red-log.txt")"
want='headwork::tick low_disk_space_warns_once_and_clears_when_space_returns'
if [[ "$got" != "$want" ]]; then
    printf 'failing_tests: got %s, want %s\n' "$got" "$want" >&2
    exit 1
fi
