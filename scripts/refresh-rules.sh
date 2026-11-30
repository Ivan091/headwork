#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
git -C "$repo" rev-parse --git-dir >/dev/null || {
    echo "refresh-rules: $repo is not a git checkout with the rules history" >&2
    exit 1
}

home="${HEADWORK_HOME:-$HOME/.headwork}"
rules="${HEADWORK_RULES_DIR:-$home/rules}"
[ -d "$rules" ] || exit 0

stamp="$(date +%Y%m%d-%H%M%S)"
backup="$home/rules.bak-$stamp"
cleaned_of_cr() { tr -d '\r' <"$1"; }

backed_up=0
for name in orchestrator lead worker reviewer explorer; do
    file="$rules/$name.md"
    [ -f "$file" ] || continue
    current="$(cleaned_of_cr "$file")"
    matched=0
    if [ -f "$repo/rules/$name.md" ] && [ "$(tr -d '' <"$repo/rules/$name.md")" = "$current" ]; then
        matched=1
    fi
    for rev in $(git log --format=%H -- "rules/$name.md"); do
        if [ "$(git show "$rev:rules/$name.md" | tr -d '\r')" = "$current" ]; then
            matched=1
            break
        fi
    done
    if [ "$matched" = 1 ]; then
        if [ "$backed_up" = 0 ]; then
            mkdir -p "$backup"
            backed_up=1
        fi
        cp "$file" "$backup/$name.md"
        rm "$file"
        echo "removed $name.md: equal to a built-in version; the next hook call writes the current one"
    else
        echo "kept $name.md: hand-edited, it stays an override (see doctor rules-folder)"
    fi
done
[ "$backed_up" = 0 ] || echo "backup: $backup"
