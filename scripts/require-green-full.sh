#!/usr/bin/env bash
set -euo pipefail

sha="${1:-}"
if [[ -z "$sha" ]]; then
    printf 'usage: scripts/require-green-full.sh <commit sha>\n' >&2
    exit 2
fi
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"

runs="$(gh api "repos/$repo/actions/workflows/full.yml/runs?head_sha=$sha&per_page=100" |
    jq -c --arg sha "$sha" '{workflow_runs: [.workflow_runs[] | select(.head_sha == $sha)]}' |
    jq -c -f "$here/full-runs.jq")"
jq -r '.[] | "\(.event) \(.status) \(.conclusion // "-") \(.html_url)"' <<<"$runs"
if jq -e 'any(.[]; .status == "completed" and .conclusion == "success")' <<<"$runs" >/dev/null; then
    printf 'the full Windows and macOS tests are green on %s\n' "$sha"
    exit 0
fi
printf 'no green full run (full.yml, all tests on Windows and macOS) of %s\n' "$sha" >&2
exit 1
