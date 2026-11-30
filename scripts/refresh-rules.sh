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
without_cr() { tr -d '\r'; }

backed_up=0
for name in orchestrator lead worker reviewer explorer; do
    file="$rules/$name.md"
    [ -f "$file" ] || continue
    current="$(without_cr <"$file")"
    matched=0
    if [ -f "$repo/rules/$name.md" ] && [ "$(without_cr <"$repo/rules/$name.md")" = "$current" ]; then
        matched=1
    fi
    revs="$(git -C "$repo" log --format=%H -- "rules/$name.md")" || {
        echo "refresh-rules: git log of rules/$name.md failed in $repo" >&2
        exit 1
    }
    if [ -z "$revs" ] && [ ! -f "$repo/rules/$name.md" ]; then
        echo "refresh-rules: no history of rules/$name.md in $repo" >&2
        exit 1
    fi
    for rev in $revs; do
        [ "$matched" = 0 ] || break
        if [ "$(git -C "$repo" show "$rev:rules/$name.md" | without_cr)" = "$current" ]; then
            matched=1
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
