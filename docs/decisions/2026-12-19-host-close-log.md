# 2026-12-19: every close sent to the terminal host is logged, and the test guard keeps its evidence

Backlog #876. Follows `2026-12-17-tests-never-end-real-processes.md` (#816).

## What happened

On 2026-12-19 at 08:47:36 UTC the Zellij session `headwork-control` (3 desks and 1 console) ended. No log named what did it:
headwork wrote no lasting record of the `kill-session` and `delete-session` commands it sends, and the guard's
`refused-kills.log` and `test-spawned.log` were cleared by every `scripts/check.sh` run.

## Evidence and what was ruled out

- The only code that kills `headwork-control` is `end_control_sessions`, called only by `restart_control`
  (`ops/control.rs`). A bare `close_workspace` keeps a shared session. Every Zellij command goes through `zellij::Cli::run`.
- A test-started program is unlikely: a scratch home (any path under `target/tmp`) gets the fake host unless `host_bin` is
  set; detached starts in tests run the test binary itself (libtest rejects it) or a missing exe; the only real-Zellij test
  (`hw-test-touch`) was not part of that run.
- Likeliest cause left: `Ctrl+q` on the attached client. Zellij's built-in binding is `Quit`, which ends the whole session
  and is not logged. Closing the window only detaches (`on_force_close` defaults to `detach`). Not provable now: a session
  gone with no line in the new log was not closed by headwork.
- The guard's ancestry gap is real: the grandchild of a detached test program that already exited lost its link to the
  runner and was no longer under test.
- Refusals always named the same caller (`zellij.rs:394`) because `Runner::run` was not `#[track_caller]`.

## Choices

1. **Host-close log**, machine-wide, outside `HEADWORK_HOME`: `<local data dir>/headwork/host-closes.log` (`%LOCALAPPDATA%`
   on Windows, `~/Library/Application Support` on macOS, `$XDG_DATA_HOME` or `~/.local/share` elsewhere), rotated at 1 MiB to
   `host-closes.log.1`. `HEADWORK_HOST_CLOSE_LOG` overrides the path (tests, diagnosis). Written at the choke points
   `zellij::Cli::run` and `wmux::Cli::run_as`, only for the closing verbs (`headwork_core::test_guard::zellij_closes`,
   `wmux_ends`): Zellij `kill-session`, `delete-session`, `kill-all-sessions`, `delete-all-sessions`, `quit`, and `action`
   `close-tab*`, `close-pane`, `quit`; wmux `close-pane`, `close-surface`, `close-workspace`, `agent kill`. Not
   `write-chars` or `send-keys`.
   - One tab-separated line before the command: UTC time, `close`, host, command, Rust caller, `pid=`, `argv=`, `ancestry=`
     (pid:image, nearest first), `HEADWORK_HOME=`, `HEADWORK_TEST_TMP=set|unset`, `under_test=yes|no`, `refused=no|<why>`.
     A second line `outcome` keyed by pid follows (`ok` or `error: ...`).
   - A failed write goes to stderr and never fails the close.
   - A process under a test runner writes to `host-closes.log` in `target/tmp` instead, so a test run does not fill the
     machine's file; a process the guard does not see as under test (the gap, a wrong verdict) writes to the machine file.
   - The store that runs the command also records the event `host-session-closed` (`<session>: kill-session` or
     `<session>: delete-session`) from `close_workspace` and `end_control_sessions`.
2. **Real callers**: `#[track_caller]` on `zellij::Runner::run` and `attach`, `wmux::Runner::run_as` and `run`, and on the
   host operations that close or start (`close_workspace`, `close_surface`, `kill_agent`, `end_control_sessions`,
   `ensure_workspace`), so both logs name the ops line.
3. **Guard logs kept**: `scripts/check.sh` no longer deletes `refused-kills.log` and `test-spawned.log`. It trims each to
   its last 2000 lines, appends `# run <UTC> pid=<pid> <args>`, and after the tests fails only on a refusal line after its
   own header. The spawn-record parser skips lines that are not records (headers).
4. **Ancestry gap closed**: when the walk stops because the recorded parent does not run, the process counts as under test
   if that pid is in the spawn record with a start time no later than the stopped process's own (plus `START_SLACK_S`). It
   applies to `under_test` and to the target side of `judge_kill`. A chain that reaches a live non-test root (`cargo run`)
   stays real. A reused pid errs towards "under test", which only refuses.
5. **Review fixes (review 353)**:
   - The orphan rule counts a record only when it started no more than `ORPHAN_RECORD_WINDOW_S` (2 h) before the orphan, and
     `parse_spawned` reads only the records after the last `# run` header, so a pid recorded in an earlier run and reused
     since does not make a stranger "under test". A pid reused by an unrelated launcher inside one run and window cannot be
     told from the real parent (the parent is gone and its start unknown); that residual risk is accepted: the orphan has
     to start within 2 h of a recorded program of the same run, and a kill it allows still needs the target to descend from it.
   - `check.sh` finds its own header with `grep -nxF`. Two `check.sh` runs in one worktree share the logs: one can fail on
     the other's refusal and the trim can lose lines. Concurrent runs in one worktree are not supported (the cpu gate
     serialises them in practice); each worktree has its own `target/tmp`.
   - Under a test runner without `HEADWORK_TEST_TMP`, the line goes to the machine log. The event
     `host-session-closed` is recorded only when the command succeeded; `ensure_workspace`'s delete of an exited session
     records it too. One `end_session` helper sends kill and delete.
   - The doctor scan counts a bind only in `keybinds` or a `shared*` block and `clear-defaults` only on `keybinds`; what it
     cannot place it reads as still quitting. It is a text scan, not a KDL parser.
6. **Doctor**: `zellij-quit-key` warns, on a Zellij host only, when the Zellij config leaves `Ctrl q` bound to `Quit`
   (the built-in default, also with no config file), and suggests binding it to `Detach`. A warning, never an error.
