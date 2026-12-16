#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && { pwd -W 2>/dev/null || pwd; })"

jobs='{"jobs":[
 {"name":"gate (macos-latest)","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:15:00Z"},
 {"name":"gate (windows-latest)","conclusion":"success","runner_name":"GitHub Actions 1",
  "steps":[{"conclusion":"success"}],"created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:20:00Z"},
 {"name":"superseded","conclusion":"cancelled","runner_name":null,"steps":[],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:02:00Z"},
 {"name":"timed out after starting","conclusion":"cancelled","runner_name":"GitHub Actions 2",
  "steps":[{"conclusion":"success"},{"conclusion":"cancelled"}],
  "created_at":"2026-12-01T10:00:00Z","completed_at":"2026-12-01T10:30:00Z"}
]}'

got=$(jq -c --argjson min 840 -f "$here/unacquired-jobs.jq" <<<"$jobs")
want='["gate (macos-latest)"]'
if [[ "$got" != "$want" ]]; then
    printf 'unacquired-jobs.jq: got %s, want %s\n' "$got" "$want" >&2
    exit 1
fi
