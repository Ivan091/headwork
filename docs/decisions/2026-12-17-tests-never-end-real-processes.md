# 2026-12-17: tests never end real processes or close real host sessions

Backlog #816. Extends `2026-12-09-spawn-budget.md` (#570, tests opening real wmux panes): the same class of fault, a test
reaching the machine it runs on.

## What happened

On 2026-12-17 at 03:15:44 UTC the Zellij session `headwork` ended while #814's `cargo test -p headwork --no-fail-fast` had
`park_resume` in flight. The launchers of four workers exited with code 1 about 112 ms apart, and Zellij then failed to
kill their panes' processes with "Access is denied", which on Windows means they were already gone; the session ended with
its last tab. No new Zellij server started and headwork logged nothing but the four exits. The likeliest mechanism: a test
store held a real pid, and park, close, the exit ladder or restart ended its tree through the real process table, which a
test's scratch home gets (only a sandbox home gets the no-op table), while a `RecordedPid` without identity counts as alive
for any older process.

## Choices

- **Under test is read from the process table.** A process is under test when an ancestor is `cargo test` (or `cargo t`),
  `cargo nextest` or `cargo-nextest`, found by walking parent links whose start times fall in order (a parent that started
  after its child holds a reused pid and ends the walk). `HEADWORK_TEST_TMP` is not used: `.cargo/config.toml` sets it for
  `cargo run` too, and `cargo run -p headwork -- close` must stay real. The command line is read only for the asking
  process's own ancestors, and the table only on a destructive call or a detached start, never per tick.
- **The kill guard sits at `proc`'s choke point.** `kill_tree`, `kill_one` and `end_recorded_tree` are the only paths
  that signal a pid headwork did not just spawn (jobs, reap, restart, session_procs, timed runs and worktree commands all
  go through them; `Child::kill` on an own child handle needs no guard). Under test they refuse an ancestor of the asking
  process and any target whose ancestry reaches neither the runner nor a recorded detached start. A refusal is
  `ProcError::Refused`, an error, never a silent success.
- **Detached starts are recorded.** A test that starts a job through the `headwork` binary ends a program whose parent has
  already exited, so its ancestry no longer reaches the runner. `proc::spawn_detached` appends `<pid> <start>` to
  `target/tmp/test-spawned.log` when it runs under test, and a target that descends from such a record (pid and start
  time both match) is allowed.
- **Host verbs are guarded in the CLIs, not the hosts.** `zellij::Cli` refuses `kill-session`, `delete-session`,
  `kill-all-sessions`, `delete-all-sessions`, `attach`, `quit`, `run` and every `action` but the reading ones
  (`list-*`, `dump-*`, `query-*`), so typing `/exit` with `write-chars` counts too, on any session not named `hw-test-*`
  (the touch test's session is now `hw-test-touch-<pid>`). wmux and cmux name nothing a test could own, so under test
  their CLIs refuse every close and send verb. Hosts built on a recording runner are untouched.
- **A descendant of a detached start is under test too**, though its link to the runner is gone, so a test's orphaned
  `headwork` cannot end a live worker either.
- **The scan is gated by `HEADWORK_TEST_TMP`.** The variable never decides that a process runs under test, but while it
  is unset (an installed headwork) nothing is scanned; cargo sets it for tests and `.config/nextest.toml` for nextest.
- **Every refusal is one log line** in `target/tmp/refused-kills.log`: time, test binary and its arguments (nextest names
  the test there), thread (a `cargo test` thread is named after its test), program and pid, `HEADWORK_HOME`, the target,
  the reason and the caller (`#[track_caller]`). `scripts/check.sh` clears it (and the spawn record) before the tests and
  fails when it is not empty after them.
- **`close_workspace` never ends a shared session.** With `zellij_sessions = "project"` a bare workspace id naming a
  configured project's session or `headwork-control` closes nothing; a note and the event `host-shared-session-kept` say
  why. Only a session named after the task itself (the fallback when its tab could not be made) is killed and deleted.
  A bare session that lists more than one tab is kept as well, whatever the config says. `place::release` then closes the
  task's own surface. `project_tab`'s cleanup after a failed `rename-tab` closes the tab it made, not the session. With
  one session per workspace the session is the workspace and still closes.

## The guarded runs

No test tripped the guard. Three guarded runs on this machine, each with the live `headwork` Zellij session up:

- `scripts/check.sh` on master plus the guards: about 46 test binaries, then it stopped at `tick`'s timing test
  `a_transient_removal_failure_backs_off_without_asking` (over 60 s under three parallel gates); no refusal.
- `cargo test --workspace --no-fail-fast` with `check.sh`'s environment on master plus the guards and the review fixes:
  all 110 binaries passed, `refused-kills.log` empty.
- The same on #814's tree as it stood at the incident (38a8a3e0 plus its uncommitted changes, in a scratch worktree) with
  the guards added: 107 binaries, `park_resume` 61 of 61 passed, one unrelated store timing failure
  (`concurrent_writers_wait_for_each_other_instead_of_failing`), `refused-kills.log` empty.

The kill was not reproduced; the guards now make any test that tries it fail loudly and name itself in the log.

Follow-up: `2026-12-19-host-close-log.md` (#876) logs every close sent to the host, keeps these logs between runs and closes the orphan gap.
