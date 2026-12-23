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
    "api repos/o/r/actions/workflows/"*) [[ "${FAKE_BROKEN:-}" != greens ]] && cat "$FAKE_DIR/greens.json" ;;
    "api repos/o/r/compare/"*) [[ "${FAKE_BROKEN:-}" != compare ]] && cat "$FAKE_DIR/compare.json" ;;
    "api repos/o/r/commits/m1/pulls") echo 11 ;;
    "api repos/o/r/commits/m2/pulls") echo 12 ;;
    "pr list") [[ "${FAKE_BROKEN:-}" != prs ]] && cat "$FAKE_DIR/prs.json" ;;
    "issue list") cat "$FAKE_DIR/issues.json" ;;
    "issue create") echo "https://github.com/o/r/issues/9" ;;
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

head=0123456789abcdef0123456789abcdef01234567
old=1111111111111111111111111111111111111111
echo '[]' >"$tmp/issues.json"
echo '[]' >"$tmp/prs.json"
echo '{"workflow_runs":[]}' >"$tmp/greens.json"
echo '{"status":"ahead","commits":[]}' >"$tmp/compare.json"

run_master_red() {
    local attempt="${FAKE_ATTEMPT:-1}"
    : >"$tmp/log"
    FAKE_DIR="$tmp" FAKE_GH_LOG="$tmp/log" FAKE_JOBS="$tmp/jobs.json" GITHUB_REPOSITORY=o/r RUN_ID=7 \
        HEAD_SHA="$head" CONCLUSION="${CONCLUSION:-failure}" RUN_ATTEMPT="$attempt" EVENT="${EVENT:-push}" \
        TITLE="${TITLE:-full tests}" WORKFLOW_PATH=".github/workflows/${WORKFLOW:-gate}.yml" bash "$here/master-red.sh" >"$tmp/out" 2>&1
}

expect_quiet_exit() {
    local label="$1"
    if ! run_master_red; then
        printf '%s: exited non-zero: %s\n' "$label" "$(cat "$tmp/out")" >&2
        exit 1
    fi
    if grep -q 'issue \(create\|comment\|close\)' "$tmp/log"; then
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

logged() {
    if ! grep -qF -- "$2" "$tmp/log"; then
        printf '%s: no "%s" in:\n%s\n%s\n' "$1" "$2" "$(cat "$tmp/log")" "$(cat "$tmp/out")" >&2
        exit 1
    fi
}

not_logged() {
    if grep -qF -- "$2" "$tmp/log"; then
        printf '%s: "%s" in:\n%s\n' "$1" "$2" "$(cat "$tmp/log")" >&2
        exit 1
    fi
}

must_run() {
    run_master_red || { printf '%s: %s\n' "$1" "$(cat "$tmp/out")" >&2; exit 1; }
}

issue() {
    local labels='{"name":"master-red"}'
    [[ "$2" == full ]] && labels="$labels,{\"name\":\"full-red\"}"
    printf '{"number":%s,"labels":[%s],"body":"Run: u (`%s`)"}' "$1" "$labels" "$old"
}

printf '[%s,%s]\n' "$(issue 5 gate)" "$(issue 6 full)" >"$tmp/issues.json"
label="a green Linux run closes only its own issue"
CONCLUSION=success must_run "$label"
logged "$label" "issue close 5"
logged "$label" "compare/$old...$head"
not_logged "$label" "issue close 6"
label="a green nightly closes only its own issue"
CONCLUSION=success WORKFLOW=full EVENT=schedule must_run "$label"
logged "$label" "issue close 6"
not_logged "$label" "issue close 5"
logged "$label" "compare/$old...$head"
label="a green full run by hand on the tip closes the full issue"
CONCLUSION=success WORKFLOW=full EVENT=workflow_dispatch must_run "$label"
logged "$label" "issue close 6"

printf '[%s]\n' "$(issue 6 full)" >"$tmp/issues.json"
CONCLUSION=success expect_quiet_exit "a green Linux run leaves a full issue open"
CONCLUSION=success WORKFLOW=full EVENT=workflow_dispatch TITLE="full tests of $old" \
    expect_quiet_exit "a green full run by hand on another commit"
echo '{"status":"behind","commits":[]}' >"$tmp/compare.json"
CONCLUSION=success WORKFLOW=full EVENT=schedule expect_quiet_exit "a green full run of a commit before the red one"
printf '{"workflow_runs":[{"event":"push","display_title":"later","head_sha":"%s"}]}\n' "$old" >"$tmp/greens.json"
FAKE_STATUS=completed FAKE_ATTEMPT=2 expect_quiet_exit "a red gate after a newer commit went green"

echo '[]' >"$tmp/issues.json"
FAKE_ATTEMPT=2 WORKFLOW=full EVENT=workflow_dispatch TITLE="full tests of $old" \
    expect_quiet_exit "a red full run by hand on another commit"
not_logged "a red full run by hand on another commit" "run rerun"
FAKE_ATTEMPT=2 WORKFLOW=full EVENT=workflow_dispatch expect_quiet_exit "a red full run by hand on the tip"
FAKE_STATUS=completed WORKFLOW=full EVENT=schedule expect_quiet_exit "the first red nightly re-runs"
logged "the first red nightly re-runs" "run rerun 7 --failed"

printf '{"workflow_runs":[%s,%s,%s]}\n' \
    '{"event":"workflow_dispatch","display_title":"full tests of 3333","head_sha":"2222"}' \
    "{\"event\":\"schedule\",\"display_title\":\"full tests\",\"head_sha\":\"$head\"}" \
    "{\"event\":\"schedule\",\"display_title\":\"full tests\",\"head_sha\":\"$old\"}" >"$tmp/greens.json"
FAKE_STATUS=completed FAKE_ATTEMPT=2 WORKFLOW=full EVENT=schedule expect_quiet_exit "a newer commit is already green"

base='"base_commit":{"commit":{"committer":{"date":"2026-12-01T00:00:00Z"}}}'
printf '{"status":"ahead",%s,"commits":[{"sha":"m1"},{"sha":"c1"}]}\n{"status":"ahead",%s,"commits":[{"sha":"m2"}]}\n' \
    "$base" "$base" >"$tmp/compare.json"
printf '[%s,%s,%s]\n' '{"number":12,"title":"second","mergeCommit":{"oid":"m2"}}' \
    '{"number":13,"title":"after the red commit","mergeCommit":{"oid":"m3"}}' \
    '{"number":11,"title":"first","mergeCommit":{"oid":"m1"}}' >"$tmp/prs.json"
label="a nightly red twice"
FAKE_STATUS=completed FAKE_ATTEMPT=2 WORKFLOW=full EVENT=schedule must_run "$label"
logged "$label" "compare/$old...$head"
logged "$label" "--search merged:>=2026-12-01T00:00:00Z"
logged "$label" "issue create --repo o/r --label master-red --label full-red"
logged "$label" "- #11 first (m1)"
logged "$label" "- #12 second (m2)"
not_logged "$label" "#13"
not_logged "$label" "pr comment"
logged "$label" "gh workflow run full.yml --ref master -f commit="
for broken in greens compare prs; do
    label="a nightly red twice while GitHub does not answer for $broken"
    FAKE_BROKEN="$broken" FAKE_STATUS=completed FAKE_ATTEMPT=2 WORKFLOW=full EVENT=schedule must_run "$label"
    logged "$label" "issue create"
    logged "$label" "could not be read"
done

printf '{"workflow_runs":[%s,%s]}\n' '{"event":"pull_request","display_title":"t","head_sha":"2222"}' \
    "{\"event\":\"push\",\"display_title\":\"t\",\"head_sha\":\"$old\"}" >"$tmp/greens.json"
label="a gate red twice"
FAKE_STATUS=completed FAKE_ATTEMPT=2 must_run "$label"
logged "$label" "workflows/gate.yml/runs"
logged "$label" "compare/$old...$head"
logged "$label" "issue create --repo o/r --label master-red --title"
logged "$label" "Culprit pull request: #11"
logged "$label" "pr comment 11 "
for broken in greens compare; do
    label="a gate red twice while GitHub does not answer for $broken"
    FAKE_BROKEN="$broken" FAKE_STATUS=completed FAKE_ATTEMPT=2 must_run "$label"
    logged "$label" "issue create"
done

printf '[%s]\n' "$(issue 5 gate)" >"$tmp/issues.json"
label="a red nightly beside an open Linux issue"
FAKE_STATUS=completed FAKE_ATTEMPT=2 WORKFLOW=full EVENT=schedule must_run "$label"
logged "$label" "issue create"
printf '[%s]\n' "$(issue 6 full)" >"$tmp/issues.json"
label="a second red nightly"
FAKE_STATUS=completed FAKE_ATTEMPT=2 WORKFLOW=full EVENT=schedule must_run "$label"
logged "$label" "issue comment 6"
not_logged "$label" "issue create"

cat >"$tmp/jobs.json" <<'JSON'
{"jobs":[
 {"name":"macos","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-17T00:00:00Z","completed_at":"2026-12-17T00:15:00Z"},
 {"name":"full","conclusion":"failure","runner_name":"r","steps":[{"conclusion":"failure"}],
  "created_at":"2026-12-17T00:15:00Z","completed_at":"2026-12-17T00:16:00Z"}]}
JSON
echo '[]' >"$tmp/issues.json"
FAKE_STATUS=completed FAKE_ATTEMPT=3 WORKFLOW=full EVENT=schedule expect_quiet_exit "a nightly without a Mac"
not_logged "a nightly without a Mac" "run rerun"

echo "master red tests passed"
