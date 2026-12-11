#!/usr/bin/env bash
set -euo pipefail

failing_tests() {
    awk -F'\t' 'NF >= 3 { sub(/^[^ ]+ /, "", $3); print $3 }' |
        grep -E '^\s*(FAIL|SIGABRT|SIGSEGV|TIMEOUT) \[' |
        sed -E 's/^\s*(FAIL|SIGABRT|SIGSEGV|TIMEOUT) \[[^]]*\] \([^)]*\) //' |
        sort -u
}
