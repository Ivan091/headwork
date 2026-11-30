#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

expect() {
  local want=$1 label=$2 got=0
  (cd "$dir" && bash "$root/scripts/migration-numbers.sh" m migrate.rs none 2> /dev/null) || got=$?
  if [[ "$got" != "$want" ]]; then
    echo "migration numbers test failed: $label (want exit $want, got $got)" >&2
    exit 1
  fi
}

setup() {
  rm -rf "$dir/m" "$dir/migrate.rs"
  mkdir "$dir/m"
  : > "$dir/migrate.rs"
  for f in "$@"; do
    : > "$dir/m/$f"
    printf 'include_str!("../migrations/%s"),\n' "$f" >> "$dir/migrate.rs"
  done
}

setup 0001_a.sql 0002_b.sql
expect 0 'contiguous and listed'

setup 0001_a.sql 0002_b.sql 0002_c.sql
expect 1 'duplicate number'

setup 0001_a.sql 0003_c.sql
expect 1 'gap'

setup 0001_a.sql 0002_b.sql
: > "$dir/m/0003_c.sql"
expect 1 'file missing from the list'

setup 0001_a.sql 0002_b.sql
printf 'x' > "$dir/m/bad.sql"
expect 1 'badly named file'


repo="$dir/repo"
mkdir -p "$repo/m"
(
  cd "$repo"
  git init -q -b master
  git config user.email t@t
  git config user.name t
  : > m/0001_a.sql
  printf 'include_str!("../migrations/0001_a.sql"),\n' > migrate.rs
  git add -A
  git commit -q -m base
  git checkout -q -b feature
  : > m/0002_x.sql
  printf 'include_str!("../migrations/0002_x.sql"),\n' >> migrate.rs
  git add -A
  git commit -q -m feature
  git checkout -q master
  : > m/0002_y.sql
  printf 'include_str!("../migrations/0002_y.sql"),\n' >> migrate.rs
  git add -A
  git commit -q -m other
  git checkout -q feature
)
run_base() {
  (cd "$repo" && bash "$root/scripts/migration-numbers.sh" m migrate.rs "$1" 2> "$dir/err") && return 0
  return 1
}

if run_base master; then
  echo "migration numbers test failed: number taken on the base passed" >&2
  exit 1
fi
if ! grep -q 'renumber it to 0003' "$dir/err"; then
  echo "migration numbers test failed: no renumber hint" >&2
  cat "$dir/err" >&2
  exit 1
fi

if ! run_base nosuchbase || ! grep -q 'not found' "$dir/err"; then
  echo "migration numbers test failed: a missing base must warn and pass" >&2
  exit 1
fi

(
  cd "$repo"
  git checkout -q master
  git checkout -q -b free
  : > m/0003_z.sql
  printf 'include_str!("../migrations/0003_z.sql"),
' >> migrate.rs
  git add -A
  git commit -q -m free
)
if ! run_base master; then
  echo "migration numbers test failed: a free number was refused" >&2
  cat "$dir/err" >&2
  exit 1
fi

echo "migration numbers tests passed"
