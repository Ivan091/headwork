#!/usr/bin/env bash
set -eu

for file in "$@"; do
  [ -f "$file" ] || continue
  tr -d '\r' < "$file" | grep -q '^\[dash[].]' || continue
  tmp="$file.tmp"
  pattern='^\\[dash(\\.[^]]*)?\\][ \t]*(#.*)?$'
  sed 's/\r$//' "$file" | awk -v re="$pattern" '/^\[/ { skip = ($0 ~ re) } !skip { print }' > "$tmp" || { rm -f "$tmp"; exit 1; }
  [ -s "$tmp" ] || { rm -f "$tmp"; exit 1; }
  cp "$file" "$file.pre-dash-removed"
  mv "$tmp" "$file"
done
