#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
tmp="$(mktemp -d "${HEADWORK_TEST_TMP:-${TMPDIR:-/tmp}}/rerun-unacquired.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

gh() {
    echo "gh $*" >>"$FAKE_DIR/log"
    case "$1 $2" in
    "api repos/o/r/actions/runs/7/jobs"*) cat "$FAKE_DIR/jobs.json" ;;
    "api repos/o/r/actions/runs/7") cat "$FAKE_DIR/run.json" ;;
    "run rerun")
        if [[ -n "${FAKE_RERUN_ERR:-}" ]]; then
            echo "$FAKE_RERUN_ERR" >&2
            return 1
        fi
        ;;
    *) return 1 ;;
    esac
}
export -f gh

jobs() {
    local kind="$1" ago="${2:-3000}"
    jq -n --arg kind "$kind" --argjson ago "$ago" '
        def stuck: {name: "macos", conclusion: "cancelled", runner_name: null, steps: []};
        def broken: {name: "test-windows (2)", conclusion: "failure", runner_name: "r", steps: [{conclusion: "failure"}]};
        {jobs: [({unacquired: [stuck], mixed: [stuck, broken], real: [broken]}[$kind][],
                 {name: "gate", conclusion: "failure", runner_name: "r", steps: [{conclusion: "failure"}]})
                | . + {created_at: (now - $ago - 900 | floor | todate), completed_at: (now - $ago | floor | todate)}]}
    ' >"$tmp/jobs.json"
}

a_run() {
    jq -n --argjson attempt "$1" --arg event "${2:-schedule}" --arg path ".github/workflows/${3:-full}.yml" \
        --arg branch "${4:-master}" --arg status "${5:-completed}" \
        '{run_attempt: $attempt, event: $event, path: $path, head_branch: $branch, status: $status, head_sha: "aaaa"}' \
        >"$tmp/run.json"
}

check() {
    local label="$1" want_status="$2" want_rerun="$3" want_delayed="$4" want_text="$5" status=0 reran=no delayed=""
    shift 5
    : >"$tmp/log"
    : >"$tmp/output"
    FAKE_DIR="$tmp" GITHUB_REPOSITORY=o/r GITHUB_OUTPUT="$tmp/output" \
        bash "$here/rerun-unacquired.sh" 7 "$@" >"$tmp/out" 2>&1 || status=$?
    grep -q '^gh run rerun 7 --repo o/r --failed$' "$tmp/log" && reran=yes
    delayed="$(sed -n 's/^delayed_attempt=//p' "$tmp/output")"
    if [[ "$status" != "$want_status" || "$reran" != "$want_rerun" || "$delayed" != "$want_delayed" ]] ||
        ! grep -qF -- "$want_text" "$tmp/out"; then
        printf '%s: status %s rerun %s delayed "%s", output:\n%s\n' "$label" "$status" "$reran" "$delayed" "$(cat "$tmp/out")" >&2
        exit 1
    fi
}

jobs unacquired
for attempt in 1 2; do
    a_run "$attempt"
    check "quick retry $attempt" 0 yes "" "re-running the failed jobs"
done
a_run 1 push gate
check "quick retry of a gate run on master" 0 yes "" "re-running"
a_run 1 workflow_dispatch full
check "quick retry of a full run by hand" 0 yes "" "re-running"
a_run 1 pull_request gate topic
check "quick retry of a pull request run" 0 yes "" "re-running"
a_run 2 workflow_dispatch release
check "quick retry of a release run" 0 yes "" "re-running"
a_run 1
FAKE_RERUN_ERR="run 7 cannot be rerun; This workflow is already running" \
    check "already running is success" 0 yes "" "already running again"
FAKE_RERUN_ERR=boom check "another rerun error fails" 1 yes "" boom
a_run 1 schedule full master in_progress
check "a run that is running again" 0 no "" "is in_progress"

a_run 3
check "attempt 3 asks for the delayed retry" 0 no 3 "asking for a delayed re-run"
a_run 11
check "attempt 11 asks once more" 0 no 11 "asking for a delayed re-run"
a_run 3 push gate
check "no delayed retry for a gate run on master" 0 no "" "no delayed retries"
a_run 3 workflow_dispatch full
check "no delayed retry for a full run by hand" 0 no "" "no delayed retries"
a_run 3 pull_request gate topic
check "no delayed retry for a pull request" 0 no "" "no delayed retries"
a_run 3 workflow_dispatch release
check "no delayed retry for a release" 0 no "" "no delayed retries"

a_run 3
check "delayed retry re-runs" 0 yes "" "re-running" --after-wait 3
if grep -q 'ref/heads/master' "$tmp/log"; then
    echo "delayed retry: the nightly is retried on its own commit, whatever master's tip is" >&2
    exit 1
fi
a_run 4
check "attempt changed during the wait" 0 no "" "now at attempt 4" --after-wait 3
a_run 3 schedule full master queued
check "queued again during the wait" 0 no "" "is queued" --after-wait 3
jobs unacquired 600
a_run 3
check "the 40 minute guard" 1 no "" "missing its wait timer" --after-wait 3
jq '.jobs += [.jobs[0] + {name: "build-windows", conclusion: "success", completed_at: (now - 36000 | floor | todate)}]' \
    "$tmp/jobs.json" >"$tmp/carried.json"
mv "$tmp/carried.json" "$tmp/jobs.json"
check "the guard counts from the last job to end" 1 no "" "missing its wait timer" --after-wait 3

jobs unacquired
a_run 12
check "limit at attempt 12" 1 no "" "::error::run 7 still has no runner at attempt 12: https://github.com/o/r/actions/runs/7"
check "limit names the command" 1 no "" "gh run rerun 7 --failed"
check "dry run at the limit" 0 no "" "would fail" --dry-run

a_run 1
check "dry run of a quick retry" 0 no "" "would re-run the failed jobs now" --dry-run
a_run 3
check "dry run of a delayed retry" 0 no "" "would re-run after the wait" --dry-run

for kind in mixed real; do
    jobs "$kind"
    for attempt in 1 3 12; do
        a_run "$attempt"
        check "$kind at attempt $attempt" 0 no "" "class $kind"
        check "$kind after the wait at attempt $attempt" 0 no "" "class $kind" --after-wait "$attempt"
    done
done
