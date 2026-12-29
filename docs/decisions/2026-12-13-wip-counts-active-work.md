# 2026-12-13: the In progress limit counts active work only

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Backlog #740. Over the last 7 days the In progress cards spent 41% of their task-time in `in_review`, 25% in `merged`, 9% in
`needs_user` and only 19% in `working`, so cards that only wait on the user filled the five places while the CPU gate sat
idle 83% of the time. The limit stays at 5 in the store, the gates stay as they are, and the limit does not grow with free
CPU slots: a task waiting on a gate keeps its place.

- **What counts.** A task whose newest session only waits holds no In progress place: a dialog ask is pending or open behind
  the session's `waiting_since` mark (`DIALOG_ASK_KINDS`), or the task is `working`, `in_review` or `merged` and its session
  carries `idle_since`. This is the `waits` predicate of `LiveTask` (`store/src/queries.rs`), shared as SQL
  (`task_waits_sql`) with `in_progress_bound`, and as `Store::waiting_task_ids` with the board (`TaskCard::waits`). The card
  stays in the In progress column with its badge; only the count changes. `board`, `status` and `limit show` print
  `In progress 3/5 · 2 waiting`.
- **Needs you.** The Needs you limit counts the Needs you column plus those waiting In progress tasks, so the runners stop
  pulling while at least 5 cards wait on the user. The migration `0066_wip_waiting.sql` seeds `needs_you` = 5 only when
  no row exists. The check stays at the pass level: a claim never adds a card to that column.
- **Analyzers.** `in_progress_bound` no longer counts items under analysis (an in-progress item whose task is its analyzer):
  the board puts them in Analyze and `[dispatch] max_analyzers` limits them. Before, the board could say 3/5 while the bound
  said 5/5 and refused every claim. It also stops counting the fresh analysis claims no analyzer took yet, because the
  board shows their items in the backlog, not In progress; `max_analyzers` still holds them. The In progress and Needs you
  limits still gate the analysis runner's pass, and the claim still refuses when the plain cards fill the limit.
- **`wip-full`.** When the item, epic or analysis runner skips a ready candidate because In progress or Needs you is at its
  limit, or a claim is refused by the bound, it logs one `wip-full` (`column`, `count`, `limit`, `runner`, `item`) for the
  stretch. The table `wip_full` holds one row per column while its stretch lasts; a runner pass that finds room (the board
  count, and for In progress the claim bound too) deletes the row, so the next full stretch logs again.
- **Consequences taken.** The migration seeds `needs_you` = 5 on every store without the row, including one where the user
  cleared it before; `headwork limit clear needs_you` removes it again, and a stalled pull shows as `wip-full`. A card that
  wakes up again counts in In progress again, so the column can read over its limit (`10/5`) after several waiters resume;
  nothing is stopped, the runners just pull no more until it falls. The Needs you count adds the waiting tasks to the
  column's own cards, so five waiters stop the runners even with few blocked items. `limit show --json` carries `waiting` for
  In progress, and a column's `counted` is the figure its limit is checked against, beside its card `count`.
