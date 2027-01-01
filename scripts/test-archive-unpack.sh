#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/target/tmp"
work=$(mktemp -d "$root/target/tmp/archive-unpack.XXXXXX")
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/repo/scripts" "$work/bin"
cp "$root/scripts/check.sh" "$work/repo/scripts/check.sh"

cat > "$work/bin/cargo" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$CARGO_ARGS"
dir=
while (( $# )); do
  if [[ "$1" == --extract-to ]]; then
    dir=${2:-}
  fi
  shift
done
[[ -n "$dir" && -d "$dir" && ! -e "$dir/stale" ]] && : > "$CARGO_FRESH"
exit "${CARGO_STATUS:-0}"
STUB
printf '#!/usr/bin/env bash\n' > "$work/bin/cargo-nextest"
chmod +x "$work/bin/cargo" "$work/bin/cargo-nextest"

fail() {
  printf 'archive unpack test failed: %s\n' "$1" >&2
  exit 1
}

run_check() {
  local ci=$1 tests_status=$2 got=0
  rm -f "$work/args" "$work/fresh"
  mkdir -p "$work/repo/target/nextest-extract"
  : > "$work/repo/target/nextest-extract/stale"
  PATH="$work/bin:$PATH" CI="$ci" HEADWORK_GATE_OFF=1 CARGO_ARGS="$work/args" CARGO_FRESH="$work/fresh" CARGO_STATUS="$tests_status" \
    bash "$work/repo/scripts/check.sh" --archive tests.tar.zst --no-doc-tests > "$work/log" 2>&1 || got=$?
  if [[ "$got" != "$tests_status" ]]; then
    cat "$work/log" >&2
    fail "want exit $tests_status, got $got (CI='$ci')"
  fi
}

check_unpack() {
  local dir
  dir=$(awk 'found { print; exit } $0 == "--extract-to" { found = 1 }' "$work/args")
  [[ -n "$dir" ]] || fail "nextest got no --extract-to, so it would unpack into TMPDIR, which is target/tmp"
  case "/$dir/" in
    */target/tmp/*) fail "nextest would unpack under target/tmp: $dir" ;;
  esac
  [[ -e "$work/fresh" ]] || fail "the unpack folder was not created empty: $dir"
  grep -q '^space after the tests:' "$work/log" || fail "no sizes after the tests"
}

run_check '' 0
check_unpack
[[ ! -e "$work/repo/target/nextest-extract" ]] || fail "a local run kept the unpack folder"

run_check '' 7
check_unpack
[[ ! -e "$work/repo/target/nextest-extract" ]] || fail "a failed local run kept the unpack folder"

run_check true 7
check_unpack
