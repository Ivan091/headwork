#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/migration-numbers.sh [<migrations-dir> [<base-ref>]]'
if (($# > 2)); then
  echo "$usage" >&2
  exit 2
fi
dir=${1:-crates/store/migrations}
base=${2:-origin/master}
export LC_ALL=C

stamp() {
  local at=$(($(date +%s) + $1))
  date -u -d "@$at" +%Y%m%dt%H%M 2> /dev/null || date -u -r "$at" +%Y%m%dt%H%M
}

hints=0
hint() {
  echo "rename it: git mv $dir/$1 $dir/$(stamp $((hints * 60)))_$2" >&2
  hints=$((hints + 1))
}

fail=0
numbered=''
timed=''
for f in "$dir"/*.sql; do
  name=$(basename "$f")
  if [[ "$name" =~ ^[0-9]{4}_[a-z0-9_]+\.sql$ ]]; then
    numbered+="$name"$'\n'
  elif [[ "$name" =~ ^[0-9]{8}t[0-9]{4}_[a-z0-9_]+\.sql$ ]]; then
    timed+="$name"$'\n'
  else
    echo "store migration '$name' is not named <YYYYMMDD>t<HHMM>_<slug>.sql (UTC, lower case)" >&2
    exit 1
  fi
done

numbers=$(printf '%s' "$numbered" | cut -c1-4 | sort)
for n in $(uniq -d <<< "$numbers"); do
  echo "store migration number $n is used twice: $(grep "^${n}_" <<< "$numbered" | tr '\n' ' ')" >&2
  fail=1
done

expected=1
for n in $(uniq <<< "$numbers"); do
  if ((10#$n != expected)); then
    echo "store migrations skip from $(printf '%04d' $((expected - 1))) to $n; numbers must be contiguous" >&2
    fail=1
    break
  fi
  expected=$((expected + 1))
done

if ! git rev-parse --verify -q "$base" > /dev/null 2>&1; then
  echo "note: $base not found, so names are not compared with the base branch (git fetch origin, outside the gate)" >&2
  exit "$fail"
fi
if [[ "$base" == origin/* ]]; then
  echo "note: comparing with $base as it is here, last updated $(git log -1 --format=%cr "$base"); no fetch, CI checks the base out" >&2
fi

on_base=$(git ls-tree --name-only "$base" -- "$dir/" | sed 's|.*/||')
newest=$(grep -E '^[0-9]{8}t' <<< "$on_base" | sort | tail -1 || true)
latest_allowed=$(stamp 3600)

while read -r name; do
  if [[ -z "$name" ]] || grep -qxF "$name" <<< "$on_base"; then continue; fi
  echo "$dir/$name is new, and new store migrations are named by their UTC creation time, not by a number" >&2
  hint "$name" "${name#*_}"
  fail=1
done <<< "$numbered"

while read -r name; do
  if [[ -z "$name" ]] || grep -qxF "$name" <<< "$on_base"; then continue; fi
  if [[ "$name" < "$newest" ]]; then
    echo "$dir/$name sorts before $newest, which $base already has" >&2
  elif [[ "${name%%_*}" > "$latest_allowed" ]]; then
    echo "$dir/$name is dated in the future (UTC), so every later migration would sort before it" >&2
  else
    continue
  fi
  hint "$name" "${name#*_}"
  fail=1
done <<< "$timed"

exit "$fail"
