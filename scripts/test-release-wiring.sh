#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
release=.github/workflows/release.yml
full=.github/workflows/full.yml
tmp="$(mktemp -d "${HEADWORK_TEST_TMP:-${TMPDIR:-/tmp}}/release-wiring.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

fail() {
  printf 'release wiring test failed: %s\n' "$1" >&2
  exit 1
}

runs() {
  local want=$1 job=$2 context=$3 got
  got=$(node scripts/workflow-expr.js "$release" "$job" "$context")
  [[ "$got" == "$want" ]] || fail "$job runs: $got, want $want, for $context"
}

guard() {
  printf '"full-gate":{"result":"%s","outputs":{"tested":"%s"}}' "$1" "$2"
}

runs true full-tests "{\"needs\":{$(guard success false)}}"
runs true full-tests "{\"needs\":{$(guard success '')}}"
runs false full-tests "{\"needs\":{$(guard success true)}}"
runs false full-tests "{\"needs\":{$(guard failure '')}}"

version() {
  runs "$1" version "{\"cancelled\":${5:-false},\"needs\":{$(guard "$2" "$3"),\"full-tests\":{\"result\":\"$4\"}}}"
}
version true success false success
version true success true skipped
version false success false skipped
version false success '' skipped
version false failure '' skipped
version false failure true skipped
version false success true skipped true
for result in failure cancelled; do
  version false success false "$result"
  version false success true "$result"
done

for full_tests in success skipped; do
  before="\"ancestors\":{\"full-gate\":{\"result\":\"success\"},\"full-tests\":{\"result\":\"$full_tests\"}}"
  version_done='"version":{"result":"success"}'
  runs true build "{$before,\"needs\":{$version_done}}"
  runs true publish "{$before,\"needs\":{$version_done,\"build\":{\"result\":\"success\"}}}"
  runs false build "{\"cancelled\":true,$before,\"needs\":{$version_done}}"
  runs false publish "{\"cancelled\":true,$before,\"needs\":{$version_done,\"build\":{\"result\":\"success\"}}}"
done
for result in failure cancelled skipped; do
  runs false build "{\"needs\":{\"version\":{\"result\":\"$result\"}}}"
  runs false publish "{\"needs\":{\"version\":{\"result\":\"success\"},\"build\":{\"result\":\"$result\"}}}"
  runs false publish "{\"needs\":{\"version\":{\"result\":\"$result\"},\"build\":{\"result\":\"success\"}}}"
done

for line in '    needs: full-gate' '    uses: ./.github/workflows/full.yml' '    needs: [full-gate, full-tests]' \
  '    needs: version' '    needs: [version, build]' '      tested: ${{ steps.tested.outputs.tested }}'; do
  grep -qxF -- "$line" "$release" || fail "release.yml has no line '$line'"
done

awk '/^        id: tested$/ { on = 1 } on && /^        run: \|$/ { body = 1; next } body && !/^          / { exit } body' \
  "$release" | sed -e 's/^          //' -e 's/\${{ github.sha }}/abc/' > "$tmp/step.sh"
mkdir "$tmp/scripts"
lookup() {
  printf '[[ "$1" == abc ]] || exit 9\nexit %s\n' "$1" > "$tmp/scripts/require-green-full.sh"
  : > "$tmp/output"
  (cd "$tmp" && GITHUB_OUTPUT="$tmp/output" bash -e step.sh)
  [[ "$(cat "$tmp/output")" == "tested=$2" ]] || fail "a lookup that exits $1 gives '$(cat "$tmp/output")', want tested=$2"
}
lookup 0 true
lookup 1 false
lookup 5 false

counted() {
  local want=$1 commit=$2 tip=$3 title got
  title=$(node scripts/workflow-expr.js "$full" run-name "{\"inputs\":{\"commit\":\"$commit\"}}")
  got=$(jq -n --arg title "$title" --arg tip "$tip" \
    '{workflow_runs: [{event: "workflow_dispatch", display_title: $title, head_sha: $tip}]}' |
    jq -f scripts/full-runs.jq | jq length | tr -d '\r')
  [[ "$got" == "$want" ]] || fail "a run by hand titled '$title' on the tip $tip counts $got times, want $want"
}
counted 1 '' aaa
counted 1 aaa aaa
counted 0 bbb aaa

echo "release wiring tests passed"
