#!/usr/bin/env bash
set -euo pipefail

usage() {
    printf 'usage: scripts/rerun-unacquired.sh <run id> [--dry-run]\n' >&2
    exit 2
}

run_id="${1:-}"
dry_run="${2:-}"
[[ -n "$run_id" ]] || usage

min_wait="${UNACQUIRED_MIN_SECONDS:-840}"
max_attempts="${UNACQUIRED_MAX_ATTEMPTS:-3}"
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"

attempt=$(gh api "repos/$repo/actions/runs/$run_id" --jq .run_attempt)
if (( attempt >= max_attempts )); then
    printf 'run %s is at attempt %s, not re-running\n' "$run_id" "$attempt"
    exit 0
fi

jobs=$(gh api "repos/$repo/actions/runs/$run_id/jobs?filter=latest&per_page=100" --paginate | jq -s '{jobs: map(.jobs) | add}')
stuck=$(jq -c --argjson min "$min_wait" -f "$here/unacquired-jobs.jq" <<<"$jobs")
if [[ "$stuck" == "[]" ]]; then
    printf 'run %s has no job that no runner acquired\n' "$run_id"
    exit 0
fi

printf 'run %s: no runner acquired %s\n' "$run_id" "$stuck"
if [[ "$dry_run" == "--dry-run" ]]; then
    exit 0
fi
gh run rerun "$run_id" --repo "$repo" --failed
