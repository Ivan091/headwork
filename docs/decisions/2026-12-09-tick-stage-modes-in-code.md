# 2026-12-09: tick stage modes in code, and a report from the merged pull request

Backlog #522 (merged tasks stayed open). The user's choices of 2026-12-08.

- The tick's acting stages get a mode fixed in code, like `RuleId::mode` (`docs/decisions/2026-12-04-guard-rule-modes-in-code.md`):
  `TickStage::acts(enforce)` in `crates/core/src/watch.rs`. `MergedGrace` (the checked close of a merged, clean, idle task past its
  grace) and `ClosingSession` (`close_one` ending a closing task's own session and processes) always act. Reaping strays, runaway
  kills, nudges and the closing of dropped tasks stay behind `[hooks] enforce`, which is off on this machine.
- Reason: both stages are the same checked close `done` makes and touch only the task's own session and worktree. With `enforce` off
  four clean merged tasks sat on `merged-grace` shadow findings for a day.
- A grace close that is refused only for `ReportMissing` first stores the merged pull request's URL, title, body and commit
  messages (`GitHost::pr_text_by_url`) as the ticket's `report` output, actor `tick`, then closes. A task linked to no single item, a
  pull request the host cannot read or one not recorded as merged leaves the task open with a `tick-error`
  (`merged-grace-report:<task>`).
- `merged-idle` says "shadow: the tick's merged-grace close is off" when the guard passes and the stage does not act.
- `stop-wait-unwatched` asks the git host (`GitProbe::pr_merged`) about the first unwatched open pull request and skips one that
  merged. The log-mode rule `stop-merged-not-done` tells a worker whose pull request merged and whose task has no running job, live
  part, wait, review or ask to call `done`. It comes after `stop-unfinished`, which stays enforced.
