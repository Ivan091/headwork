#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
jobs=(base-is-master build-windows test-windows macos)

needs() {
  local changed=$1 to=$2 name result body=
  for name in "${jobs[@]}"; do
    result=success
    if [[ "$name" == "$changed" ]]; then
      result=$to
    fi
    body+="${body:+,}\"$name\":{\"result\":\"$result\",\"outputs\":{}}"
  done
  printf '{%s}' "$body"
}

expect() {
  local want=$1 event=$2 input=$3 label=$4 got=0
  printf '%s' "$input" | bash "$root/scripts/gate-results.sh" "$event" > /dev/null 2>&1 || got=1
  if [[ "$got" != "$want" ]]; then
    echo "gate results test failed: $label on $event (want exit $want, got $got)" >&2
    exit 1
  fi
}

for event in pull_request push schedule; do
  expect 0 "$event" "$(needs none success)" 'every job succeeded'
  expect 1 "$event" '{}' 'no jobs'
  expect 1 "$event" 'not json' 'unreadable input'
  for job in base-is-master build-windows test-windows; do
    for result in skipped failure cancelled; do
      expect 1 "$event" "$(needs "$job" "$result")" "$result $job"
    done
  done
  for result in failure cancelled; do
    expect 1 "$event" "$(needs macos "$result")" "$result macos"
  done
done

expect 0 pull_request "$(needs macos skipped)" 'skipped macos'
expect 1 push "$(needs macos skipped)" 'skipped macos'
expect 1 schedule "$(needs macos skipped)" 'skipped macos'

echo "gate results tests passed"
