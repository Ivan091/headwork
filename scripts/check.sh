#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

args=("$@")
quick=false
partition=
archive=
bad=false
while (( $# )); do
  case "$1" in
    --quick) quick=true ;;
    --tier)
      [[ -n "${2:-}" ]] || bad=true
      shift || true
      ;;
    --tier=*) ;;
    --partition)
      partition=${2:-}
      [[ -n "$partition" ]] || bad=true
      shift || true
      ;;
    --partition=*) partition=${1#--partition=} ;;
    --archive)
      archive=${2:-}
      [[ -n "$archive" ]] || bad=true
      shift || true
      ;;
    --archive=*) archive=${1#--archive=} ;;
    *) bad=true ;;
  esac
  shift || true
done
if [[ "$bad" == true ]]; then
  printf "usage: scripts/check.sh [--quick] [--partition hash:N/M] [--archive FILE]
"
  exit 2
fi

held=${HEADWORK_GATE_HELD:-}
held=",${held// /},"
if [[ -z "${CI:-}" && "${HEADWORK_GATE_OFF:-0}" != 1 && "${HEADWORK_HEAVY_HELD:-0}" != 1 && "$held" != *,cpu,* ]]; then
  if headwork gate status > /dev/null 2>&1; then
    exec headwork gate run cpu -- bash scripts/check.sh "${args[@]}"
  fi
  printf 'no headwork on PATH that knows gate: running without a cpu slot\n' >&2
fi

mkdir -p target/tmp/home
tests_tmp=$(cd target/tmp && { pwd -W 2>/dev/null || pwd; })
export TMP="$tests_tmp" TEMP="$tests_tmp" TMPDIR="$tests_tmp"

step() { printf '\n== %s\n' "$1"; }

run_tests() {
  export HOME="$tests_tmp/home" USERPROFILE="$tests_tmp/home" HEADWORK_HOME="$tests_tmp/home/.headwork"
  local profile=default
  if [[ -n "${CI:-}" ]]; then
    profile=ci
  fi
  local extra=()
  if [[ -n "$partition" ]]; then
    extra+=(--partition "$partition")
  fi
  if cargo nextest --version > /dev/null 2>&1; then
    if [[ -n "$archive" ]]; then
      step "cargo nextest ($profile, archive $archive)"
      cargo nextest run --archive-file "$archive" --workspace-remap . --profile "$profile" ${extra[@]+"${extra[@]}"}
    else
      step "cargo nextest ($profile)"
      cargo nextest run --workspace --locked --profile "$profile" ${extra[@]+"${extra[@]}"}
    fi
  elif [[ -n "$archive" || -n "$partition" ]]; then
    printf 'cargo-nextest is required for --archive and --partition\n' >&2
    exit 1
  else
    printf 'cargo-nextest is not installed: running the tests with cargo test\n' >&2
    step "cargo test"
    cargo test --workspace --locked --lib --bins --tests
  fi
  if [[ -z "$partition" || "${partition##*:}" == 1/* ]]; then
    step "cargo test --doc"
    cargo test --workspace --locked --doc
    step "rules text sizes"
    cargo test -p headwork --locked --test hooks every_role_text_stays -- --nocapture 2>&1 | grep -E '^rules size:'
  fi
}

if [[ -n "$archive" ]]; then
  run_tests
  printf '\narchive tests passed\n'
  exit 0
fi

step "cargo fmt --check"
cargo fmt --all --check

step "cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "cargo doc"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked

step "dated tests"
bash scripts/dated-tests.sh

step "untangle tests"
node dash/untangle.test.js

step "store migration numbers"
bash scripts/test-migration-numbers.sh
bash scripts/migration-numbers.sh

step "migration notes"
bash scripts/test-migration-line.sh
bash scripts/test-release-migration-notes.sh
bash scripts/test-release-ancestry.sh
bash scripts/test-pr-body.sh
bash scripts/test-unacquired-jobs.sh
bash scripts/test-master-red.sh
cargo run -q --locked -p headwork -- migrate check .
if [[ "${GITHUB_EVENT_NAME:-}" == "pull_request" && -f "${GITHUB_EVENT_PATH:-}" ]]; then
  body_file=$(mktemp)
  changed_file=$(mktemp)
  number=$(node scripts/pr-body.js --number)
  live=false
  if [[ -n "${GH_TOKEN:-}" && -n "$number" ]]; then
    if gh pr view "$number" --repo "${GITHUB_REPOSITORY:-}" --json body -q .body > "$body_file"; then
      live=true
    fi
  fi
  if [[ "$live" == false ]]; then
    node scripts/pr-body.js > "$body_file"
  fi
  git diff --name-only "origin/${GITHUB_BASE_REF:-master}...HEAD" > "$changed_file"
  bash scripts/migration-line.sh "$body_file" "$changed_file"
  rm -f "$body_file" "$changed_file"
else
  printf 'not a pull request run: the Migration: line of the body is checked in the pull request gate\n'
fi

step "generated reference"
if ! cargo run -q --locked -p headwork -- config reference | diff -u docs/reference.md -; then
  printf 'docs/reference.md is stale: regenerate it with `headwork config reference > docs/reference.md`\n'
  exit 1
fi

step "line length"
long=$(git ls-files -- ':!docs/' '*.rs' '*.sh' '*.toml' '*.sql' '*.yml' | xargs awk 'length > 140 { print FILENAME ":" FNR }')
if [[ -n "$long" ]]; then
  printf 'lines over 140 columns:\n%s\n' "$long"
  exit 1
fi

step "ai attribution"
bash scripts/test-attribution.sh
base=$(git rev-parse --verify -q origin/master || git rev-parse --verify -q master || true)
if [[ -n "$base" ]]; then
  git log --format=%B "$base..HEAD" | scripts/no-ai-attribution.sh "a commit message on this branch"
else
  printf 'no master ref to compare against\n'
  exit 1
fi

step "comment ban"
checker="${NO_COMMENTS_CHECK:-$HOME/.claude/skills/no-comments/scripts/check.js}"
if [[ -f "$checker" ]]; then
  mapfile -t files < <(git ls-files -- ':!docs/' '*.rs' '*.sh' '*.yml' '*.sql')
  if (( ${#files[@]} )); then
    node "$checker" "${files[@]}"
  fi
elif [[ -n "${CI:-}" ]]; then
  printf 'skipped in CI: the no-comments checker lives in the user config; the local gate runs it\n'
else
  printf 'the no-comments checker is missing at %s\n' "$checker"
  exit 1
fi

if [[ "$quick" == false ]]; then
  run_tests
fi

if [[ "$quick" == true ]]; then
  printf '\nquick checks passed; tests run in the pull request gate\n'
else
  printf '\nall checks passed\n'
fi
