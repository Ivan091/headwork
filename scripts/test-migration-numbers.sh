#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

die() {
  echo "migration numbers test failed: $1" >&2
  if [[ -f "$dir/err" ]]; then cat "$dir/err" >&2; fi
  exit 1
}

check() {
  local want=$1 label=$2 where=$3 base=$4 got=0
  (cd "$where" && bash "$root/scripts/migration-numbers.sh" m "$base" 2> "$dir/err") || got=$?
  if [[ "$got" != "$want" ]]; then die "$label (want exit $want, got $got)"; fi
}

says() {
  if ! grep -qE "$1" "$dir/err"; then die "no line matches: $1"; fi
}

setup() {
  rm -rf "$dir/m"
  mkdir "$dir/m"
  for f in "$@"; do
    : > "$dir/m/$f"
  done
}

setup 0001_a.sql 0002_b.sql
check 0 'contiguous numbers' "$dir" none

setup 0001_a.sql 0002_b.sql 20261225t1530_c.sql 20261225t1530_d.sql
check 0 'timed names after the numbered ones, two in one minute' "$dir" none

setup 20261225t1530_c.sql
check 0 'timed names alone' "$dir" none

setup 0001_a.sql 0002_b.sql 0002_c.sql
check 1 'duplicate number' "$dir" none
says 'number 0002 is used twice: 0002_b.sql 0002_c.sql'

setup 0001_a.sql 0003_c.sql
check 1 'gap' "$dir" none

for bad in bad.sql 20261225T1530_c.sql 20261225t153_c.sql 20261225t1530_Job.sql 20261225t1530.sql; do
  setup 0001_a.sql "$bad"
  check 1 "badly named file $bad" "$dir" none
done

repo="$dir/repo"
mkdir -p "$repo/m"
on() {
  (cd "$repo" && git checkout -q "$@")
}
add() {
  (cd "$repo" && : > "m/$1" && git add -A && git commit -q -m "$1")
}
(
  cd "$repo"
  git init -q -b master
  git config user.email t@t
  git config user.name t
)
add 0001_a.sql

on -b numbered
add 0002_x.sql
check 1 'a new numbered file' "$repo" master
says 'git mv m/0002_x.sql m/[0-9]{8}t[0-9]{4}_x.sql'
check 0 'a missing base only prints a note' "$repo" nosuchbase
says 'not found'

on -b early master
add 20260101t0000_early.sql
check 0 'a timed file, none on the base' "$repo" master

on master
add 20260201t0000_other.sql
on early
check 1 'a timed file before the newest of the base' "$repo" master
says 'sorts before 20260201t0000_other.sql'
says 'git mv m/20260101t0000_early.sql m/[0-9]{8}t[0-9]{4}_early.sql'
(cd "$repo" && eval "$(sed -n 's/^rename it: //p' "$dir/err")")
check 0 'the printed rename settles it' "$repo" master

on -f -b late master
add 20260301t0000_late.sql
check 0 'a timed file after the newest of the base' "$repo" master

on -b several master
add 20260101t0100_first.sql
add 20260301t0100_second.sql
check 1 'several timed files, one before the newest of the base' "$repo" master
(cd "$repo" && eval "$(sed -n 's/^rename it: //p' "$dir/err")")
if [[ "$(cd "$repo/m" && ls ./*_first.sql ./*_second.sql | LC_ALL=C sort | sed 's/.*_//' | tr '\n' ' ')" != 'first.sql second.sql ' ]]; then
  die 'the renames turn the order of one branch around'
fi
check 0 'the printed renames settle several files' "$repo" master
(cd "$repo" && git add -A && git commit -q -m renamed)

on -b future master
add 29990101t0000_typo.sql
check 1 'a timed file from the future' "$repo" master
says 'dated in the future'
(cd "$repo" && eval "$(sed -n 's/^rename it: //p' "$dir/err")")
check 0 'the printed rename settles a date in the future' "$repo" master
(cd "$repo" && git reset -q --hard)

on -b base-ahead master
add 29990101t0000_typo.sql
on -b after-ahead master
add 20260301t0200_mine.sql
check 1 'a base that is dated ahead' "$repo" base-ahead
says 'take a time after it instead'

for gone in 0001_a.sql 20260201t0000_other.sql; do
  on -b "gone-$gone" master
  (cd "$repo" && git rm -q "m/$gone" && git commit -q -m gone)
  check 1 "a removed migration $gone" "$repo" master
  says "m/$gone is on master and gone here"
done
on -b renamed-merged master
(cd "$repo" && git mv m/20260201t0000_other.sql m/20260401t0000_other.sql)
check 1 'a renamed migration of the base' "$repo" master
says 'm/20260201t0000_other.sql is on master and gone here'
(cd "$repo" && git reset -q --hard)

on master
(cd "$repo" && git merge -q --no-edit late)
on -b landed-late master
add 20260215t0000_landed.sql
on master
(cd "$repo" && git merge -q --no-edit landed-late)
check 0 'a migration that landed late is accepted once it is on the base' "$repo" master

on -b behind "$(cd "$repo" && git rev-list --max-parents=0 master)"
check 0 'a branch behind the base lacks its newer migrations' "$repo" master

echo "migration numbers tests passed"
