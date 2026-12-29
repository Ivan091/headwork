#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
repo="$dir/repo"
mkdir -p "$repo/docs" "$repo/frozen" "$repo/open"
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
  local n=$1
  for ((i = 1; i <= n; i++)); do echo "line number $i"; done
}

table() {
  printf '# charter\n\n### Frozen paths\n\n| Area | Paths |\n|---|---|\n'
  printf '| %s | %s |\n' "$@"
  printf '\n## Next\n\n| not | `a/path` |\n'
}

table Review '`frozen/review*.rs`, `frozen/deep/**`' Surfaces '`frozen/desk.md`' > docs/charter.md
mkdir -p frozen/deep/er
lines 30 > frozen/review.rs
lines 3 > frozen/deep/er/graph.toml
lines 3 > frozen/desk.md
lines 3 > open/tool.rs
commit start
git update-ref refs/remotes/origin/master HEAD

body="$dir/body.md"
BODY=
expect() {
  local want=$1 label=$2 got=0
  shift 2
  (cd "$repo" && env -u HEADWORK_FREEZE_OK "$@" bash "$root/scripts/freeze-check.sh" origin/master "$BODY" > "$dir/out" 2>&1) || got=$?
  if [[ "$got" != "$want" ]]; then
    cat "$dir/out" >&2
    echo "freeze check test failed: $label (want exit $want, got $got)" >&2
    exit 1
  fi
}

says() {
  if ! grep -qF -- "$1" "$dir/out"; then
    cat "$dir/out" >&2
    echo "freeze check test failed: the output lacks: $1" >&2
    exit 1
  fi
}

silent_about() {
  if grep -qF -- "$1" "$dir/out"; then
    cat "$dir/out" >&2
    echo "freeze check test failed: the output holds: $1" >&2
    exit 1
  fi
}

reset_branch() {
  git checkout -q -B work origin/master
}

grow() {
  lines "$1" >> "$2"
}

reset_branch
expect 0 'an empty range passes' env

grow 50 open/tool.rs
commit 'feat: a feature outside the areas'
expect 0 'a feature outside the areas passes' env

reset_branch
grow 20 frozen/review.rs
commit 'feat: twenty lines'
expect 0 'exactly 20 net lines passes' env

grow 1 frozen/desk.md
commit 'feat(desk)!: one more'
expect 1 '21 net lines over two areas and two commits fail' env
says 'add 21 net lines'
says 'Review: +20 net lines'
says '+1 frozen/desk.md'
says 'Freeze: go by the user, <YYYY-MM-DD> (#<item>)'

reset_branch
grow 30 frozen/deep/er/graph.toml
commit 'feat(review): a graph'
expect 1 'a feature inside a ** path fails' env

BODY="$body"
printf 'Migration: none (x)\r\nFreeze: go by the user, 2026-12-29 (#1091)\r\n' > "$body"
expect 0 'the line lets the same feature through, carriage returns and all' env
for bad in 'Freeze: go by the user, <YYYY-MM-DD> (#<item>)' 'Freeze: go by the user, 2026-12-29' \
  'Freeze: yes (#1091)' 'Freeze: go by the user, 2026-13-29 (#1091)' 'Freeze:'; do
  printf '%s\n' "$bad" > "$body"
  expect 1 "a malformed line does not: $bad" env
  says 'not accepted'
done
BODY=
expect 0 'HEADWORK_FREEZE_OK passes' env HEADWORK_FREEZE_OK='Freeze: go by the user, 2026-12-29 (#1091)'
expect 0 'HEADWORK_FREEZE_OK passes without the prefix' env HEADWORK_FREEZE_OK='go by the user, 2026-12-29 (#1091)'
expect 1 'HEADWORK_FREEZE_OK of another form does not' env HEADWORK_FREEZE_OK=yes

reset_branch
lines 25 > frozen/review.rs
grow 3 frozen/desk.md
commit 'feat: removes more than it adds'
expect 0 'a feature that removes more than it adds passes' env

reset_branch
grow 100 frozen/review.rs
commit 'fix: a long fix'
expect 0 'a fix inside passes' env
silent_about 'note:'
grow 1 frozen/desk.md
commit 'refactor: one more line'
expect 0 'more than 100 net lines outside feat passes' env
says 'note: commits that are not feat add 101 net lines'

reset_branch
git mv frozen/review.rs frozen/review_two.rs
commit 'feat: rename inside the list'
expect 0 'a rename inside the listed paths adds nothing' env

reset_branch
grow 30 frozen/review.rs
table Surfaces '`frozen/desk.md`' > docs/charter.md
commit 'feat: takes its path off the list'
expect 1 'a branch cannot take its own path off the list' env

reset_branch
table Review '`frozen/review*.rs`, `frozen/gone.rs`' > docs/charter.md
commit 'docs: a stale path'
expect 1 'a listed path without a file fails' env
says 'Review: frozen/gone.rs'

reset_branch
git rm -q docs/charter.md
commit 'start without a table'
git update-ref refs/remotes/origin/master HEAD
git checkout -q -B work origin/master
mkdir -p docs
table Review '`frozen/review*.rs`' > docs/charter.md
grow 30 frozen/review.rs
commit 'feat: the first table'
expect 1 'a base without a table takes the table of the working tree' env
says 'Review: +30 net lines'
says '+30 frozen/review.rs'

git reset -q --hard HEAD~1
mkdir -p docs
table Review '`frozen/review*.rs`' > docs/charter.md
grow 50 open/tool.rs
commit 'feat: the first table and a feature outside it'
expect 0 'a base without a table freezes only the paths of the working tree table' env
