# 2026-12-26: one task per item, and starts that survive a busy machine

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Backlog #1036. The log had three items with two tasks at once (#663, #743, #1035): a start by hand and the analysis runner linked the
item to its task only after the launch, so both passed the check. On 2026-12-26, with the processor at 100 %, starts
also failed for good though nothing was wrong with them: Zellij gives up on an action after one second and carries it out later,
and headwork's 120 s ran during its own Zellij calls. In 7 of the 8 such starts in the log the session came up 5 to 133 s
later. The user accepted the four proposals of the analysis on 2026-12-26.

## Decision

- **The task and its link are one transaction**, before the worktree and the launch, for every way to start an item. The second starter
  creates nothing and hears which task works on the item. The brief is written inside the transaction, as its last step: the
  loser leaves no file, and no other process can start a task without its brief. A spawn without an item gets its own item the
  same way, so a task can no longer run unlinked, and the second attempts to link are gone. The runners keep their claims.
- **The start of the analysis runner checks `max_analyzers` again in that transaction**, so an analysis the user starts between its claim
  and its start counts. The user's own analysis is never held back by the cap.
- **A late answer is not a failure.** A question is asked again for up to 15 s; what a late command should have made is looked
  for and never asked for twice; and a late answer never leads to a session of its own (`docs/zellij.md`, "Late answers").
- **A hook asks once.** Claude Code ends a hook after 15 s and drops its answer, so the host of a hook does not wait for a late one.
- **A start gets three tries that wait 2, 4 and 8 minutes**, counted from the last sign of life: the session recorded, an answer of
  the host, or the launcher started. The workspace the host names counts as an answer too and is logged as
  `session-workspace`, since the calls before the pane alone took most of the 120 s that night. The processor's load is not looked at.

This replaces "one retry of a start" of `2026-12-25-one-way-to-open-a-task.md`, whose other rules stand: one retry of the same length
met the same busy machine and failed the same way, and the longest late start in the log (133 s) fits only a longer wait. It
also ends what `2026-11-28-epic-runner.md` and `2026-11-29-night-list.md` say about a task that
runs without its link, a half-made task and the link made later: none of them can happen now.

## What gets worse

- A start that can never work is reported after about 14 minutes instead of 4. A worktree that cannot be made still fails
  at once.
- A start by hand whose folder cannot be made leaves its item blocked `task_lost`, no longer in the backlog, because it is linked by
  then. The same holds for an idea the analysis runner starts, which was tried again an hour later before: it now waits for the
  user. So that a broken worktree command does not block every idea of a project, the runner starts no other one there for an
  hour after such a failure, or until an analyzer of the project starts.
- A follow-up item of a pull request comment whose task was lost starts again by itself only for a comment that task never had.
  Before, a follow-up that could not start was tried again on every pass.
- An unreadable session costs a pass of the tick up to 15 s, once.
