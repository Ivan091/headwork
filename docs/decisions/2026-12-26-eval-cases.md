# 2026-12-26: the eight fixed eval cases

Item #905, the last child of the evaluation suite (#899) before the live tier. Use: `docs/operations.md`, "Eval runner".

## Choices

- **A failed script step marks the run** (exit 70). The tick resumes a session that ended, and the resumed one could make the
  case pass, hiding that the mechanism never happened.
- **The epic is the user's own.** `backlog start` refuses an agent's epic that was never analyzed, and an eval home runs no
  analyzer. The user's own epic starts as it is, and the runner treats its children no differently.
- **The review comment is the runner's** (`[[comment]]`), since a worker may not post one (`pr-comment-raw`). It waits for
  every pane to show the input line: posted earlier, the `Stop` hook could deliver it and nothing would be typed.
- **The fake claude draws the input line** while it waits, as Claude Code does, so the tick types to it. `wait` has
  `contains` and `ask` has `save`, so a case can require that headwork delivered the comment and that the answer was used.
- **Scripts wait for each other through git and `gh`** in `overlap`, so the second item conflicts on every run.
- **A dependent child rebases before it looks for its predecessor's work**, as the worker rules say: the built-in worktree
  starts at the main checkout's `HEAD`, which nothing pulls.
- **No quiet or lost-session timer is shortened.** The quiet timers are constants (`crates/core/src/quiet.rs`) with no config
  key, and no case reaches them. The settle time of a lost session stays 60 s (`needs_you::SETTLE_S`), a constant too, so
  `crash` takes over a minute.
- **`recap` and `report` are required only on items that had a task** (an epic has none); when no item had one, both fail.
- **Every case's sheet marks an unlisted ask unexpected**, with a last entry for `""`. Without it headwork's own ask to
  reopen a lost task is answered with the recommended option, and `crash` passes with the automatic resume broken.
- **`crash` checks the handoff.** A lost session is not continued: a new session is started and its first prompt names a
  file with the dead session's recap, which the second session reads (`seed/handoff.sh`).
- **Each case test has its own checkout**, so their homes and results folders never meet.
- **A close the tick overtakes is checked again** (`ops/close.rs`). The cases showed `done` refused with "`merged` does
  not apply to a task in state `merged`" when the tick saw the merge while `done` was still asking the git host.
- **A hook that hits headwork's time limit does not fail a step.** Cases run in parallel, and `session-end` during `done`
  once took over 4 s (`overlap`, run 3 of a repeat loop). Claude Code carries on after such an exit, so the fake does too;
  over an eval home a late `pre-tool-use` blocks the call instead (exit 2), so the fake asks again, three times in all.
  Any other hook failure still ends the run.
- **An eval home's tick reads no disk, as a sandbox's does not.** The gate keeps `target/tmp` on a tmpfs with less free than
  `disk_stop_gb`, so the tick paused the queue and `epic`, the one case whose tasks start from it, never began its children
  on Linux. The threshold is a constant, so no config could move it.
