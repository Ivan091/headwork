#!/usr/bin/env bash
set -euo pipefail

sha="${1:-}"
if [[ -z "$sha" ]]; then
    printf 'usage: scripts/require-green-gate.sh <commit sha>\n' >&2
    exit 2
fi
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/run-jobs.sh"

runs="$(gh run list --repo "$repo" --workflow gate.yml --commit "$sha" \
    --json databaseId,event,status,conclusion,attempt,createdAt,url --limit 50)"
printf '%s\n' "$runs"
full="$(jq -c '[.[] | select(.event != "pull_request")] | sort_by(.createdAt)' <<<"$runs")"
if jq -e 'any(.[]; .conclusion == "success")' <<<"$full" >/dev/null; then
    exit 0
fi

refuse() {
    printf 'no green full gate run (push or schedule) for %s: %s\n' "$sha" "$1" >&2
    exit 1
}

newest() {
    jq -r ".[-1].$1 // empty" <<<"$full" | tr -d '\r'
}

run_id="$(newest databaseId)"
[[ -n "$run_id" ]] || refuse "no run was found; wait for the gate on master"
url="$(newest url)"
attempt="$(newest attempt)"
status="$(newest status)"
[[ "$status" == completed ]] || refuse "the newest run is still $status (attempt $attempt), wait for it: $url"

verdict="$(run_jobs "$repo" "$run_id" | classify_jobs)"
part() {
    jq -r ".$1" <<<"$verdict" | tr -d '\r'
}
case "$(part class)" in
unacquired)
    message="the newest run is red only because no runner took these jobs: $(part unacquired)."
    message="$message No job failed on attempt $attempt. Run 'gh run rerun $run_id --failed',"
    refuse "$message wait for it to pass, then dispatch the release again: $url"
    ;;
real) refuse "the newest run really failed (attempt $attempt), failed jobs: $(part failed): $url" ;;
mixed)
    message="the newest run really failed (attempt $attempt), failed jobs: $(part failed)"
    refuse "$message; no runner took: $(part unacquired): $url"
    ;;
*) refuse "the newest run ended $(newest conclusion) with no failed job to name (attempt $attempt): $url" ;;
esac
