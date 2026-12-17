#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
repo="$dir/repo"
mkdir "$repo"
cd "$repo"
git init -q -b master
git config user.email t@t
git config user.name t
git config commit.gpgsign false
git config core.autocrlf false

commit() {
  git add -A
  git commit -q -m "$1"
}

lines() {
  local n=$1 prefix=$2
  for ((i = 1; i <= n; i++)); do echo "$prefix line number $i"; done
}

lines 6 base > keep.txt
lines 6 old > grow.txt
commit start
git branch -q start
lines 10 feature > feature.txt
commit 'add feature'
{ cat grow.txt; lines 7 newer; } > grow.tmp && mv grow.tmp grow.txt
commit 'grow the file'
echo unrelated >> keep.txt
commit 'edit keep'
git update-ref refs/remotes/origin/master HEAD

expect() {
  local want=$1 label=$2 got=0
  shift 2
  (cd "$repo" && env -u HEADWORK_ROLLBACK_OK "$@" bash "$root/scripts/rollback-check.sh" origin/master "${BODY:-}" 2> "$dir/err") || got=$?
  if [[ "$got" != "$want" ]]; then
    cat "$dir/err" >&2
    echo "rollback check test failed: $label (want exit $want, got $got)" >&2
    exit 1
  fi
}

reset_branch() {
  git checkout -q -B work origin/master
}

BODY=
reset_branch
echo more >> keep.txt
commit 'ordinary edit'
expect 0 'an ordinary edit passes' env

reset_branch
git checkout -q start -- grow.txt
commit 'stale grow'
expect 1 'a whole file back to its older version fails' env

reset_branch
git rm -q feature.txt
commit 'delete a file master gained'
expect 1 'a deleted file master gained fails' env

reset_branch
git rm -q feature.txt
commit 'delete a file master gained, with the reason'
printf 'Migration: none (x)\nRollback: the feature was dropped on purpose\n' > "$dir/body.md"
BODY="$dir/body.md"
expect 0 'the Rollback line lets an intended removal through' env
printf 'Migration: none (x)\nRollback:\n' > "$dir/body.md"
expect 1 'an empty Rollback line does not' env
printf 'Migration: none (x)\n' > "$dir/body.md"
expect 1 'a body without the line does not' env
BODY=
expect 0 'HEADWORK_ROLLBACK_OK lets it through outside a pull request' env HEADWORK_ROLLBACK_OK=meant

reset_branch
{ lines 6 old; lines 3 mine; } > grow.txt
commit 'drop the lines the last change added'
expect 1 'a partial rollback fails' env

reset_branch
{ lines 6 old; lines 7 newer; lines 3 mine; } > grow.txt
commit 'keep the lines, add more'
expect 0 'an edit that keeps the last change passes' env

echo 'rollback check tests passed'
