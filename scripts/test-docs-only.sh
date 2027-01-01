#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/target/tmp"
work=$(mktemp -d "$root/target/tmp/docs-only.XXXXXX")
trap 'rm -rf "$work"' EXIT

fail() {
  printf 'docs only test failed: %s\n' "$1" >&2
  exit 1
}

expect() {
  local want=$1 event=$2 label=$3 paths=$4 tree=${5:-$root} got
  got=$(printf '%s' "$paths" | bash "$root/scripts/docs-only.sh" "$event" "$tree")
  [[ "$got" == "$want" ]] || fail "$label: want $want, got $got"
}

expect true pull_request 'docs only' $'docs/operations.md\ndocs/decisions/a.md\nREADME.md\nCLAUDE.md\n'
expect false pull_request 'a doc the code includes' $'docs/quiet-workers.md\n'
expect false pull_request 'rules' $'rules/worker.md\n'
expect false pull_request 'code' $'crates/core/src/lib.rs\n'
expect false pull_request 'docs and code' $'docs/operations.md\ncrates/core/src/lib.rs\n'
expect false pull_request 'another file under docs' $'docs/diagram.svg\n'
expect false pull_request 'a README elsewhere' $'plugin/README.md\n'
expect false pull_request 'an empty list' ''
expect false push 'a push to master' $'docs/operations.md\n'
expect false pull_request 'no crates folder to search' $'README.md\n' "$work/missing"

diff_command='git diff --name-only --no-renames HEAD^1 HEAD'
grep -qF -- "$diff_command" "$root/.github/workflows/gate.yml" || fail "gate.yml no longer lists the changes with: $diff_command"

repo="$work/repo"
git init -q "$repo"
in_repo() {
  git -C "$repo" -c user.name=t -c user.email=t@t -c commit.gpgsign=false -c core.hooksPath=/dev/null "$@"
}
mkdir -p "$repo/crates" "$repo/docs"
printf 'one\ntwo\nthree\n' > "$repo/crates/note.md"
in_repo add -A
in_repo commit -qm first
in_repo mv crates/note.md docs/note.md
in_repo commit -qm second
moved=$(cd "$repo" && $diff_command)
expect false pull_request 'a file moved from crates to docs' "$moved" "$repo"

echo "docs only tests passed"
