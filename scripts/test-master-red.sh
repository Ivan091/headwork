#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/failing-tests.sh"

got="$(failing_tests <"$here/fixtures/master-red-log.txt")"
want='headwork::tick low_disk_space_warns_once_and_clears_when_space_returns'
if [[ "$got" != "$want" ]]; then
    printf 'failing_tests: got %s, want %s\n' "$got" "$want" >&2
    exit 1
fi

tmp="$(mktemp -d "${HEADWORK_TEST_TMP:-${TMPDIR:-/tmp}}/master-red.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
gh() {
    echo "gh $*" >>"$FAKE_GH_LOG"
    case "$1 $2" in
    "api repos/o/r/actions/runs/7/jobs"*) cat "$FAKE_JOBS" ;;
    "api repos/o/r/actions/runs/7") echo "$FAKE_STATUS" ;;
    "run rerun")
        if [ -n "${FAKE_RERUN_ERR:-}" ]; then
            echo "$FAKE_RERUN_ERR" >&2
            return 1
        fi
        ;;
    *) return 0 ;;
    esac
}
export -f gh

run_master_red() {
    local attempt="${FAKE_ATTEMPT:-1}"
    : >"$tmp/log"
    FAKE_GH_LOG="$tmp/log" FAKE_JOBS="$tmp/jobs.json" GITHUB_REPOSITORY=o/r RUN_ID=7 \
        HEAD_SHA=0123456789abcdef CONCLUSION=failure RUN_ATTEMPT="$attempt" bash "$here/master-red.sh" >"$tmp/out" 2>&1
}

expect_quiet_exit() {
    local label="$1"
    if ! run_master_red; then
        printf '%s: exited non-zero: %s\n' "$label" "$(cat "$tmp/out")" >&2
        exit 1
    fi
    if grep -q 'issue' "$tmp/log"; then
        printf '%s: touched an issue\n' "$label" >&2
        exit 1
    fi
}

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[
 {"name":"build-windows","conclusion":"success","runner_name":"r","steps":[{"conclusion":"success"}],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:05:00Z"},
 {"name":"macos","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:15:00Z"}]}
JSON
FAKE_STATUS=completed expect_quiet_exit "cancelled unacquired job only"
if grep -q 'run rerun' "$tmp/log"; then
    echo "cancelled unacquired job only: master-red reran it" >&2
    exit 1
fi

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[{"name":"build-windows","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:05:00Z"}]}
JSON
FAKE_STATUS=in_progress expect_quiet_exit "run already in progress"
if grep -q 'run rerun' "$tmp/log"; then
    echo "run already in progress: master-red reran it" >&2
    exit 1
fi

FAKE_STATUS=completed FAKE_RERUN_ERR="run 7 cannot be rerun; This workflow is already running" expect_quiet_exit "rerun refused as running"

if FAKE_STATUS=completed FAKE_RERUN_ERR="boom" run_master_red; then
    echo "rerun failure other than already running must exit non-zero" >&2
    exit 1
fi

FAKE_STATUS=completed expect_quiet_exit "first failure reruns"
if ! grep -q 'run rerun 7 --failed' "$tmp/log"; then
    echo "first failure: master-red did not rerun the failed jobs" >&2
    exit 1
fi

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[
 {"name":"macos","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:15:00Z"},
 {"name":"gate","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:15:00Z","completed_at":"2026-12-17T00:16:00Z"}]}
JSON
FAKE_STATUS=completed FAKE_ATTEMPT=2 expect_quiet_exit "shortage with the red summary job at attempt 2"
if grep -q 'run rerun\|pr comment' "$tmp/log"; then
    echo "shortage at attempt 2: master-red reran or blamed a pull request" >&2
    exit 1
fi

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[
 {"name":"macos","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:15:00Z"},
 {"name":"gate","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:15:00Z","completed_at":"2026-12-17T00:16:00Z"}]}
JSON
FAKE_STATUS=completed FAKE_ATTEMPT=2 run_master_red || { cat "$tmp/out" >&2; exit 1; }
if ! grep -q 'issue create' "$tmp/log"; then
    echo "real failure at attempt 2: master-red opened no issue" >&2
    exit 1
fi

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[
 {"name":"macos","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:15:00Z"},
 {"name":"test-windows (2)","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:05:00Z"}]}
JSON
FAKE_STATUS=completed expect_quiet_exit "mixed first failure reruns"
if ! grep -q 'run rerun 7 --failed' "$tmp/log"; then
    echo "mixed first failure: master-red did not rerun the failed jobs" >&2
    exit 1
fi
