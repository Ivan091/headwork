#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/failing-tests.sh"

repo="${GITHUB_REPOSITORY:?}"
run_id="${RUN_ID:?}"
sha="${HEAD_SHA:?}"
conclusion="${CONCLUSION:?}"
short="${sha:0:10}"
url="https://github.com/$repo/actions/runs/$run_id"

open_issue() {
    gh issue list --repo "$repo" --label master-red --state open --json number --jq '.[0].number // empty'
}

if [ "$conclusion" = "success" ]; then
    issue="$(open_issue)"
    if [ -z "$issue" ]; then
        echo "master is green and no master-red issue is open"
        exit 0
    fi
    gh issue close "$issue" --repo "$repo" --comment "The full gate is green again on master at \`$sha\`: $url. Closing."
    echo "closed #$issue"
    exit 0
fi

attempt="${RUN_ATTEMPT:?}"
jobs_api="repos/$repo/actions/runs/$run_id/jobs?filter=latest&per_page=100"
jobs_json="$(gh api "$jobs_api" --paginate | jq -s '{jobs: map(.jobs) | add}')"
failed_names="$(jq -c '[.jobs[] | select(.conclusion == "failure" or .conclusion == "cancelled") | .name] | sort' <<<"$jobs_json")"
min_wait="${UNACQUIRED_MIN_SECONDS:-840}"
unacquired="$(jq -c --argjson min "$min_wait" "$(cat "$here/unacquired-jobs.jq")" <<<"$jobs_json" | jq -c 'sort')"
if [ "$failed_names" != "[]" ] && [ "$failed_names" = "$unacquired" ]; then
    echo "every failed job got no runner; rerun-unacquired handles it"
    exit 0
fi

run_status="$(gh api "repos/$repo/actions/runs/$run_id" --jq '.status' 2>/dev/null || true)"
if [ "$run_status" = "queued" ] || [ "$run_status" = "in_progress" ]; then
    echo "run $run_id is already re-running ($run_status); nothing to raise"
    exit 0
fi

if [ "$attempt" -lt 2 ]; then
    if ! rerun_out="$(gh run rerun "$run_id" --failed --repo "$repo" 2>&1)"; then
        if [[ "$rerun_out" == *"already running"* ]]; then
            echo "run $run_id is already re-running; nothing to raise"
            exit 0
        fi
        printf '%s\n' "$rerun_out" >&2
        exit 1
    fi
    echo "re-running the failed jobs of run $run_id once"
    exit 0
fi

failing="$(gh run view "$run_id" --repo "$repo" --log-failed 2>/dev/null | failing_tests | head -40 || true)"
jobs="$(jq -r '.jobs[] | select(.conclusion == "failure") | .name' <<<"$jobs_json" | sort -u)"

runs_filter='[.workflow_runs[] | select(.event == "push" or .event == "schedule") | select(.head_sha != $sha)] | .[0].head_sha // empty'
green="$(gh api "repos/$repo/actions/workflows/gate.yml/runs?branch=master&status=success&per_page=50" |
    jq -r --arg sha "$sha" "$runs_filter")"
culprit=""
if [ -n "$green" ]; then
    for commit in $(gh api "repos/$repo/compare/$green...$sha" --jq '.commits[].sha'); do
        culprit="$(gh api "repos/$repo/commits/$commit/pulls" --jq '.[0].number // empty')"
        [ -n "$culprit" ] && break
    done
fi
range="${green:+last green \`${green:0:10}\`, }first red \`$short\`"

details="Run: $url (\`$sha\`)

Failing jobs:

$jobs

Failing tests:

\`\`\`
${failing:-none found in the failed log, read the run}
\`\`\`

Culprit range: $range
Culprit pull request: ${culprit:+#}${culprit:-none found}"

gh label create master-red --repo "$repo" --color B60205 --description "the full gate is red on master" --force
gh label create fixes-master-red --repo "$repo" --color 0E8A16 --description "fixes a red master; master-green lets it merge" --force

issue="$(open_issue)"
if [ -n "$issue" ]; then
    gh issue comment "$issue" --repo "$repo" --body "Still red at \`$short\`.

$details"
    issue_url="https://github.com/$repo/issues/$issue"
else
    intro="The full gate failed on master and again after one re-run."
    outro="Merge nothing else into master until this is fixed or reverted."
    outro="$outro A fixing or reverting pull request takes the label \`fixes-master-red\`."
    outro="$outro See docs/operations.md, \"Master red\"."
    issue_url="$(gh issue create --repo "$repo" --label master-red --title "master red since $short" \
        --body "$intro

$details

$outro")"
fi
echo "$issue_url"

if [ -n "$culprit" ]; then
    gh pr comment "$culprit" --repo "$repo" \
        --body "The full gate is red on master after this merge (first red \`$short\`): $issue_url. Fix forward or revert it."
fi
