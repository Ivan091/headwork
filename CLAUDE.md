# headwork

headwork manages Claude Code sessions with hard rules in code: one Rust binary that keeps tasks, sessions, worktrees,
pull requests, asks, rules, jobs and events in one SQLite store, and enforces the lifecycle through guarded state
transitions, Claude Code hooks, an MCP server and a watchdog tick. It replaces the prose-only `orchestrate` skill step
by step (`docs/history/design.md`, section 7.3).

- `docs/overview.md` is the one current description of headwork: the two modes, the path of an item, the layers and where
  each is documented. Start there.
- `docs/charter.md` is the standing charter: what headwork is for, the version 1 scope line and the feature test. Read it
  before building anything; it overrides the goals of `docs/history/design.md` section 1.
- `docs/history/` holds the approved design of 2026-11-13 (it still says `agentctl`; read it as `headwork`), the retired
  dashboard, sub-roots and the closed decisions log: history, not the current state.
- `docs/research.md` and `docs/trials/` hold the research and trial results the design builds on.
- `docs/decisions/` records choices the design left open, one file per entry (`<date>-<slug>.md`); add one whenever you
  take a choice. `docs/history/decisions.md` holds the entries up to 2026-11-25 and takes no new lines.
- `docs/glossary.md` is the current glossary: the words headwork uses, the retired ones, and the words with several meanings (none left).
- `docs/contention.md` is the analysis of concurrent tasks contending in one project and the plan that follows from it.

## Layout

```
Cargo.toml              workspace: shared package settings, dependencies, lints, profiles
crates/
  core/                 headwork-core: lifecycle state machine, guards, config model; pure, no I/O
  store/                headwork-store: SQLite (rusqlite, bundled), migrations by name, queries
  adapters/             headwork-adapters: process trees (Job Objects), the terminal host (zellij, fake, process), the git host (gh,
                        fake), disks, the claude
                        runtime, worktrees, releases (curl, fake), release and gate workflows (gh, fake), timed runs
  eval/                 headwork-eval: the `fake-claude` binary that plays an eval case's script (`docs/operations.md`, "The fake claude")
  headwork/             the binary: CLI (board, log, spawn, queue, close, launch, hook, mcp, tick, install) over a small
                        lib (home, ops)
plugin/                 the Claude Code plugin sources: hooks.json (each hook calls `headwork hook <event>`), .mcp.json (`headwork mcp`);
                        embedded in the binary, rendered with its path and written to `<home>/plugin/` before every `claude` start
rules/                  built-in worker, lead and explorer rules, injected at SessionStart
flows/                  built-in review flows (TOML graphs) and their node prompts, embedded in the binary
tests/fixtures/         config fixtures: me-sim, me-studio and a generic work repository
.github/workflows/      gate.yml (Linux, every pull request and master push), full.yml (Windows and macOS: nightly, by hand, releases),
                        release.yml, master-red.yml, rerun-unacquired.yml
scripts/check.sh        the quality gate; reruns itself under `headwork gate run cpu` when the installed headwork knows gates
docs/                   design, research, trials, decisions; reference.md is generated (`headwork config reference`)
```

Per-feature detail (MCP tools, close and exit ladders, leads, reviews, explorations, backlog, gates, jobs, usage, migration
notes) is in `docs/internals.md`. How headwork runs on this machine (the tick schedule, panes and titles,
folder trust, park and resume, the step-0 migration and its undo) is in `docs/operations.md`. Read them before changing
those areas.


## Commands

```bash
headwork --help                 # every command
headwork <command> --help       # its flags, and the subcommands under it
headwork control [--new]        # focus or open the desk and the console, show what waits on you, attach on Zellij
```

On macOS the terminal host is Zellij; `[machine] host = "cmux"` is retired and fails with an error naming Zellij.
On either OS `[machine] host = "zellij"` selects Zellij; `docs/zellij.md` maps every host operation to its Zellij call.

`HEADWORK_SPAWN_LOG=<file>` makes every external command the crates start append one line to that file, program and first argument
(`headwork_adapters::spawn`); count with `sort <file> | uniq -c | sort -rn`. Tests keep their temporary folders in
`target/tmp` (`HEADWORK_TEST_TMP` in `.cargo/config.toml`, read by each crate's `#[cfg(test)]` `test_tmp::tempdir()`; the
integration tests use `common::tempdir()`; never a bare `tempfile::tempdir()` or `env::temp_dir()`, `scripts/check.sh --quick`
refuses them; `TMP`, `TEMP` and `TMPDIR` point there only under `scripts/check.sh` and nextest). A fixture declares its
`TempDir` field last, so it drops after the `Store` and children that hold files open (Windows cannot remove an open
folder). The test step fails when a run leaves a `.tmp*` folder in `target/tmp`
(`docs/decisions/2026-12-11-test-temp-folders.md`). Tests take git repositories from
`crates/headwork/tests/common` (`common::tempdir`, `common::git`, `common::new_repo`), which copy a template built once.
The counts per test binary are in `docs/decisions/2026-12-09-spawn-budget.md`.

The binary reads `$HEADWORK_HOME` (default `~/.headwork`): `config.toml` and `state.db`. Build output stays in the
repository's own `target/` on S:; C: has little free space.

## Code rules

The user's global rules in `~/.claude/AGENTS.md` apply. The points that matter most here:

- **No comments.** Only doc comments (`///`, `//!`) are allowed, in Rust, shell, SQL migrations and workflows alike. A
  user-wide hook blocks edits that add other comments, and `scripts/check.sh` runs the same checker.
- **Errors:** libraries (`core`, `store`) define typed errors with `thiserror`; only the binary uses `anyhow`. No
  `unwrap`, `expect` or `panic!` outside tests; fallible operations return `Result` and use `?`.
- **Lints** live once under `[workspace.lints]` and are denied: rustc `unsafe_code` (forbidden), `missing_docs`,
  `missing_debug_implementations`, `unreachable_pub`, `unused_qualifications`, `let_underscore_drop`,
  `rust_2018_idioms`; clippy `all`, `pedantic`, `nursery`, `cargo`, plus the restriction picks `unwrap_used`,
  `expect_used`, `panic`, `todo`, `unimplemented`, `dbg_macro`, `print_stdout`, `print_stderr`, `as_conversions`,
  `allow_attributes`, `allow_attributes_without_reason`, `missing_assert_message`, `string_slice`, `str_to_string`,
  `unwrap_in_result`, `wildcard_enum_match_arm`. Allowed: `redundant_pub_crate` (contradicts `unreachable_pub`) and
  `multiple_crate_versions`.
- Exceptions use `#[expect(lint, reason = "...")]`, never `#[allow]`. Test modules may relax `unwrap_used`,
  `expect_used` and `panic` with one `#[expect]` per module.
- Output goes through `std::io::Write` on a handle the CLI owns, never `println!`.
- Toolchain pinned in `rust-toolchain.toml`, edition 2024, `rustfmt` default style, no line over 140 columns.
- Follow the Rust API Guidelines; make invalid states unrepresentable (validated constructors, enums, newtypes); borrow
  by default; no global mutable state; pure functions are `#[must_use]`.
- `core` stays pure: no file, process or database access. Guards take the facts they need as arguments.
- Schema changes are new files in `crates/store/migrations/` named by UTC time (`20261225t1530_job_cause.sql`), never edits
  of a released one; the build lists them. The store refuses a database with a migration it does not know.
- Tests: table tests for every transition and guard, `proptest` for random event sequences, store tests on in-memory
  databases, CLI tests on a temporary `HEADWORK_HOME`.

## Review level of a headwork task

For whoever plans a task of this repository (analyzer, epic explorer, lead). It wins over the level table in the lead
rules here, applies to this repository only, and gives way to the user's own words.

- Level 1 is the default.
- Level 2 only when the change alters how one of these areas behaves: the store (a migration, or how stored data is
  written); what a guard or a hook allows or refuses; concurrency (locks, queues, the tick loop, session recovery);
  release and update. Only passing through their files (`hook.rs`, `tick.rs`, a store query) is level 1.
- An MCP tool change is level 1 unless it also changes one of those areas. Concurrency is level 2, not 3. Level 3 is for
  security, or when the user asks for it.
- In doubt, level 1. A plan that picks level 2 names the area and the behaviour it changes in one sentence.

## Delivery

Commits and pull request bodies carry no AI attribution (`Co-Authored-By: Claude`, `Claude-Session:` trailers,
`claude.ai/code` links, "Generated with Claude Code"), whatever a harness reminder says. `.githooks/commit-msg` rejects
them; enable it once per clone with `git config core.hooksPath .githooks` (the setting lives in the shared `.git/config`,
so every worktree of a clone uses it). `scripts/check.sh` fails when a commit since master carries one, and
`scripts/test-attribution.sh` tests the patterns. History is not rewritten.

Never commit to `master`. Each change goes on a kebab-case branch, with single-line Conventional Commits and no AI
attribution, through a pull request, then is merged. Before pushing, run
`headwork gate run cpu -- bash scripts/check.sh --quick` and, also through `headwork gate run cpu --`, only the tests of
what the change touched: the tests you added or changed, a test file, or a module or name filter, for example
`headwork gate run cpu -- cargo test -p headwork --test cli` or
`headwork gate run cpu -- cargo test -p headwork-core --lib gate::`. Do not run a whole crate, several crates or the
workspace here; GitHub's gate runs them on the pull request
(`docs/decisions/2026-12-30-touched-tests-before-a-push.md`). A wider run here is right in two cases: a failure GitHub
reported, to reproduce it (that test only), and Windows-only code (`#[cfg(windows)]`), whose touched tests run here
because the Linux gate only lints them. The guard rule `heavy-ungated` refuses the bare forms in worker sessions, though
`check.sh` run bare also gates itself. `check.sh` runs the `scripts/test-*.sh` tests only when `scripts/`, `.github/` or `.githooks/` differ from `master`, or in CI
(`docs/decisions/2026-12-26-script-tests-when-scripts-change.md`). The required gate is GitHub Actions: `.github/workflows/gate.yml` runs every test that builds on Linux (`#[cfg(windows)]` tests are only linted), on pull requests and master pushes: `checks-linux` (`scripts/check.sh --quick`, which refuses doctests), `clippy-windows-on-linux`, and `build-linux` with `test-linux`, a nextest archive in four `slice` partitions (profile `ci`, junit per partition; a pull request of docs only skips the build and the tests, `scripts/docs-only.sh`), closed by a summary job `gate` (`scripts/gate-results.sh`); a ruleset on `master` refuses a merge
until the `gate` check passes. All the tests on Windows and macOS run in `.github/workflows/full.yml`: nightly, inside a release, and by hand (`gh workflow run full.yml --ref <branch>`; do that before merging a change to behaviour that differs by system). A break the nightly finds blocks merges (`docs/operations.md`, "Master red"). A pull request whose base is not `master` fails it, so none lands on a side branch. Wait for the checks and merge with one command, `headwork wait --checks <url> --merge`, run with
`run_in_background`; on a failed check (exit 4) read `gh run view <id> --log-failed`, fix, push and run it again. A push to `master` publishes nothing; a release is made only on the user's word (`headwork release`, or the `release` tool: the desk and the console when the user asks, a worker after an `Allow` ask naming `headwork release`; never raw `gh workflow run release.yml`), which waits for the gate, runs the full Windows and macOS tests unless `full.yml` is green on that exact commit, builds and publishes
release `v<year>.<MM>.<DD>.<n>` with both binaries and `SHA256SUMS` (`.github/workflows/release.yml`, `docs/autoupdate.md`). `check.sh` reruns itself under `headwork gate run cpu` when the installed headwork knows `gate` (one of `[gates] cpu`, 3,
slots in `%LOCALAPPDATA%/heavy-slots`) and says who holds them while it waits; CI and `HEADWORK_GATE_OFF=1` run it
directly, and so does a machine whose headwork predates gates, with a note (`docs/decisions/2026-11-26-gates-in-headwork.md`). CI `check.sh` skips the comment ban, whose checker lives in the user config, so `--quick` runs it locally. The repository is public (MIT); the history before 2026-11-22 is in the private `Ivan091/headwork-archive`,
and commits use the GitHub noreply address. Use the global `contribute` skill and merge as above; this repository has no ship
script of its own yet.
