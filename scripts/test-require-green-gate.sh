#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
tmp="$(mktemp -d "${HEADWORK_TEST_TMP:-${TMPDIR:-/tmp}}/require-green-gate.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

gh() {
    case "$1 $2" in
    "run list") cat "$FAKE_DIR/runs.json" ;;
    "api repos/o/r/actions/runs/7/jobs"*) cat "$FAKE_DIR/jobs.json" ;;
    *) return 1 ;;
    esac
}
export -f gh

a_run() {
    printf '{"databaseId":%s,"event":"%s","status":"%s","conclusion":"%s","attempt":3,"createdAt":"%s","url":"u/%s"}' \
        "$1" "$2" "$3" "$4" "$5" "$1"
}

runs() {
    local list
    list="$(IFS=,; echo "$*")"
    printf '[%s]\n' "$list" >"$tmp/runs.json"
}

jobs() {
    jq -n --arg kind "$1" '
        def stuck: {name: "macos", conclusion: "cancelled", runner_name: null, steps: []};
        def broken: {name: "test-windows (2)", conclusion: "failure", runner_name: "r", steps: [{conclusion: "failure"}]};
        {jobs: [({unacquired: [stuck], mixed: [stuck, broken], real: [broken], none: []}[$kind][],
                 {name: "gate", conclusion: "failure", runner_name: "r", steps: [{conclusion: "failure"}]})
                | . + {created_at: "2026-12-01T10:00:00Z", completed_at: "2026-12-01T10:15:00Z"}]}
    ' >"$tmp/jobs.json"
}

check() {
    local label="$1" want_status="$2" status=0 text
    shift 2
    FAKE_DIR="$tmp" GITHUB_REPOSITORY=o/r bash "$here/require-green-gate.sh" abc >"$tmp/out" 2>&1 || status=$?
    if [[ "$status" != "$want_status" ]]; then
        printf '%s: status %s, output:\n%s\n' "$label" "$status" "$(cat "$tmp/out")" >&2
        exit 1
    fi
    for text in "$@"; do
        if ! grep -qF -- "$text" "$tmp/out"; then
            printf '%s: no "%s" in:\n%s\n' "$label" "$text" "$(cat "$tmp/out")" >&2
            exit 1
        fi
    done
}

red="$(a_run 7 push completed failure 2026-12-02T00:00:00Z)"

runs "$(a_run 6 schedule completed success 2026-12-01T00:00:00Z)" "$red"
check "any green full run passes" 0
runs
check "no run" 1 "no run was found"
runs "$(a_run 8 pull_request completed success 2026-12-03T00:00:00Z)"
check "a pull request run does not count" 1 "no run was found"
runs "$(a_run 7 push queued "" 2026-12-02T00:00:00Z)"
check "still queued" 1 "still queued (attempt 3)" u/7
runs "$(a_run 7 schedule in_progress "" 2026-12-02T00:00:00Z)" "$(a_run 6 push completed failure 2026-12-01T00:00:00Z)"
check "the newest run is named" 1 "still in_progress (attempt 3)" u/7

runs "$red"
jobs unacquired
check "no runner" 1 "no runner took these jobs: macos." "No job failed on attempt 3" "gh run rerun 7 --failed"
jobs real
check "really failed" 1 "really failed (attempt 3), failed jobs: test-windows (2): u/7"
jobs mixed
check "failed and no runner" 1 "failed jobs: test-windows (2); no runner took: macos"
jobs none
check "nothing to name" 1 "ended failure with no failed job to name"
