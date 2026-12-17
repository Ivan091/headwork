#!/usr/bin/env bash
set -euo pipefail

usage='usage: scripts/rollback-check.sh <base-ref> [<pull-request-body-file>]'
base=${1:?$usage}
body=${2:-}
window=40
min_added=6

if ! git rev-parse --verify -q "$base" > /dev/null 2>&1; then
  echo "note: $base not found, so the branch is not compared with what the base branch already holds" >&2
  exit 0
fi

git_q() { git -c core.quotepath=off "$@"; }

commits=()
while IFS= read -r line; do commits+=("$line"); done < <(git_q rev-list --first-parent -n "$window" "$base")
fork_point=$(git merge-base "$base" HEAD 2> /dev/null || echo "$base")
files=()
while IFS= read -r line; do files+=("$line"); done < <(git_q diff --name-only --no-renames "$base"...HEAD)

blob_of() {
  git rev-parse --verify -q "$1:$2" 2> /dev/null || echo absent
}

found=()
for f in ${files[@]+"${files[@]}"}; do
  [[ -z "$f" ]] && continue
  head_blob=$(blob_of HEAD "$f")
  base_blob=$(blob_of "$base" "$f")
  [[ "$head_blob" == "$base_blob" ]] && continue
  matched=
  results=$(for c in ${commits[@]+"${commits[@]}"}; do printf '%s:%s\n' "$c" "$f"; done | git cat-file --batch-check 2> /dev/null || true)
  i=0
  while IFS= read -r line; do
    c=${commits[$i]}
    i=$((i + 1))
    set -- $line
    if [[ "${2:-}" == missing ]]; then
      old=absent
    else
      old=$1
    fi
    if [[ "$old" == "$head_blob" && "$old" != "$base_blob" ]]; then
      matched=$c
      break
    fi
  done <<< "$results"
  if [[ -n "$matched" ]]; then
    found+=("$f: goes back to its version at $(git_q log -1 --format='%h %s' "$matched")")
    continue
  fi
  [[ "$head_blob" == absent || "$base_blob" == absent ]] && continue
  [[ "$(blob_of "$fork_point" "$f")" == absent ]] && continue
  last=$(git_q log -1 --format=%H "$fork_point" -- "$f")
  [[ -z "$last" ]] && continue
  parent=$(git rev-parse --verify -q "$last^" 2> /dev/null || true)
  [[ -z "$parent" ]] && continue
  added=$(git_q diff -U0 --no-renames "$parent" "$last" -- "$f" | grep -E '^\+[^+]|^\+$' | sed 's/^+//' \
    | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | awk 'length($0) >= 3' | sort -u || true)
  (($(printf '%s\n' "$added" | grep -c .) < min_added)) && continue
  in_fork=$(git show "$fork_point:$f" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -Fxc -f <(printf '%s\n' "$added") || true)
  in_head=$(git show "HEAD:$f" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -Fxc -f <(printf '%s\n' "$added") || true)
  if ((in_fork > 0 && in_head == 0)); then
    found+=("$f: drops every line added by $(git_q log -1 --format='%h %s' "$last")")
  fi
done

if ((${#found[@]} == 0)); then
  exit 0
fi

printf 'this branch undoes what %s already holds:\n' "$base" >&2
printf '  %s\n' "${found[@]}" >&2

if [[ -n "$body" ]]; then
  line=$(tr -d '\r' < "$body" | grep -m1 -E '^Rollback:' || true)
  reason=$(printf '%s' "${line#Rollback:}" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  if [[ -n "$reason" ]]; then
    printf 'allowed by the pull request body: %s\n' "$line" >&2
    exit 0
  fi
fi
if [[ -n "${HEADWORK_ROLLBACK_OK:-}" ]]; then
  printf 'allowed by HEADWORK_ROLLBACK_OK: %s\n' "$HEADWORK_ROLLBACK_OK" >&2
  exit 0
fi
echo "if the removal is meant, add a line 'Rollback: <reason>' to the pull request body (locally: HEADWORK_ROLLBACK_OK=<reason>)" >&2
echo "if not, the branch was committed from a stale tree: rebase onto $base and check 'git diff $base...HEAD'" >&2
exit 1
