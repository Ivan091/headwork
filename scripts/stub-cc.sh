#!/usr/bin/env bash
set -euo pipefail

previous=
for arg in "$@"; do
  case "$arg" in
    -Fo?*) : > "${arg#-Fo}" ;;
    -out:* | -OUT:*) : > "${arg#*:}" ;;
    *)
      if [[ "$previous" == -o ]]; then
        : > "$arg"
      fi
      ;;
  esac
  previous=$arg
done
