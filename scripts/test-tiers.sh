#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

junit=${1:-target/nextest/ci/junit.xml}
slow_limit=${SHORT_TEST_LIMIT:-5}
fast_limit=${LONG_BINARY_LIMIT:-0.5}
long_binaries=${LONG_BINARIES:-park_resume epic_runner config_sync close_import migrate}

if [[ ! -f "$junit" ]]; then
  printf 'no JUnit file at %s: run the tests with the ci or full profile first\n' "$junit"
  exit 0
fi

rows=$(awk '
  function attr(line, name,    m) {
    if (match(line, name "=\"[^\"]*\"")) {
      m = substr(line, RSTART + length(name) + 2, RLENGTH - length(name) - 3)
      return m
    }
    return ""
  }
  /<testcase / { printf "%s\t%s\t%s\n", attr($0, "classname"), attr($0, "name"), attr($0, "time") }
' "$junit")

is_long() {
  local binary=$1 name
  for name in $long_binaries; do
    if [[ "$binary" == *"$name" ]]; then
      return 0
    fi
  done
  return 1
}

printf 'tier audit of %s (report only)\n' "$junit"

printf '\nshort-tier tests over %s s:\n' "$slow_limit"
found=false
while IFS=$'\t' read -r binary name seconds; do
  [[ -n "$binary" ]] || continue
  if is_long "$binary"; then
    continue
  fi
  if awk -v t="$seconds" -v l="$slow_limit" 'BEGIN { exit !(t > l) }'; then
    printf '  %8s s  %s %s\n' "$seconds" "$binary" "$name"
    found=true
  fi
done <<< "$rows"
if [[ "$found" == false ]]; then
  printf '  none\n'
fi

printf '\nlong-tier binaries whose tests are all under %s s:\n' "$fast_limit"
found=false
for name in $long_binaries; do
  slowest=$(awk -F'\t' -v n="$name" '
    $1 ~ (n "$") { seen = 1; if ($3 + 0 > max) max = $3 + 0 }
    END { if (seen) printf "%s", max; else printf "-" }
  ' <<< "$rows")
  if [[ "$slowest" == "-" ]]; then
    printf '  %s: not in the JUnit\n' "$name"
  elif awk -v t="$slowest" -v l="$fast_limit" 'BEGIN { exit !(t < l) }'; then
    printf '  %s: slowest test %s s\n' "$name" "$slowest"
    found=true
  fi
done
if [[ "$found" == false ]]; then
  printf '  none\n'
fi
