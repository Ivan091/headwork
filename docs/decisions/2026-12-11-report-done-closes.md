# 2026-12-11: a `report` of `done` closes the task

Backlog epic #601, part 2. A worker that sent `report` status `done` and never called `done` left its task Working for good:
`turn.reported` silenced `stop-unfinished` and `stop-merged-not-done`, and the tick closed only `Merged` tasks. The user chose both
measures below.

- **At the stop.** `TurnSoFar.reported_done` (the `status = 'done'` part of `turn_so_far`) feeds `StopFacts.reported_done`.
  `closes_on_stop` holds for a worker whose task is Working with no ask, job, part, background work or wait, not `keep`, under
  `MAX_BLOCKS`, whose stop `check_stop` would allow. The hook then runs `begin_own_close` (the checked close of `done`, through
  `HookEnv.prs`, the git host). A refusal is passed back as `StopFacts.close_refusal` and `check_stop` denies with the new `Enforce`
  rule `stop-reported-done`; the worker is told to call `done`. The existing `MAX_BLOCKS` escape still ends the loop. A sandbox home
  never closes. The done check's planned-review start is not repeated: `done` stays the way to get it.
- **In the tick.** Stage `reported_done`, after `merged_grace`: a Working, non-`keep` task whose newest `report` is `done` with no
  prompt since (`done_report_age_s`), no open recorded pull request and no open review, and whose session was quiet with no tool in
  flight for `[watch] merged_grace_min` (`merged_grace_over`), is closed through `begin_own_close` (finding `reported-done`); the
  `closing` stage then ends its session. A refusal stands as `reported-idle:<task>` with the reason, listed at once in the digest
  like `merged-idle`. `TickStage::ReportedDone` acts without `hooks.enforce`, as `MergedGrace` does.
- A new report or prompt after the `done` report takes the task out of both paths.
