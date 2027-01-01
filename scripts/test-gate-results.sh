#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

needs_of() {
  awk -v job="  $2:" '$0 == job { inside = 1 } inside && /^    needs: \[/ { gsub(/^    needs: \[|\]|,/, ""); print; exit }' \
    "$root/.github/workflows/$1.yml"
}

needs() {
  local changed=$1 to=$2 name result body=
  for name in $jobs; do
    result=success
    if [[ "$name" == "$changed" ]]; then
      result=$to
    fi
    body+="${body:+,}\"$name\":{\"result\":\"$result\",\"outputs\":{}}"
  done
  printf '{%s}' "$body"
}

expect() {
  local want=$1 input=$2 label=$3 got=0
  printf '%s' "$input" | bash "$root/scripts/gate-results.sh" > /dev/null 2>&1 || got=1
  if [[ "$got" != "$want" ]]; then
    echo "gate results test failed: $label (want exit $want, got $got)" >&2
    exit 1
  fi
}

expect_needs() {
  jobs=$(needs_of "$1" "$2")
  if [[ "$jobs" != "$3" ]]; then
    echo "gate results test failed: the job $2 of $1.yml needs '$jobs', want '$3'" >&2
    exit 1
  fi
}

expect 1 '{}' 'no jobs'
expect 1 'not json' 'unreadable input'

judge() {
  local job result
  expect_needs "$1" "$2" "$3"
  expect 0 "$(needs none success)" "every job of $1 succeeded"
  for job in $jobs; do
    for result in skipped failure cancelled; do
      expect 1 "$(needs "$job" "$result")" "$result $job of $1"
    done
  done
}

judge gate gate 'base-is-master checks-linux clippy-windows-on-linux build-linux test-linux'
judge full full 'build-windows test-windows macos'

docs() {
  local build=$1 tests=$2 output=$3
  printf '{"checks-linux":{"result":"success","outputs":{}},"build-linux":{"result":"%s","outputs":{%s}},' "$build" "$output"
  printf '"test-linux":{"result":"%s","outputs":{}}}' "$tests"
}

yes='"docs_only":"true"'
expect 0 "$(docs success skipped "$yes")" 'tests skipped for a docs only change'
expect 1 "$(docs success skipped '')" 'tests skipped without the output'
expect 1 "$(docs success skipped '"docs_only":"false"')" 'tests skipped for a change that is not docs only'
expect 1 "$(docs failure skipped "$yes")" 'tests skipped after a failed build'
expect 1 "$(docs success failure "$yes")" 'tests failed while the output says docs only'
expect 1 "$(docs success cancelled "$yes")" 'tests cancelled while the output says docs only'
expect 1 "$(docs skipped skipped "$yes")" 'build skipped'
other='"checks-linux":{"result":"skipped","outputs":{}}'
build='"build-linux":{"result":"success","outputs":{"docs_only":"true"}}'
expect 1 "{$other,$build}" 'another job skipped on a docs only change'

echo "gate results tests passed"
