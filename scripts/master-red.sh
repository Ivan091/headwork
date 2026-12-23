#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"
source "$here/failing-tests.sh"
source "$here/run-jobs.sh"

repo="${GITHUB_REPOSITORY:?}"
run_id="${RUN_ID:?}"
sha="${HEAD_SHA:?}"
conclusion="${CONCLUSION:?}"
event="${EVENT:?}"
title="${TITLE:-}"
short="${sha:0:10}"
url="https://github.com/$repo/actions/runs/$run_id"

case "${WORKFLOW_PATH:?}" in
*/gate.yml*)
    kind=gate
    what="The Linux gate"
    ;;
*/full.yml*)
    kind=full
    what="The full Windows and macOS run"
    ;;
*)
    echo "no rule for a run of $WORKFLOW_PATH" >&2
    exit 1
    ;;
esac

quit() {
    echo "$1"
    exit 0
}

if [ "$kind" = full ]; then
    counts="$(jq -n --arg event "$event" --arg title "$title" --arg sha "$sha" \
        '{workflow_runs: [{event: $event, display_title: $title, head_sha: $sha}]}' |
        jq -f "$here/full-runs.jq" | jq length | tr -d '\r')"
    [ "$counts" = 1 ] || quit "run $run_id tested another commit than master's $short; it counts for nothing here"
    if [ "$conclusion" != success ] && [ "$event" != schedule ]; then
        quit "a failed full run by hand raises nothing; only the nightly does"
    fi
fi

open_issue() {
    gh issue list --repo "$repo" --label master-red --state open --json number,labels,body |
        jq -c --arg kind "$kind" \
            '[.[] | select(any(.labels[]; .name == "full-red") == ($kind == "full"))] | .[0] // empty'
}

number_of() {
    jq -r '.number // empty' <<<"$1" | tr -d '\r'
}

compare() {
    gh api "repos/$repo/compare/$1...$2?per_page=100" --paginate | jq -s .
}

if [ "$conclusion" = "success" ]; then
    issue="$(open_issue)"
    [ -n "$issue" ] || quit "$what is green and has no open master-red issue"
    number="$(number_of "$issue")"
    red="$(jq -r '.body // "" | [match("[0-9a-f]{40}").string] | .[0] // empty' <<<"$issue" | tr -d '\r')"
    if [ -n "$red" ] && [ "$red" != "$sha" ]; then
        place="$(compare "$red" "$sha" | jq -r '.[0].status' | tr -d '\r')"
        [ "$place" = ahead ] || quit "$short does not hold the red commit ${red:0:10} of #$number ($place); it stays open"
    fi
    gh issue close "$number" --repo "$repo" --comment "$what is green again on master at \`$sha\`: $url. Closing."
    quit "closed #$number"
fi

attempt="${RUN_ATTEMPT:?}"
jobs_json="$(run_jobs "$repo" "$run_id")"
class="$(classify_jobs <<<"$jobs_json" | jq -r .class | tr -d '\r')"
if [ "$class" = "unacquired" ]; then
    quit "the failed jobs got no runner; rerun-unacquired handles it"
fi

run_status="$(gh api "repos/$repo/actions/runs/$run_id" --jq '.status' 2>/dev/null || true)"
if [ "$run_status" = "queued" ] || [ "$run_status" = "in_progress" ]; then
    quit "run $run_id is already re-running ($run_status); nothing to raise"
fi

if [ "$attempt" -lt 2 ]; then
    if ! rerun_out="$(gh run rerun "$run_id" --failed --repo "$repo" 2>&1)"; then
        if [[ "$rerun_out" == *"already running"* ]]; then
            quit "run $run_id is already re-running; nothing to raise"
        fi
        printf '%s\n' "$rerun_out" >&2
        exit 1
    fi
    quit "re-running the failed jobs of run $run_id once"
fi

greens() {
    local runs
    runs="$(gh api "repos/$repo/actions/workflows/$kind.yml/runs?branch=master&status=success&per_page=100")" || return 1
    if [ "$kind" = full ]; then
        jq -f "$here/full-runs.jq" <<<"$runs"
    else
        jq '[.workflow_runs[] | select(.event != "pull_request")]' <<<"$runs"
    fi
}

green=""
range="[]"
unread=""
if runs="$(greens)"; then
    green="$(jq -r --arg sha "$sha" '[.[] | select(.head_sha != $sha)] | .[0].head_sha // empty' <<<"$runs" | tr -d '\r')"
else
    unread="The green runs could not be read. "
fi
if [ -n "$green" ] && ! range="$(compare "$green" "$sha")"; then
    range="[]"
    unread="The commits since \`$green\` could not be read. "
fi
if [ "$(jq -r '.[0].status // empty' <<<"$range" | tr -d '\r')" = behind ]; then
    quit "$what is already green on ${green:0:10}, which is newer than $short; nothing to raise"
fi

merged_since() {
    local since shas prs
    since="$(jq -r '.[0].base_commit.commit.committer.date' <<<"$range" | tr -d '\r')"
    shas="$(jq -c '[.[].commits[].sha]' <<<"$range")"
    prs="$(gh pr list --repo "$repo" --base master --state merged --search "merged:>=$since" --limit 300 \
        --json number,title,mergeCommit)" || return 1
    jq -r --argjson shas "$shas" '. as $prs | $shas[] as $sha | $prs[] | select(.mergeCommit.oid == $sha)
        | "- #\(.number) \(.title) (\(.mergeCommit.oid))"' <<<"$prs" | tr -d '\r'
}

culprit=""
if [ "$kind" = full ]; then
    suspects="${unread:-No earlier green full run was found. }There is no list of merges."
    if [ -n "$green" ] && [ -z "$unread" ]; then
        merged="$(merged_since)" || merged="the pull requests could not be read"
        suspects="Merged since the last green full run (\`$green\`), oldest first:

${merged:-no pull request found}"
    fi
    suspects="$suspects

To find the one that broke it, run the full tests on chosen merge commits:

\`\`\`
gh workflow run full.yml --ref master -f commit=<full sha>
\`\`\`"
else
    for commit in $(jq -r '.[].commits[].sha' <<<"$range" | tr -d '\r'); do
        culprit="$(gh api "repos/$repo/commits/$commit/pulls" --jq '.[0].number // empty')" || culprit=""
        [ -n "$culprit" ] && break
    done
    suspects="${unread}Culprit range: ${green:+last green \`${green:0:10}\`, }first red \`$short\`
Culprit pull request: ${culprit:+#}${culprit:-none found}"
fi

failing="$(gh run view "$run_id" --repo "$repo" --log-failed 2>/dev/null | failing_tests | head -40 || true)"
jobs="$(jq -r '.jobs[] | select(.conclusion == "failure") | .name' <<<"$jobs_json" | tr -d '\r' | sort -u)"

details="Run: $url (\`$sha\`)

Failing jobs:

$jobs

Failing tests:

\`\`\`
${failing:-none found in the failed log, read the run}
\`\`\`

$suspects"

gh label create master-red --repo "$repo" --color B60205 --description "master is red; it blocks merges" --force
gh label create fixes-master-red --repo "$repo" --color 0E8A16 --description "fixes a red master; master-green lets it merge" --force
labels=(--label master-red)
if [ "$kind" = full ]; then
    gh label create full-red --repo "$repo" --color D93F0B \
        --description "raised by the full Windows and macOS run; only a green full run closes it" --force
    labels+=(--label full-red)
fi

number="$(number_of "$(open_issue)")"
if [ -n "$number" ]; then
    gh issue comment "$number" --repo "$repo" --body "Still red at \`$short\`.

$details"
    issue_url="https://github.com/$repo/issues/$number"
else
    outro="Merge nothing else into master until this is fixed or reverted."
    outro="$outro A fixing or reverting pull request takes the label \`fixes-master-red\`."
    if [ "$kind" = full ]; then
        outro="$outro Its own gate does not run Windows or macOS: try it with \`gh workflow run full.yml --ref <branch>\`."
        outro="$outro After the merge run \`gh workflow run full.yml --ref master\`; only a green full run closes this issue."
    fi
    outro="$outro See docs/operations.md, \"Master red\"."
    issue_url="$(gh issue create --repo "$repo" "${labels[@]}" --title "master red since $short" \
        --body "$what failed on master and again after one re-run.

$details

$outro")"
fi
echo "$issue_url"

if [ -n "$culprit" ]; then
    gh pr comment "$culprit" --repo "$repo" \
        --body "The gate is red on master after this merge (first red \`$short\`): $issue_url. Fix forward or revert it."
fi
