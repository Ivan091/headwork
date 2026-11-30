#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/migration-numbers.sh [<migrations-dir> <migrate.rs> [<base-ref>]]'
dir=${1:-crates/store/migrations}
list=${2:-crates/store/src/migrate.rs}
base=${3:-origin/master}

fail=0
numbers=()
for f in "$dir"/*.sql; do
  name=$(basename "$f")
  if ! [[ "$name" =~ ^[0-9]{4}_[a-z0-9_]+\.sql$ ]]; then
    echo "store migration '$name' is not named NNNN_slug.sql" >&2
    exit 1
  fi
  numbers+=("${name:0:4}")
done

dups=$(printf '%s\n' "${numbers[@]}" | sort | uniq -d)
if [[ -n "$dups" ]]; then
  for n in $dups; do
    echo "store migration number $n is used twice: $(cd "$dir" && ls "$n"_*.sql | tr '\n' ' ')" >&2
  done
  next=$(printf '%s\n' "${numbers[@]}" | sort | tail -1)
  echo "renumber the newer one to $(printf '%04d' $((10#$next + 1))) (file name and the include_str! line in $list), then push again" >&2
  fail=1
fi

expected=1
for n in $(printf '%s\n' "${numbers[@]}" | sort -u); do
  if ((10#$n != expected)); then
    echo "store migrations skip from $(printf '%04d' $((expected - 1))) to $n; numbers must be contiguous" >&2
    fail=1
    break
  fi
  expected=$((expected + 1))
done

listed=$(grep -o 'migrations/[0-9]\{4\}_[a-z0-9_]*\.sql' "$list" | sed 's|migrations/||')
present=$(cd "$dir" && ls ./*.sql | sed 's|^\./||')
if [[ "$listed" != "$present" ]]; then
  echo "the include_str! list in $list does not match the files in $dir, in order:" >&2
  diff <(printf '%s\n' "$listed") <(printf '%s\n' "$present") >&2 || true
  fail=1
fi

if git rev-parse --verify -q "$base" > /dev/null 2>&1; then
  while read -r path; do
    [[ -z "$path" ]] && continue
    n=$(basename "$path"); n=${n:0:4}
    taken=$(git ls-tree --name-only "$base" -- "$dir/" | grep "/$n"_ || true)
    if [[ -n "$taken" ]]; then
      top=$(git ls-tree --name-only "$base" -- "$dir/" | sed 's|.*/||' | sort | tail -1)
      echo "$path takes number $n, which $base already has as $(basename "$taken")" >&2
      echo "renumber it to $(printf '%04d' $((10#${top:0:4} + 1))) and rebase; do not wait for the other pull request to merge" >&2
      fail=1
    fi
  done < <(git diff --name-only --diff-filter=A "$base"...HEAD -- "$dir/" 2> /dev/null || true)
fi

exit "$fail"
