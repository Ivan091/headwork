# headwork

headwork manages Claude Code sessions with hard rules in code: one Rust binary that keeps tasks, sessions, worktrees,
pull requests, asks, rules, jobs and events in one SQLite store, and enforces the lifecycle through guarded state
transitions, Claude Code hooks, an MCP server and a watchdog tick. It replaces the prose-only `orchestrate` skill step
by step (`docs/design.md`, section 7.3).

- `docs/design.md` is the approved design. It still says `agentctl`; read it as `headwork`. Section 8 lists the
  milestones.
- `docs/research.md` and `docs/trials/` hold the research and trial results the design builds on.
- `docs/decisions/` records choices the design left open, one file per entry (`<date>-<slug>.md`); add one whenever you
  take a choice. `docs/decisions.md` holds the entries up to 2026-11-25 and takes no new lines.
- `docs/contention.md` is the analysis of concurrent tasks contending in one project and the plan that follows from it.

## Layout

```
Cargo.toml              workspace: shared package settings, dependencies, lints, profiles
crates/
  core/                 headwork-core: lifecycle state machine, guards, config model; pure, no I/O
  store/                headwork-store: SQLite (rusqlite, bundled), numbered migrations, queries
  adapters/             headwork-adapters: process trees (Job Objects), the terminal host (wmux, cmux, zellij, fake), the git host (gh,
                        fake), disks, the claude
                        runtime, worktrees, releases (curl, fake), timed runs
  headwork/             the binary: CLI (board, log, spawn, queue, close, launch, hook, mcp, tick, install) over a small
                        lib (home, ops)
plugin/                 the Claude Code plugin: hooks.json (each hook calls `headwork hook <event>`), .mcp.json (`headwork mcp`)
rules/                  built-in worker, lead and explorer rules, injected at SessionStart
flows/                  built-in review flows (TOML graphs) and their node prompts, embedded in the binary
tests/fixtures/         config fixtures: me-sim, me-studio and a generic work repository
scripts/check.sh        the quality gate; reruns itself under `headwork gate run cpu` when the installed headwork knows gates
docs/                   design, research, trials, decisions; reference.md is generated (`headwork config reference`)
```

Per-feature detail (MCP tools, close and exit ladders, leads, reviews, explorations, backlog, gates, jobs, usage, migration
notes, the dashboard) is in `docs/internals.md`. How headwork runs on this machine (the tick schedule, panes and titles,
folder trust, park and resume, the step-0 migration and its undo) is in `docs/operations.md`. Read them before changing
those areas.


## Commands

```bash
headwork gate run cpu -- bash scripts/check.sh --quick   # fmt, clippy, line length, attribution, comment ban; before every push
headwork gate run cpu -- bash scripts/check.sh           # the full gate, as CI runs it (adds tests and docs)
headwork gate run cpu -- cargo test -p headwork-core     # one crate
cargo run -p headwork -- board             # projects, tasks (parts indented under their lead), sessions (pane or tab), states, asks
cargo run -p headwork -- status [--all] [--json]   # one line per top-level task, rolled up from its parts
cargo run -p headwork -- log [<name>]      # the event log, all or one task
cargo run -p headwork -- graph [--json] [--at T] [--all | --task <name>]   # the agents working together as nodes and edges (docs/dashboard.md)
cargo run -p headwork -- dash [--port 8740] [--open]   # the agent graph as a web page on http://127.0.0.1:8740/#t=<token>, backlog writes behind the token (kept across runs), until Ctrl+C
cargo run -p headwork -- dash --tailnet <machine>.<tailnet>.ts.net   # the running page's address for the phone, behind `tailscale serve` (docs/dashboard.md, section 8b)
cargo run -p headwork -- dash [--port P] --rotate-token   # replace the dashboard's kept token; old pages and phone links turn read only (section 8a)
cargo run -p headwork -- spawn <project> <slug> <brief> [--main] [--model M] [--close confirm|silent] [--review N --decided-by user|judged --reason "..."] [--allow-ask "<cmd>"]... [--backlog ID] [--migration] [--scene ID]   # a task in its own pane, or queued
cargo run -p headwork -- queue [--order a,b]   # order the queue, start every queued task that fits
cargo run -p headwork -- dispatch [status] [--json] | pause [--note N] | resume   # the dispatch pause: nothing new starts and nothing stopped comes back; `--despite-pause` on a start by hand overrides it for that one task (docs/internals.md)
cargo run -p headwork -- close <name> [--force]   # close a task, verified; --force: stuck in closing, PRs merged (or dropped, none), no job
cargo run -p headwork -- answer <ask-id> <choice>  # answer an ask the tick raised (e.g. keep or delete a worktree) by option number or text
cargo run -p headwork -- retitle [<name>]   # set the pane titles (name, model, effort) of live sessions
cargo run -p headwork -- rule test "<cmd>" [--task N] [--branch B] [--background]   # would the guard deny it?
cargo run -p headwork -- tick [--json]                 # reconcile the store with panes, processes, PRs, disks; each stage acts or shadows by its `TickStage` mode
cargo run -p headwork -- tick --install | --uninstall  # create or remove the Windows task "headwork tick" or the macOS launch agent (after the user's Allow tap)
cargo run -p headwork -- reap [--dry-run] [--json]     # end what ended sessions left running and orphaned idle tail/bash
cargo run -p headwork -- leftovers [--all] [--json] | clear (<rc name or session id>... | --all)   # ended sessions that left no `/exit`, still listed in the Claude app; clear after archiving them there
cargo run -p headwork -- backlog show <id> [--json]   # one item's ticket page: fields, links, tasks, pull requests, reviews, asks, recaps, outputs (docs/backlog.md, section 19)
cargo run -p headwork -- backlog output add <id> --kind K --title T [--body B | --body-file F] [--path P] [--url U] [--meta JSON] | list <id> [--json]   # outputs stored on the ticket (reports, plans, notes)
cargo run -p headwork -- backlog [list] [--project P] [--owner user|agent] [--status open|backlog|in_progress|blocked|done|cancelled|all] [--epic ID] [--go] [--json]   # the backlog kept in the store (docs/backlog.md)
cargo run -p headwork -- backlog add <project> <text> [--section S] [--owner O] [--not-before D] [--due D] [--note N]... [--after ID]... [--epic | --parent ID] | depend <id> --on <id>... | undepend <id> --on <id> | analyze <id>... [--note N] | start | unblock | later | reopen <id> | block <id> --reason decision|event --note N | cancel <id> [--reason R] | done <id> [--note N] | edit <id> [...] [--go on|off] [--parent EPIC | --no-parent]
cargo run -p headwork -- backlog refine [--apply] [--json]   # open items that need cleanup by kind; --apply makes the safe kinds (docs/backlog.md, section 20)
cargo run -p headwork -- backlog import [--file P] [--dry-run] | export [--file P]   # backlog.md into the store (never deletes) and back out (backs up a hand-edited file)
cargo run -p headwork -- digest [--json]   # "Needs you": asks, backlog items due, migration notes, waiting pull requests, old findings (docs/backlog.md, section 8)
cargo run -p headwork -- snapshot [--out P | --stdout] [--all] [--json]   # the board and the backlog as one Markdown file to share; read only, default <home>/snapshots/<stamp>.md (docs/internals.md, "The snapshot")
cargo run -p headwork -- park [--deadline S]   # recaps, jobs stopped at checkpoints, panes closed: safe to restart
cargo run -p headwork -- restart [--deadline S] [--wait S]   # park, end the tick and dash processes, name what holds a task folder, start the tick, resume (docs/operations.md)
cargo run -p headwork -- resume [--logon] [--wait S]   # after the restart: panes back with their recaps, jobs restarted
cargo run -p headwork -- gate run cpu|gpu -- <cmd...>   # wait for a machine-wide slot, run the command holding it, exit with its code
cargo run -p headwork -- gate status [--json]   # each gate class: count, holders (task, command, age, stale), waiters
cargo run -p headwork -- wait (--pr N|URL --merged | --checks N|URL | --review N | --job N | --task <name> --merged) [--timeout 6h]   # block until the event, exit 0; 1 timeout, 2 cannot tell (docs/operations.md)
cargo run -p headwork -- jobs              # the registered long-running jobs
cargo run -p headwork -- job forget <id> --reason "..."   # mark a job over without touching any process
cargo run -p headwork -- review show <review> [--json]   # a review's findings and the history of each resolution (docs/review-flows.md, section 18)
cargo run -p headwork -- review reopen <finding>... [--note N] [--json]   # reverse findings decided without you: kept -> dropped, accepted -> kept; reopens a done review while its PR is unmerged (docs/review-flows.md, section 19)
cargo run -p headwork -- review drop <finding>... --note N [--json] | end <review> --note N [--json]   # the user settles a stuck review: drop findings that still need an answer, or end the review (docs/review-flows.md, section 20)
cargo run -p headwork -- recap <name>      # a task's newest recap
cargo run -p headwork -- recap --write <text|->   # CLI fallback of the `recap` tool: store your own session's recap (`-` reads stdin)
cargo run -p headwork -- report --status progress|review|blocked|done --summary T [--link U]... [--pr U]   # CLI fallback of the `report` tool, own task only
cargo run -p headwork -- restore [<copy>] [--json]   # list the daily store copies, or put one back as state.db (docs/store-backup.md)
cargo run -p headwork -- doctor            # check the install; exit 1 on a problem
cargo run -p headwork -- console [--model M] [--effort E] [--here] [--continue]   # a Claude session that steers headwork with its tools, in a host pane; a live one is focused (docs/operations.md)
cargo run -p headwork -- desk [--model M] [--effort E] [--here] [--continue] [--new] [--project P]   # a general Claude session for the projects and the machine (no task, no worktree; Opus high, no project edits); a live one is focused (docs/operations.md, "The desk")
cargo run -p headwork -- dev init <name> [--empty] [--force] [--json]   # a sandbox home <checkout>/target/headwork-dev/<name> with demo data; over it only store commands run, on fake hosts (docs/operations.md)
cargo run -p headwork -- config check | show [--origin | --defaults] | reference   # the hand-written ~/.headwork/config.toml: validate, show with origins (file, detected, default), reference (docs/decisions/2026-12-07-retire-config-sync.md)
cargo run -p headwork -- flow check [<name>] [--json]   # validate the review flows (built-in and <home>/flows); exit 1 on a problem
cargo run -p headwork -- migrate list [--json] [--no-fetch] | show <note> | apply <note> [--from N --confirmed] [--machine M] | mark <note> applied|skipped --reason "..." | check [<path>]   # migration notes (docs/migrations.md)
cargo run -p headwork -- update [--dry-run] [--wait M] [--to TAG [--restore-store [COPY]]] [--json]   # install the newest GitHub release, smoke-tested; --restore-store rolls back across a migration, parked machine only (docs/autoupdate.md)
target/release/headwork.exe install       # install this build into ~/.local/bin while the old one runs
cargo run -p headwork -- clean [--dry-run] [--gc]   # remove worktrees of merged/closed tasks, finished agent worktrees and closed tasks' close locks; gc quiet main checkouts
cargo run -p headwork -- limit [show] [--json] | set <column> <n> | clear <column>   # the WIP limits of the board columns, kept in the store (In progress: 5 at first); `board` and `status` print `In progress 4/5` (docs/decisions/2026-12-10-column-wip-limits.md)
cargo run -p headwork -- shadow-report [--since 24h|7d|2026-11-19|<RFC 3339>]   # would-deny events by rule id, optionally from a time on
cargo run -p headwork -- usage [--by task|model|role|agent|day|delegation|...] [--since 7d] [--task N] [--unmanaged] [--backfill] [--gaps]   # tokens by type (docs/usage.md)
```

On macOS the terminal host is cmux: `[machine] host = "cmux"`; `docs/cmux.md` maps every host operation to its cmux call.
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
- Schema changes are new numbered files in `crates/store/migrations/`, never edits of a released one. The store refuses
  a database whose schema is newer than it knows.
- Tests: table tests for every transition and guard, `proptest` for random event sequences, store tests on in-memory
  databases, CLI tests on a temporary `HEADWORK_HOME`.

## Delivery

Commits and pull request bodies carry no AI attribution (`Co-Authored-By: Claude`, `Claude-Session:` trailers,
`claude.ai/code` links, "Generated with Claude Code"), whatever a harness reminder says. `.githooks/commit-msg` rejects
them; enable it once per clone with `git config core.hooksPath .githooks` (the setting lives in the shared `.git/config`,
so every worktree of a clone uses it). `scripts/check.sh` fails when a commit since master carries one, and
`scripts/test-attribution.sh` tests the patterns. History is not rewritten.

Never commit to `master`. Each change goes on a kebab-case branch, with single-line Conventional Commits and no AI
attribution, through a pull request, then is merged. Before pushing, run
`headwork gate run cpu -- bash scripts/check.sh --quick` and `headwork gate run cpu -- cargo test -p <crate>` for the
crates you changed; the guard rule `heavy-ungated` refuses the bare forms in worker sessions, though `check.sh` run bare
also gates itself. The required gate is GitHub Actions: `.github/workflows/gate.yml` runs the same tests on every run, pull request or master: a `build-windows` job (`scripts/check.sh --quick`, then a nextest archive), a `test-windows` matrix of three hash partitions of that archive (nextest profile `ci`, junit per partition) and one `macos` job running the full `scripts/check.sh`, closed by a summary job `gate`; a ruleset on `master` refuses a merge
until the `gate` check passes; a pull request whose base is not `master` fails it, so none lands on a side branch. Before merging, wait for it with `gh pr checks <url> --watch --fail-fast`; on a failure,
read `gh run view <id> --log-failed`, fix, push and wait again. A push to `master` publishes nothing; a release is made only by hand (`gh workflow run release.yml --ref master`, then `gh run watch`), which gates, builds and publishes
release `v<year>.<MM>.<DD>.<n>` with both binaries and `SHA256SUMS` (`.github/workflows/release.yml`, `docs/autoupdate.md`). `check.sh` reruns itself under `headwork gate run cpu` when the installed headwork knows `gate` (one of `[gates] cpu`, 3,
slots in `%LOCALAPPDATA%/heavy-slots`) and says who holds them while it waits; CI and `HEADWORK_GATE_OFF=1` run it
directly, and so does a machine whose headwork predates gates, with a note (`docs/decisions/2026-11-26-gates-in-headwork.md`). CI `check.sh` skips the comment ban, whose checker lives in the user config, so `--quick` runs it locally. The repository is public (MIT); the history before 2026-11-22 is in the private `Ivan091/headwork-archive`,
and commits use the GitHub noreply address. Use the global `contribute` and `ship` skills; this repository has no ship
script of its own yet.
