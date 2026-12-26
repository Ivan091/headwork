#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

args=("$@")
quick=false
partition=
archive=
bad=false
doc_tests=true
only_doc_tests=false
while (( $# )); do
  case "$1" in
    --quick) quick=true ;;
    --doc-tests) only_doc_tests=true ;;
    --no-doc-tests) doc_tests=false ;;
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
  printf "usage: scripts/check.sh [--quick] [--partition hash:N/M] [--archive FILE] [--doc-tests] [--no-doc-tests]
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

leftover_marker="$tests_tmp/tests-started"
run_header="# run $(date -u +%Y-%m-%dT%H:%M:%SZ) pid=$$ ${args[*]:-}"

begin_temp_check() {
  find target/tmp -maxdepth 1 -name '.tmp*' -mmin +1440 -exec rm -rf {} + 2> /dev/null || true
  touch "$leftover_marker"
  local log
  for log in refused-kills.log test-spawned.log; do
    if [[ -f "target/tmp/$log" ]]; then
      tail -n 2000 "target/tmp/$log" > "target/tmp/$log.trim"
      mv "target/tmp/$log.trim" "target/tmp/$log"
    fi
    printf '%s\n' "$run_header" >> "target/tmp/$log"
  done
}

end_refused_check() {
  local log=target/tmp/refused-kills.log own refused
  own=$(grep -nxF -- "$run_header" "$log" | tail -n 1 | cut -d: -f1 || true)
  refused=
  if [[ -n "$own" ]]; then
    refused=$(tail -n +"$((own + 1))" "$log" | grep -v '^#' || true)
  fi
  if [[ -n "$refused" ]]; then
    printf 'tests asked to end a process or close a host session that was not theirs (%s):\n%s\n' "$log" "$refused" >&2
    exit 1
  fi
}

end_temp_check() {
  local left
  left=$(find target/tmp -maxdepth 1 -name '.tmp*' -newer "$leftover_marker")
  if [[ -n "$left" ]]; then
    printf 'tests left temporary folders in target/tmp:\n%s\n' "$left" >&2
    exit 1
  fi
}

test_env() {
  local real_rustup="${RUSTUP_HOME:-$HOME/.rustup}" real_cargo="${CARGO_HOME:-$HOME/.cargo}"
  if command -v cygpath > /dev/null 2>&1; then
    real_rustup=$(cygpath -m "$real_rustup")
    real_cargo=$(cygpath -m "$real_cargo")
  fi
  export RUSTUP_HOME="$real_rustup" CARGO_HOME="$real_cargo"
  export HOME="$tests_tmp/home" USERPROFILE="$tests_tmp/home" HEADWORK_HOME="$tests_tmp/home/.headwork"
}

script_tests_needed() {
  local ref base changed inputs=(scripts .github .githooks)
  ref=$(git rev-parse --verify -q origin/master || git rev-parse --verify -q master) || return 0
  base=$(git merge-base HEAD "$ref") || return 0
  changed=$(git diff --name-only --no-renames "$base" -- "${inputs[@]}" &&
    git diff --name-only --no-renames --cached "$base" -- "${inputs[@]}" &&
    git ls-files --others --exclude-standard -- "${inputs[@]}") || return 0
  [[ -n "$changed" ]]
}

run_script_tests() {
  local logs i failed=0 pids=() tests=(scripts/test-*.sh)
  logs=$(mktemp -d "$tests_tmp/script-tests.XXXXXX")
  for i in "${!tests[@]}"; do
    bash "${tests[$i]}" > "$logs/$i.log" 2>&1 < /dev/null &
    pids+=("$!")
  done
  for i in "${!tests[@]}"; do
    if ! wait "${pids[$i]}"; then
      printf '\n%s failed:\n' "${tests[$i]}"
      cat "$logs/$i.log"
      failed=1
    fi
  done
  rm -rf "$logs"
  if (( failed )); then
    exit 1
  fi
  printf '%s script tests passed\n' "${#tests[@]}"
}

run_doc_tests() {
  step "cargo test --doc"
  cargo test --workspace --locked --doc
  step "rules text sizes"
  cargo test -p headwork --locked --test hooks every_role_text_stays -- --nocapture 2>&1 | grep -E '^rules size:'
}

run_tests() {
  begin_temp_check
  test_env
  local profile=default
  if [[ -n "${CI:-}" ]]; then
    profile=ci
  fi
  local extra=()
  if [[ -n "$partition" ]]; then
    extra+=(--partition "$partition")
  fi
  if command -v cargo-nextest > /dev/null 2>&1; then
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
  step "tests left no temporary folders"
  end_temp_check
  step "tests ended no process and closed no host session of the machine"
  end_refused_check
  if [[ "$doc_tests" == true && ( -z "$partition" || "${partition##*:}" == 1/* ) ]]; then
    run_doc_tests
  fi
}

if [[ "$only_doc_tests" == true ]]; then
  test_env
  run_doc_tests
  printf '\ndoc tests passed\n'
  exit 0
fi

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

step "script tests"
if [[ -n "${CI:-}" ]] || script_tests_needed; then
  run_script_tests
else
  printf 'skipped: nothing under scripts/, .github/ or .githooks/ differs from the merge base with master; CI always runs them\n'
fi

step "store migration names"
bash scripts/migration-numbers.sh

step "migration notes"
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

step "rollback check"
rollback_base=$(git rev-parse --verify -q origin/master || git rev-parse --verify -q master || true)
if [[ -z "$rollback_base" ]]; then
  printf 'no master ref to compare against\n'
  exit 1
fi
if [[ "${GITHUB_EVENT_NAME:-}" == "pull_request" && -f "${GITHUB_EVENT_PATH:-}" ]]; then
  rollback_body=$(mktemp)
  number=$(node scripts/pr-body.js --number)
  live=false
  if [[ -n "${GH_TOKEN:-}" && -n "$number" ]]; then
    if gh pr view "$number" --repo "${GITHUB_REPOSITORY:-}" --json body -q .body > "$rollback_body"; then
      live=true
    fi
  fi
  if [[ "$live" == false ]]; then
    node scripts/pr-body.js > "$rollback_body"
  fi
  rollback_base="origin/${GITHUB_BASE_REF:-master}"
  bash scripts/rollback-check.sh "$rollback_base" "$rollback_body"
  rm -f "$rollback_body"
else
  bash scripts/rollback-check.sh "$rollback_base"
fi

step "generated reference"
if ! cargo run -q --locked -p headwork -- config reference | diff -u docs/reference.md -; then
  printf 'docs/reference.md is stale: regenerate it with `headwork config reference > docs/reference.md`\n'
  exit 1
fi

step "test temporary folders"
bare=$(git ls-files -- 'crates/*.rs' | grep -vE '/test_tmp\.rs$|/tests/common/mod\.rs$' | xargs awk '
  FNR == 1 { in_tests = (FILENAME ~ /\/tests\//) }
  /^[[:space:]]*#!?\[cfg\(test\)\]/ { in_tests = 1 }
  in_tests && /tempfile::tempdir\(|tempfile::tempfile\(|TempDir::new\(|Builder::new\(\)\.tempdir\(|NamedTempFile::new\(|env::temp_dir\(/ {
    print FILENAME ":" FNR
  }')
if [[ -n "$bare" ]]; then
  printf 'tests must take temporary folders from the test_tmp or common helper, under target/tmp:\n%s\n' "$bare"
  exit 1
fi

step "line length"
long=$(git ls-files -- ':!docs/' '*.rs' '*.sh' '*.toml' '*.sql' '*.yml' | xargs awk 'length > 140 { print FILENAME ":" FNR }')
if [[ -n "$long" ]]; then
  printf 'lines over 140 columns:\n%s\n' "$long"
  exit 1
fi

step "ai attribution"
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
    if command -v cygpath > /dev/null; then
      checker=$(cygpath -m "$checker")
    fi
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
