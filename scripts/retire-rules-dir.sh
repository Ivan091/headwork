#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
home="${HEADWORK_HOME:-$HOME/.headwork}"
rules="$home/rules"

if [ -f "$home/config.toml" ] && grep -Eq '^[[:space:]]*rules_dir[[:space:]]*=' "$home/config.toml"; then
    echo "retire-rules-dir: config.toml sets rules_dir, which headwork no longer reads; the rules folder is always $rules." >&2
    echo "retire-rules-dir: move any hand-edited files from that folder into $rules, or add them as store rules (rule_add)." >&2
fi

[ -d "$rules" ] || exit 0

backup="$home/rules.bak-$(date +%Y%m%d)"
if [ ! -e "$backup" ]; then
    cp -R "$rules" "$backup"
    echo "backup: $backup"
fi

HEADWORK_HOME="$home" HEADWORK_RULES_DIR="$rules" bash "$repo/scripts/refresh-rules.sh"
