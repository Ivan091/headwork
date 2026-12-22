#!/usr/bin/env bash
set -euo pipefail

usage() {
    printf 'usage: scripts/rerun-unacquired.sh <run id> [--dry-run | --after-wait <attempt>]\n' >&2
    exit 2
}

run_id="${1:-}"
[[ -n "$run_id" ]] || usage
dry_run=false
waited_attempt=""
case "${2:-}" in
"") ;;
--dry-run) dry_run=true ;;
--after-wait)
    waited_attempt="${3:-}"
    [[ -n "$waited_attempt" ]] || usage
    ;;
*) usage ;;
esac

quick_attempts=3
last_attempt=12
min_waited_seconds=2400
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/run-jobs.sh"

finish() {
    printf 'run %s: %s\n' "$run_id" "$1"
    exit 0
}

rerun_failed() {
    local out
    if [[ "$dry_run" == true ]]; then
        finish "dry run, would re-run the failed jobs now"
    fi
    if ! out="$(gh run rerun "$run_id" --repo "$repo" --failed 2>&1)"; then
        [[ "$out" == *"already running"* ]] && finish "already running again"
        printf '%s\n' "$out" >&2
        exit 1
    fi
    finish "re-running the failed jobs"
}

run="$(gh api "repos/$repo/actions/runs/$run_id")"
field() {
    jq -r ".$1 // empty" <<<"$run" | tr -d '\r'
}
attempt="$(field run_attempt)"
status="$(field status)"
sha="$(field head_sha)"

if [[ -n "$waited_attempt" && "$attempt" != "$waited_attempt" ]]; then
    finish "now at attempt $attempt, not $waited_attempt; nothing to do"
fi
[[ "$status" == completed ]] || finish "attempt $attempt is $status; nothing to do"

jobs="$(run_jobs "$repo" "$run_id")"
verdict="$(classify_jobs <<<"$jobs")"
class="$(jq -r .class <<<"$verdict" | tr -d '\r')"
printf 'run %s attempt %s: class %s; no runner took: %s; failed: %s\n' "$run_id" "$attempt" "$class" \
    "$(jq -r '.unacquired | if . == "" then "none" else . end' <<<"$verdict" | tr -d '\r')" \
    "$(jq -r '.failed | if . == "" then "none" else . end' <<<"$verdict" | tr -d '\r')"
[[ "$class" == unacquired ]] || finish "left alone, only a run where every ended job got no runner is re-run"

if [[ -z "$waited_attempt" ]] && ((attempt < quick_attempts)); then
    rerun_failed
fi

case "$(field path) $(field event) $(field head_branch)" in
".github/workflows/gate.yml"*" push master" | ".github/workflows/gate.yml"*" schedule master") ;;
*) finish "no delayed retries, they are only for gate runs of master (push or schedule)" ;;
esac

if ((attempt >= last_attempt)); then
    message="run $run_id still has no runner at attempt $attempt: https://github.com/$repo/actions/runs/$run_id"
    message="$message - re-run it by hand with: gh run rerun $run_id --failed"
    [[ "$dry_run" == true ]] && finish "dry run, would fail: $message"
    printf '::error::%s\n' "$message"
    exit 1
fi

tip="$(gh api "repos/$repo/git/ref/heads/master" | jq -r .object.sha | tr -d '\r')"
[[ "$sha" == "$tip" ]] || finish "master moved from ${sha:0:10} to ${tip:0:10}; nothing to do"

if [[ -z "$waited_attempt" ]]; then
    [[ "$dry_run" == true ]] && finish "dry run, would re-run after the wait of the environment unacquired-retry"
    printf 'delayed_attempt=%s\n' "$attempt" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is not set}"
    finish "asking for a delayed re-run"
fi

waited="$(jq -r '[.jobs[].completed_at // empty | fromdateiso8601] | max | now - . | floor' <<<"$jobs" | tr -d '\r')"
if ((waited < min_waited_seconds)); then
    message="only $waited seconds passed since attempt $attempt ended: the environment unacquired-retry is missing its wait timer."
    message="$message Set it as docs/operations.md, \"Runner shortages\", says."
    printf '::error::%s\n' "$message"
    exit 1
fi
rerun_failed
