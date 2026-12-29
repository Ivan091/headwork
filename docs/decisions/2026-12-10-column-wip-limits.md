# Persistent WIP limits on the board's columns (2026-12-10)

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Counting changed on 2026-12-13: `2026-12-13-wip-counts-active-work.md` (waiting tasks, analyzers and claims no longer count in In progress; the Needs you limit is seeded).

Backlog #540, part 1: the store, the runners and the CLI. The dashboard UI is part 2.

- Any of the six columns (`analyze`, `todo`, `in_progress`, `needs_you`, `on_hold`, `paused`) can have a limit; a column holding more
  than its limit is flagged (`over`). Two limits gate the runners: `in_progress` (no new pull while the column holds at
  least its limit) and `needs_you` (no new pull while at least that many items wait on the user). The limits cover the whole
  board, not one project.
- They live in SQLite (`column_limits`, migration 0059, seeded `in_progress` = 5), because `config.toml` is hand-written and
  headwork never writes it (`2026-12-07-retire-config-sync.md`). `headwork limit [show] [--json]`, `limit set <column> <n>`
  and `limit clear <column>` change them; each change logs `column-limit-set` or `column-limit-cleared`. The column key is
  `core::wip::ColumnKey`, so an unknown key cannot be set.
- The In progress limit replaces `[items] max_running`. The `items` table is a retired key now (stripped with a warning), and
  `Store::go_running` is gone. Every In progress card counts, as `stage_of` puts it there: items the item runner started,
  manual starts, epic children and analyzers.
- Manual starts (`backlog start`, the dashboard's Start and Start now, `headwork spawn`) are never refused. At the limit
  they print a warning, carry it in the dashboard's answer as a warning, and log `wip-over` (`column`, `count`, `limit`, `via`,
  `item`).

## Counting and atomicity

The runners read the exact counts through `ops::kanban::wip`, which runs the dashboard's own `build` and `stage_of` over the
store (without spend and badges, which place no card), so the board and the runners cannot disagree; a test checks it. The
item runner reads them once per pass and again after each claim, the epic runner before each child start, the analysis runner
before each idea.

That read is not inside a claim's transaction, so each claim (`claim_item`, `claim_epic_child`, `claim_epic_child_early`,
`claim_analysis`) also checks the limit in its own immediate transaction against `column_limits::in_progress_refusal`, a
bound computed by SQL: the plain items `in_progress` whose task is not parked, interrupted, failed, dropped or closed (an
item with no task counts: it is a claim being started), plus the analysis claims no analyzer took yet. Two ticks cannot both
take the last place.

The bound is the closest atomic count, not an exact one:

- It leaves out epics under analysis (a card on the board), so up to `max_analyzers` cards more can be In progress than it
  sees. The pass-level read is exact and stops them in the usual case; only two ticks racing for the last place could pass.
- It counts an item `in_progress` with no task (the board shows it On hold) until the stale-claim reconcile settles it, so
  the bound can be stricter than the board for a few minutes; a pull waits, nothing is lost.
- The Needs you limit is read only at the pass level: a claim never adds a card to that column, so the race cannot overfill it.
- An epic's own claim by the item runner is not refused by the limit: an epic is a lane, and its children are the cards.
