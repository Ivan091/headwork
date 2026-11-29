#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

baseline=scripts/dated-tests.txt
pattern='\b20[2-9][0-9]-[01][0-9]-[0-3][0-9]'

if [[ "${1:-}" == "--write" ]]; then
  git ls-files 'crates/*/tests/*.rs' | while read -r f; do
    n=$(grep -cE "$pattern" "$f" || true)
    if [[ "$n" -gt 0 ]]; then printf '%s %s\n' "$f" "$n"; fi
  done > "$baseline"
  exit 0
fi

fail=0
while read -r f; do
  n=$(grep -cE "$pattern" "$f" || true)
  [[ "$n" -gt 0 ]] || continue
  allowed=$(awk -v f="$f" '$1 == f { print $2 }' "$baseline")
  if [[ "$n" -gt "${allowed:-0}" ]]; then
    printf '%s: %s literal dates, %s allowed in %s\n' "$f" "$n" "${allowed:-0}" "$baseline"
    fail=1
  fi
done < <(git ls-files 'crates/*/tests/*.rs')
if [[ "$fail" == 1 ]]; then
  printf 'a literal date in a test ages out against the real clock; derive it from now,\n'
  printf 'or run scripts/dated-tests.sh --write when it is intended\n'
  exit 1
fi
