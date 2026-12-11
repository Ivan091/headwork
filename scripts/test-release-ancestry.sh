#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
git init -q -b main
git config core.autocrlf false
git config user.name t
git config user.email t@example.com
git config commit.gpgsign false
git commit -q --allow-empty -m first
git commit -q --allow-empty -m on-master
on_master=$(git rev-parse HEAD)
git checkout -q -b side
git commit -q --allow-empty -m on-side
on_side=$(git rev-parse HEAD)
git checkout -q main

fail() {
  echo "release ancestry test failed: $1" >&2
  exit 1
}

printf '[{"number":1,"mergeCommit":{"oid":"%s"}}]' "$on_master" > ok.json
bash "$root/scripts/release-ancestry.sh" main ok.json || fail "a merged pull request was reported missing"

printf '[]' > none.json
bash "$root/scripts/release-ancestry.sh" main none.json || fail "no pull requests must pass"

printf '[{"number":1,"mergeCommit":{"oid":"%s"}},{"number":2,"mergeCommit":{"oid":"%s"}},{"number":3,"mergeCommit":null}]' \
  "$on_master" "$on_side" > bad.json
status=0
bash "$root/scripts/release-ancestry.sh" main bad.json 2> err || status=$?
[[ "$status" == 1 ]] || fail "missing pull requests must fail (exit $status)"
grep -qF '#2' err || fail "pull request 2 not named: $(cat err)"
grep -qF '#3' err || fail "pull request 3 not named: $(cat err)"
grep -qF '#1' err && fail "pull request 1 wrongly named: $(cat err)"
exit 0
