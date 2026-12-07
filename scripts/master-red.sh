#!/usr/bin/env bash
set -euo pipefail

repo="${GITHUB_REPOSITORY:?}"
run_id="${RUN_ID:?}"
sha="${HEAD_SHA:?}"
attempt="${RUN_ATTEMPT:?}"

if [ "$attempt" -lt 2 ]; then
    gh run rerun "$run_id" --failed --repo "$repo"
    echo "re-running the failed jobs of run $run_id once"
    exit 0
fi

short="${sha:0:10}"
if [ -n "$(gh issue list --repo "$repo" --label master-red --state all --search "$sha in:body" --json number --jq '.[].number')" ]; then
    echo "an issue for $short exists"
    exit 0
fi

url="https://github.com/$repo/actions/runs/$run_id"
failing="$(gh run view "$run_id" --repo "$repo" --log-failed 2>/dev/null |
    grep -E '^\S+\s+\S+\s+\S+\s+(FAIL|SIGABRT|SIGSEGV|TIMEOUT)\b' |
    sed -E 's/^\S+\s+\S+\s+\S+\s+//' | sort -u | head -40 || true)"
jobs="$(gh run view "$run_id" --repo "$repo" --json jobs --jq '.jobs[] | select(.conclusion == "failure") | .name' | sort -u)"
pr="$(gh api "repos/$repo/commits/$sha/pulls" --jq '.[0].number // empty')"

body="The full gate failed on master at \`$sha\` and again after one re-run: $url

Failing jobs:

$jobs

Failing tests:

\`\`\`
${failing:-none found in the failed log, read the run}
\`\`\`

Culprit pull request: ${pr:+#}${pr:-none found}

Merge nothing else into master until this is fixed or reverted
(\`git revert -m 1 $sha\` on a branch, through a pull request). See docs/operations.md, \"Master red\"."

gh label create master-red --repo "$repo" --color B60205 --description "the full gate is red on master" --force
issue_url="$(gh issue create --repo "$repo" --label master-red --title "master red at $short" --body "$body")"
echo "$issue_url"

if [ -n "$pr" ]; then
    comment="The full gate is red on master after this merge (\`$short\`): $issue_url. Fix forward or revert it."
    gh pr comment "$pr" --repo "$repo" --body "$comment"
fi
