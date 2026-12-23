#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
tmp="$(mktemp -d "${HEADWORK_TEST_TMP:-${TMPDIR:-/tmp}}/require-green-full.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

gh() {
    case "$1 $2" in
    "api repos/o/r/actions/workflows/full.yml/runs?head_sha=abc&per_page=100") cat "$FAKE_DIR/full.json" ;;
    "api repos/o/r/actions/workflows/gate.yml/runs"* | "run list") cat "$FAKE_DIR/gate.json" ;;
    *) return 1 ;;
    esac
}
export -f gh

a_run() {
    printf '{"id":7,"event":"%s","status":"%s","conclusion":%s,"display_title":"%s","head_sha":"%s","html_url":"u/7"}' \
        "$1" "$2" "$3" "$4" "${5:-abc}"
}

runs() {
    local file="$1" list
    shift
    list="$(IFS=,; echo "$*")"
    printf '{"workflow_runs":[%s]}\n' "$list" >"$tmp/$file.json"
}

check() {
    local label="$1" want="$2" status=0
    FAKE_DIR="$tmp" GITHUB_REPOSITORY=o/r bash "$here/require-green-full.sh" abc >"$tmp/out" 2>&1 || status=$?
    if [[ "$status" != "$want" ]]; then
        printf '%s: status %s, want %s, output:\n%s\n' "$label" "$status" "$want" "$(cat "$tmp/out")" >&2
        exit 1
    fi
}

green='"success"'
red='"failure"'

runs gate "$(a_run push completed "$green" "Merge pull request #1")"
runs full
check "only a green Linux run" 1
runs full "$(a_run schedule completed "$green" "full tests")"
check "a green nightly" 0
runs full "$(a_run workflow_dispatch completed "$green" "full tests")"
check "a green run by hand on the tip" 0
runs full "$(a_run workflow_dispatch completed "$green" "full tests of abc")"
check "a green run by hand that names this commit" 0
runs full "$(a_run workflow_dispatch completed "$green" "full tests of def")"
check "a green run by hand on another commit, started from this tip" 1
runs full "$(a_run workflow_dispatch completed "$green" "full tests of abc" def)"
check "a green run recorded for another tip" 1
runs full "$(a_run schedule completed "$red" "full tests")"
check "a red nightly" 1
runs full "$(a_run schedule in_progress null "full tests")"
check "a nightly still running" 1
runs full "$(a_run schedule completed "$red" "full tests")" "$(a_run workflow_dispatch completed "$green" "full tests")"
check "green by hand after a red nightly" 0
rm "$tmp/full.json"
check "GitHub cannot be read" 1

echo "require green full tests passed"
