# The test suite's spawn budget and temp folders (2026-12-09)

Backlog epic #503, child 1. Microsoft Defender spends CPU on every short-lived process and on files in `%TEMP%`;
`S:\Code` is excluded from its scans and `%TEMP%` is not.

- Counter: every external command the crates start goes through `headwork_adapters::spawn::Logged`
  (`output_logged`, `status_logged`, `spawn_logged`). With `HEADWORK_SPAWN_LOG=<file>` set it appends one line per spawn:
  the program's name and its first argument. The shared test git helper logs the same way. Count with
  `sort <file> | uniq -c | sort -rn`; per binary, run `HEADWORK_SPAWN_LOG=<file> cargo test -p <crate> --test <binary>`.
- Temp files: tests write nothing under `%TEMP%`. `scripts/check.sh` exports `TMP`, `TEMP` and `TMPDIR` as
  `<checkout>/target/tmp` before cargo runs, `.config/nextest.toml` sets the same for nextest (`relative-to = "target"`),
  and the integration tests take their folders from `tests/common` (`tempfile::Builder::tempdir_in(CARGO_TARGET_TMPDIR)`).
  Checked: the whole suite run with `TMP`, `TEMP` and `TMPDIR` pointing at an empty folder outside the checkout left it empty.
- Git: the 16 per-file `git()` helpers and the `git init` plus empty commit in every world are one `common::git` and a
  template repository copied per test (`target/tmp/repo-template-<kind>-v1`, built once under a rename so parallel test
  processes share it; the variant with an origin copies a bare repository too and rewrites the copy's `origin` URL).
  `git init --template=` leaves out the sample hooks, so a test that needs a hook folder makes it.
- Two spawns also went from the code, not only the tests: `default_shell` asked `git --exec-path` on every call (once per
  process now), and a builtin worktree add tried `-b` first and checked whether the branch exists only after git refused
  (one `rev-parse` less per task). Deleting an empty branch prunes only when `branch -D` fails, and one `Worktrees` reads
  `core.sshCommand` once instead of before every fetch and push.

## Spawns per test binary, before and after

Before is the counter alone, no other change. A binary missing from the table starts no process. `git` counts the lines
that start with `git`; the rest are `ps`, `tasklist`, `taskkill`, `bash` and the headwork binary itself.

| binary | spawns before | spawns after | git before | git after | git change |
|---|---|---|---|---|---|
| branch_diff (adapters) | 114 | 98 | 114 | 98 | -14% |
| lib (adapters) | 29 | 29 | 27 | 27 | 0% |
| proc (adapters) | 13 | 13 | 0 | 0 | - |
| runtime_and_worktrees (adapters) | 83 | 75 | 79 | 71 | -10% |
| sync_branch (adapters) | 238 | 224 | 238 | 224 | -5% |
| zellij (adapters) | 24 | 1 | 24 | 1 | -95% |
| analysis_runner (headwork) | 129 | 16 | 129 | 16 | -87% |
| backlog (headwork) | 183 | 161 | 36 | 14 | -61% |
| backlog_mcp (headwork) | 10 | 0 | 10 | 0 | -100% |
| clean (headwork) | 249 | 181 | 238 | 170 | -28% |
| cli (headwork) | 77 | 77 | 62 | 62 | 0% |
| close_import (headwork) | 915 | 621 | 843 | 549 | -34% |
| dash_write (headwork) | 490 | 195 | 458 | 163 | -64% |
| doctor (headwork) | 992 | 951 | 992 | 951 | -4% |
| epic (headwork) | 469 | 150 | 468 | 149 | -68% |
| epic_runner (headwork) | 1366 | 662 | 1361 | 657 | -51% |
| gate (headwork) | 41 | 41 | 26 | 26 | 0% |
| hooks (headwork) | 2252 | 992 | 2227 | 967 | -56% |
| item_allow_ask (headwork) | 45 | 20 | 27 | 2 | -92% |
| item_defaults (headwork) | 18 | 5 | 15 | 2 | -86% |
| item_runner (headwork) | 194 | 28 | 193 | 27 | -86% |
| lib (headwork) | 4 | 4 | 1 | 1 | 0% |
| mcp_probe (headwork) | 5 | 5 | 0 | 0 | - |
| migrate (headwork) | 1209 | 1209 | 1156 | 1156 | 0% |
| ops (headwork) | 276 | 70 | 274 | 68 | -75% |
| park_resume (headwork) | 671 | 269 | 612 | 213 | -65% |
| relay (headwork) | 2 | 2 | 0 | 0 | - |
| relay_serve (headwork) | 1 | 1 | 0 | 0 | - |
| sandbox (headwork) | 74 | 74 | 33 | 33 | 0% |
| tick (headwork) | 3995 | 2675 | 3891 | 2571 | -33% |
| update (headwork) | 49 | 49 | 49 | 49 | 0% |

The six binaries the brief names, git spawns: hooks 2227 to 967 (-56%), epic 468 to 149 (-68%), epic_runner 1361 to 657
(-51%), dash_write 458 to 163 (-64%), park_resume 612 to 213 (-65%), close_import 843 to 549 (-35%).

close_import is not halved. Its tests close real worktrees, so what is left is the close itself: the recap runs
`rev-parse --abbrev-ref HEAD`, `log -1` and `status --short`, the removal `worktree prune`, `worktree list`,
`worktree remove`, the branch cleanup `rev-parse --verify`, `merge-base --is-ancestor`, `worktree prune` and `branch -D`,
and the hook probe another `rev-parse --abbrev-ref HEAD`: eleven git processes per closed task that no test helper can
remove. Halving needs the close path itself to spawn less (read `HEAD` and the branch ref from the files, one `status` for
the recap); that is production code and belongs to the next child.

## One tick

`headwork tick` against the sandbox home (`headwork dev init`, fake hosts): 3 spawns, all `git -C`. One real tick on this
machine, run once with the counter build before any other change: 233 spawns: 49 `node wmux.js`, 36 `gh pr`, 32 `git show`,
32 `git cat-file`, 29 `git -C`, 15 `git rev-parse`, 12 `git symbolic-ref`, 6 `git fetch`. The real tick's count depends on
the live sessions and pull requests, so a second run is not comparable: the one after the changes spawned 1 process (`git --exec-path`) and
reported nothing to do. It was not repeated, since `headwork tick` is the user's to run.

## Child 2: fewer processes in the tick and the hooks (2026-12-09)

Backlog epic #503, child 2. What changed in production code, and the spawns per test binary after it (same counter, `cargo
test -p headwork --test <binary>`):

| binary | spawns before child 2 | after | git before | git after |
|---|---|---|---|---|
| migrate | 1209 | 255 | 1156 | 197 |
| tick | 2675 | 1036 | 2571 | 975 |
| hooks | 992 | 911 | 967 | 887 |
| park_resume | 269 | 183 | 213 | 176 |

- Migrations stage: `has_origin` and `default_ref` read `.git/config`, `refs/remotes/origin/HEAD` and `packed-refs`
  (`headwork_adapters::gitfiles`); the default ref is resolved once per repository. The fetch stays on every tick. The notes
  of a repository come from one `git cat-file --batch` (the tree, each blob, and `HEAD:<path>` for each note) instead of
  `ls-tree`, `show` and `cat-file -e` per note. The last read is kept in `<home>/migrations-cache.json` (no store
  migration) with the default ref's sha and `HEAD`'s sha; when both are unchanged and every note read, `read_source` does
  not run git at all. `HEAD`'s sha is part of the key because each note's `in_head` depends on it.
- Branch reads: `rev-parse --abbrev-ref HEAD` (hook probe, recap, `NoteRepo::branch`), `branch --show-current`
  (`current_branch`), `symbolic-ref HEAD` (`fetch_upstream`) and `remote -v` (hook probe) read `HEAD` and `config`, following
  the `.git` file and `commondir` of a linked worktree. They fall back to the git call for `GIT_DIR`, reftable, an unborn
  branch, a config with `include` sections, or any file that cannot be read.
- wmux: read-only answers (`agent list`, `list-workspaces`, `list-panes`) are reused for 10 s inside one `Wmux`, and every
  mutating command forgets them, so the tick asks `agent list` once. `spawn` reads the list fresh. `rename-surface` is skipped
  when the title equals the one headwork last gave the surface (`<home>/titles.json`); a title the user changed by hand is
  no longer re-asserted by the tick, only by `headwork retitle`. `wmux ping` stays: its tests pin its answer.
- Pull requests (superseded by `2026-12-19-targeted-pull-request-snapshot.md`): the tick's `Gh::snapshotting()` answers `pr_for_branch` and `pr_by_url` from one `gh pr list --state all
  --limit 100` per github.com repository. A branch the list does not show is `Ok(None)` when the list was complete (fewer
  than 100) and a `gh pr view` otherwise; a URL not in the list, and any other host, is a `gh pr view`.
- Processes: Windows `is_alive`, `pids_named`, `kill_tree` and `kill_one` use `sysinfo` (`TerminateProcess`), so `tasklist`
  and `taskkill` are no longer started. `snapshot` runs Git Bash's `ps -el` only when a Git for Windows program whose parent
  is gone is running.
- Hooks: a Bash command asks git for the branch and remotes only when `git` is a word of its own in it, and `gh` for the
  merge facts only when `gh` is (`names_program`), not when `github`, `digit` or `high` appear.

One real tick was not run for these numbers: `headwork tick` is the user's to run, and the number of spawns of one depends on
the live sessions and pull requests. `HEADWORK_SPAWN_LOG=<file> headwork tick` then `sort <file> | uniq -c | sort -rn` gives it.

## Zero real terminal hosts and zero `claude` launches (2026-12-10)

Backlog #570. `the_cli_accepts_merge_auto_for_an_item_with_commands` ran `headwork spawn` over a temporary home whose config
said `host = "wmux"`, so every `cargo test` opened a real pane with a Sonnet session and its reviewer. Many test configs
write `host = "wmux"` (the config parser needs a host), so the guard is in the binary: `ops::host_for` returns the fake host
for a home inside a `target/tmp` folder (`Home::is_test_scratch`), where every test home lives, as it does for a sandbox
home, unless the config names a `host_bin` (the tests that point it at a missing binary want the real adapter's failure).

The spawn budget for the `claude` launch and for `wmux` is zero: a test binary's spawn log has no `claude` and no `node`
(wmux) line. `doctor` still builds the configured host (`configured_host`) because its tests exercise a missing host binary.

## The tick's `pr_comments` stage, per full pass (2026-12-11)

Not a test count: the spawns of the running tick. Before, three `gh api graphql` calls for each of the ~423 pull requests in
the window, about 1,270 spawns a pass. After (`2026-12-11-pr-comments-batched.md`): one listing page per repository per 100
pull requests back to the oldest stamp (about 5-6 for the three repositories), plus one batched read per 20 pull requests that
changed or belong to a live task (usually one or two), plus the paged read of any pull request with more than a page of
comments. `crates/headwork/tests/pr_comments_batched.rs` pins it on `FakeGit`: a window of 400 across three repositories costs
3 listings and 1 batched read with two changed, and 3 listings with none.

## The tick's Zellij reads, per full pass (2026-12-21)

Not a test count. Before, 37 Zellij spawns a pass (`list-sessions` 9, `list-panes` 28). After (`2026-12-21-tick-host-snapshot.md`):
one `list-sessions` and one `list-panes` per live session, read lazily and dropped by any command that changes panes or
sessions, so about 1 + N for N live sessions. `crates/adapters/tests/zellij/snapshot.rs` pins the command counts on the
recording runner, and `a_full_pass_reads_the_host_listings_once_between_pane_changing_calls` (`tests/tick.rs`) the tick.
