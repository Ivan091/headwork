# The analysis runner: analyze new ideas by default, one at a time (2026-12-08)

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Backlog #513, child of epic #521, from the #509 exploration (finding 3; the user's answers 1 and 2: "by default it starts
analysis now, then asks what to do with it"). It builds on the stored go and the item runner of #516 and adds no time
window. `docs/backlog.md`, section 17a, is the reference.

- **Where.** `ops::analysis_runner::run`, last in `spawn::pump`, after the item runner and the epic runner, so approved work takes
  the free sessions first. It calls the same `backlog::analyze` the user's `backlog analyze` does, as headwork.
- **Guard.** The status guard's `analyze` row now lets headwork move an item only from `backlog` and only when it was never
  analyzed, so the once-only rule holds in core too. A re-analysis stays the user's and the orchestrator's. The
  orchestrator rule says headwork analyzes new ideas, so the orchestrator does not duplicate it.
- **The cap.** `[dispatch] max_analyzers`, default 1, 0 turns the runner off. It supersedes the idea flow's Q5 ("no limit on
  analyzers, no config key", `docs/backlog.md`, section 15). It counts every live analyzer, whoever
  started it, so the user's own analysis holds the slot too. `[watch] many_sessions` minus the live sessions bounds a
  pass, and the runner runs in `normal` mode only.
- **Parked ideas never loop: recorded, not moved to Paused.** The brief left two options: record a grill Park, or move the
  item to Paused. Neither needs a new column. An idea is a candidate only if no task was ever linked to it and no
  analysis of it was ever logged, and both facts are already in the event log. A grill Park logs the analysis block before
  the item moves back to `backlog`, so the runner never takes the item again. Moving it to Paused instead would change
  what Park means on the board and in every other flow, and the item would need an Unpause to be analyzed by hand again.
  The same rule covers an analyzer that ended without a pick, a Start now and any task that ran: at most one automatic
  analysis per item, ever. Only the user's `backlog analyze` brings an item back.
- **Concurrency.** Each start is a claim first: one immediate transaction counts the analyzers that hold a slot,
  counting fresh claims too, and logs `analysis-claimed`. So a tick and a dashboard pump that run at once never start
  two analyzers past the cap. A claim no analyzer took holds the slot for 10 minutes.
- **A failed start holds up nothing.** It logs `analysis-start-failed`, which frees the slot at once and keeps only that
  idea out for an hour, and the pass goes on with the next idea, as the item runner moves on past a failed item. A broken
  setup therefore costs one failed spawn per idea per hour and starts nothing. The error is logged once
  (`analysis-runner-error`), and `analysis-runner-ok` follows only a pass that tried every idea with none waiting out a
  failure, so the log does not swing between error and ok.
- **Not done here.** The board's Analyze column (#514). A daily cap on automatic starts (`max_auto_starts_per_day`, an
  option in the report) was not built: one analyzer at a time and the never-again rule already bound the cost, and
  `headwork usage --by role` shows it.
- **Tests that run a pump** but do not test analysis turn the runner off in their world helper
  (`config.dispatch.max_analyzers = 0`): `item_runner`, `epic_runner` and `tick`.
