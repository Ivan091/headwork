#!/usr/bin/env bash

run_jobs_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"

run_jobs() {
    gh api "repos/$1/actions/runs/$2/jobs?filter=latest&per_page=100" --paginate | jq -s '{jobs: map(.jobs) | add}'
}

classify_jobs() {
    local jobs stuck
    jobs="$(cat)"
    stuck="$(jq -c --argjson min "${UNACQUIRED_MIN_SECONDS:-840}" -f "$run_jobs_dir/unacquired-jobs.jq" <<<"$jobs")"
    jq -c --argjson stuck "$stuck" -f "$run_jobs_dir/run-class.jq" <<<"$jobs"
}
