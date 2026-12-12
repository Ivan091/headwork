#!/usr/bin/env bash
set -eu

for file in "$@"; do
  [ -f "$file" ] || continue
  grep -q '^\[dash\]' "$file" || continue
  awk '/^\[/ { skip = ($0 ~ /^\[dash\][ \t]*$/) } !skip { print }' "$file" > "$file.tmp"
  mv "$file.tmp" "$file"
done
