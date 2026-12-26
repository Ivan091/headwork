#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

baseline=scripts/dated-tests.txt
pattern='\b20[2-9][0-9]-[01][0-9]-[0-3][0-9]'

counts() {
  git ls-files -z 'crates/*/tests/*.rs' | xargs -0 grep -cHE "$pattern" || true
}

if [[ "${1:-}" == "--write" ]]; then
  counts | awk -F: '$2 > 0 { print $1 " " $2 }' > "$baseline"
  exit 0
fi

if ! counts | awk -v baseline="$baseline" '
  FILENAME == baseline { allowed[$1] = $2; next }
  {
    split($0, part, ":")
    limit = (part[1] in allowed) ? allowed[part[1]] : 0
    if (part[2] + 0 > limit + 0) {
      printf "%s: %s literal dates, %s allowed in %s\n", part[1], part[2], limit, baseline
      fail = 1
    }
  }
  END { exit fail }
' "$baseline" -; then
  printf 'a literal date in a test ages out against the real clock; derive it from now,\n'
  printf 'or run scripts/dated-tests.sh --write when it is intended\n'
  exit 1
fi
