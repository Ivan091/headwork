#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/freeze-check.sh <base-ref> [<pull-request-body-file>] [<head-ref>]'
base=${1:?$usage}
body=${2:-}
head=${3:-HEAD}
if [[ -n "$body" ]]; then
  body=$(cd "$(dirname "$body")" && pwd)/$(basename "$body")
fi
limit=20
note_over=100
charter=docs/charter.md
placeholder='Freeze: go by the user, <YYYY-MM-DD> (#<item>)'

cd "$(git rev-parse --show-toplevel)"

for ref in "$base" "$head"; do
  if ! git rev-parse --verify -q "$ref^{commit}" > /dev/null; then
    printf 'freeze check: no such ref: %s\n' "$ref" >&2
    exit 1
  fi
done

frozen_table() {
  tr -d '\r' | awk -F'|' '
    /^#+ / { inside = ($0 ~ /^#+ Frozen paths[[:space:]]*$/); next }
    inside && /^\|/ {
      area = $2
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", area)
      cell = $3
      while (match(cell, /`[^`]+`/)) {
        print area "\t" substr(cell, RSTART + 1, RLENGTH - 2)
        cell = substr(cell, RSTART + RLENGTH)
      }
    }'
}

current=
if [[ -f "$charter" ]]; then
  current=$(frozen_table < "$charter")
fi
if [[ -z "$current" ]]; then
  printf 'freeze check: no "Frozen paths" table in %s\n' "$charter" >&2
  exit 1
fi

stale=()
while IFS=$'\t' read -r area path; do
  if [[ -z "$(git ls-files -- ":(glob)$path")" ]]; then
    stale+=("$area: $path")
  fi
done <<< "$current"
if ((${#stale[@]})); then
  printf 'freeze check: these paths of the "Frozen paths" table in %s match no tracked file:\n' "$charter" >&2
  printf '  %s\n' "${stale[@]}" >&2
  exit 1
fi

table=$(git show "$base:$charter" 2> /dev/null | frozen_table || true)
table=${table:-$current}

areas=()
specs=()
while IFS=$'\t' read -r area path; do
  i=0
  while ((i < ${#areas[@]})) && [[ "${areas[$i]}" != "$area" ]]; do
    i=$((i + 1))
  done
  areas[i]=$area
  specs[i]+=" :(glob)$path"
done <<< "$table"

features=()
others=()
commits=$(git log --no-merges --format='%H %s' "$base..$head")
feat_subject='^feat(\([^)]*\))?!?:'
while read -r commit subject; do
  [[ -n "$commit" ]] || continue
  if [[ "$subject" =~ $feat_subject ]]; then
    features+=("$commit")
  else
    others+=("$commit")
  fi
done <<< "$commits"

numstat() {
  local paths=$1 commit
  shift
  local -a spec
  read -r -a spec <<< "$paths"
  for commit in "$@"; do
    git -c core.quotepath=off show --no-renames --numstat --format= "$commit" -- "${spec[@]}"
  done | awk -F'\t' '
    $1 != "-" && NF == 3 { net[$3] += $1 - $2 }
    END { for (file in net) print net[file] "\t" file }' | sort -k2
}

total=0
other_total=0
report=()
for i in "${!areas[@]}"; do
  rows=$(numstat "${specs[$i]}" ${features[@]+"${features[@]}"})
  if [[ -n "$rows" ]]; then
    sum=0
    files=()
    while IFS=$'\t' read -r net file; do
      sum=$((sum + net))
      files+=("$(printf '    %+d %s' "$net" "$file")")
    done <<< "$rows"
    total=$((total + sum))
    report+=("$(printf '  %s: %+d net lines' "${areas[$i]}" "$sum")" "${files[@]}")
  fi
  rows=$(numstat "${specs[$i]}" ${others[@]+"${others[@]}"})
  while IFS=$'\t' read -r net file; do
    [[ -n "$net" ]] && other_total=$((other_total + net))
  done <<< "$rows"
done

if ((other_total > note_over)); then
  printf 'note: commits that are not feat add %d net lines to frozen paths (%s); this passes\n' "$other_total" "$charter"
fi

if ((total <= limit)); then
  exit 0
fi

go_line='^Freeze: go by the user, [0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01]) \(#[1-9][0-9]*\)[[:space:]]*$'

line=
if [[ -n "$body" ]]; then
  line=$(tr -d '\r' < "$body" | grep -m1 -E '^Freeze:' || true)
fi
if [[ "$line" =~ $go_line ]]; then
  printf 'frozen paths grow by %d net lines, allowed by the pull request body: %s\n' "$total" "$line"
  exit 0
fi
if [[ -n "${HEADWORK_FREEZE_OK:-}" ]]; then
  given="Freeze: ${HEADWORK_FREEZE_OK#Freeze: }"
  if [[ "$given" =~ $go_line ]]; then
    printf 'frozen paths grow by %d net lines, allowed by HEADWORK_FREEZE_OK: %s\n' "$total" "$given"
    exit 0
  fi
  line=$given
fi

printf 'feat commits add %d net lines to paths the charter freezes (more than %d needs the go of the user):\n' "$total" "$limit" >&2
printf '%s\n' "${report[@]}" >&2
if [[ -n "$line" ]]; then
  printf "not accepted: '%s' is not of the form '%s'\n" "$line" "$placeholder" >&2
fi
printf "if the user ordered this feature, add to the pull request body (locally: HEADWORK_FREEZE_OK) the line\n  %s\n" "$placeholder" >&2
printf 'the go is an accepted proposal, an answered question or a typed order that names the frozen area; never a default start\n' >&2
exit 1
