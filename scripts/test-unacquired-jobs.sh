#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"

jobs='{"jobs":[
 {"name":"gate (macos-latest)","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:15:00Z"},
 {"name":"gate (windows-latest)","conclusion":"success","runner_name":"GitHub Actions 1",
  "steps":[{"conclusion":"success"}],"created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:20:00Z"},
 {"name":"superseded","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:02:00Z"},
 {"name":"timed out after starting","conclusion":"cancelled","runner_name":"GitHub Actions 2",
  "steps":[{"conclusion":"success"},{"conclusion":"cancelled"}],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:30:00Z"}
]}'

got=$(jq -c --argjson min 840 -f "$here/unacquired-jobs.jq" <<<"$jobs")
want='["gate (macos-latest)"]'
if [[ "$got" != "$want" ]]; then
    printf 'unacquired-jobs.jq: got %s, want %s\n' "$got" "$want" >&2
    exit 1
fi

source "$here/run-jobs.sh"

job() {
    local runner=null steps='[]'
    if [[ "$3" == ran ]]; then
        runner='"r"'
        steps="[{\"conclusion\":\"$2\"}]"
    fi
    printf '{"name":"%s","conclusion":"%s","runner_name":%s,"steps":%s,' "$1" "$2" "$runner" "$steps"
    printf '"created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:15:00Z"}'
}

expect_class() {
    local want="$1" list got
    shift
    list="$(IFS=,; echo "$*")"
    got="$(classify_jobs <<<"{\"jobs\":[$list]}" | jq -r .class | tr -d '\r')"
    if [[ "$got" != "$want" ]]; then
        printf 'run-class.jq: got %s, want %s for %s\n' "$got" "$want" "$list" >&2
        exit 1
    fi
}

summary="$(job gate failure ran)"
waiting="$(job macos cancelled none)"
broken="$(job test-windows failure ran)"
expect_class unacquired "$waiting" "$summary" "$(job build-windows success ran)"
expect_class mixed "$waiting" "$broken" "$summary"
expect_class real "$broken" "$summary"
expect_class real "$(job macos cancelled ran)" "$summary"
expect_class none "$(job build-windows success ran)" "$summary"
expect_class mixed "$waiting" "$(job 'test-linux (1)' failure ran)" "$summary"
expect_class unacquired "$waiting" "$(job full failure ran)"
expect_class unacquired "$(job 'full-tests / macos' cancelled none)" "$(job 'full-tests / full' failure ran)"
expect_class mixed "$(job 'full-tests / macos' cancelled none)" "$(job 'full-tests / build-windows' failure ran)"
expect_class unacquired "$(job 'full-tests / full' cancelled none)"
expect_class unacquired "$(job gate cancelled none)"
