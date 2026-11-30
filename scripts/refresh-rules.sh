#!/usr/bin/env bash
set -euo pipefail

home="${HEADWORK_HOME:-$HOME/.headwork}"
rules="$home/rules"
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
rm -f "$rules/.managed"
[ "$backed_up" = 0 ] || echo "backup: $backup"
