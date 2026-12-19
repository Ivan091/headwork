# 2026-12-07: Task and machine actions in the dashboard

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Backlog #374 (epic #223, child C4; plan `S:/Code/notes/ideas/223-vision-user-2026-11.md`, rows 6 to 8). The operations
only the orchestrator ran (answer a tick ask, close, force-close, drop, `clean`, `reap`, `park`, `resume`, the night
switch) are dashboard routes now (`docs/history/dashboard.md`, section 8c). Choices the brief left open:

- **One module beside the backlog writes.** The routes live in `ops/dash_actions.rs` and reach `dash_write` as one
  `WritePath::Action` and `WriteAction::Action` variant each, so admission, the write lock, the `dash-write` event and the
  fail-safe status mapping are the ones of section 8a, unchanged. The event names a dry run (`clean-dry-run`,
  `reap-dry-run`) and a force (`force-close`) apart from the real thing and carries the task id for close and drop.
- **Refusals became typed.** `answer`, `close`, `close_forced` and `night::set` raised their refusals with `bail!`, which
  section 8a's mapping answers 500 (an error of no known type is a fault). They now raise `Refusal` (guard, not found,
  wrong state, bad input), answered 409; the CLI and the MCP tools print the same text as before.
- **`dry_run` is required** in the `clean` and `reap` bodies, so a bare `{}` or a page bug never applies them; the page
  posts the dry run, lists what it would change in a confirm, and posts the apply only on the user's OK.
- **Park and resume start detached**, the same `headwork park|resume --home <home>` the orchestrator's tools start
  (`ops/detached.rs`, one `detached` event for both callers, surface variables removed, output appended to
  `<home>/park.log` or `resume.log`), through a `Detach` seam that tests replace. A park waits up to its deadline (300 s),
  and no write may hold the lock that long. Liveness is the lock plus a 30 s start marker: the one live `headwork park`
  process holds an OS file lock `<home>/park.lock` from before it begins or joins a park until after its last step (the
  system frees it when the process dies), and `<home>/park.starting` covers the gap before it takes the lock. A park
  process that cannot get the lock within a few seconds refuses with "a park is already running", and the dashboard shows
  a park as `stalled` only when the machine is `parking` with the lock free and no young marker. The dashboard does not
  begin the park: from `normal` it only starts the process, which begins the park itself (the store's compare-and-set), as
  `headwork park` by hand does. So a process that dies at startup leaves `normal` and nothing needs taking back. This
  replaced a dashboard-side `begin_park` and `abort_park`, which could take back a park another process had carried on and
  could leave the machine stuck in `parking`. A second Park while the lock is held or the marker is young is 409; from a
  stalled `parking` the route moves the deadline and starts a process that carries the park on, and two such processes
  race for the lock, the second refusing. An event that cannot be logged after the process started is a warning beside
  the 200. This is stricter than the op, which carries on any `parking` park whose lock it gets; the mode rules both
  share (`park_refusal`, `resume_refusal` in `core`) are one table.
- **A start grace for a detached park.** Between the start and the new process taking `park.lock` the lock is free, so a
  second click or tool call would start a second process. The starter (`detached::start`, for the
  dashboard and the orchestrator's `park` tool) writes `<home>/park.starting` first, and for 30 s (`PARK_START_GRACE`) a free
  lock still counts as a park starting (dashboard 409 "a park is running or starting"); the marker is removed when the process
  fails to start. A marker with a grace, not the dashboard holding the lock, since a lock cannot pass to another process. The
  `park` tool refuses before it starts anything when the machine is `parked` or `resuming`, or a park runs or is starting
  (`park_admissible`), and answers `{started, pid, log, read, warning?}`.
- **Park and resume need no orchestrator.** Both already skipped it when none lives (`begin_orchestrator` finds no live or
  unmanaged session; `orchestrator_to_resume` answers none). What was missing was hearing about it: a finished park now
  notifies (`park::parked_notice`: sessions parked, safe to restart or not), resume already notified with its summary
  path, and `GET /api/machine` shows the newest park and the text of its resume summary (only a `.md` file directly in the
  home's `recaps` folder, by the store's path, cut at 256 KiB).
- **The tick's reap went to #481.** The brief's tick `reap` was split out into its own child (#481), which merged a
  shadow-first `reap` stage (`docs/decisions/2026-12-07-reap-as-tick-stage.md`) while this change was in review; this
  change keeps only the dashboard's Reap button over the same op, and dropped its own stage on the rebase.
- **A dry run's failure is a warning.** A `clean` dry run over a project that cannot be read answers 200 with a warning,
  so the page can still list and confirm; only a real run's failure is 500, its body keeping the report the page shows.
- **One drop op.** `close::drop_and_close` serves Cancel task, the drop route and the orchestrator's `drop`. A task already
  dropped is only closed, so a retry after a failed close writes no second `drop-reason`.
- **Drop keeps the old route.** `POST /api/tasks/<id>/cancel` (the board's Cancel task) stays the page's button; its
  confirm lists the parts from the board's `parts` and `asking_parts`, since a confirm runs before any reply.
  `/api/tasks/<id>/drop` is the same op with the caller's `reason` recorded as the drop's words (the brief names drop as an
  action of its own, and the orchestrator's `drop` tool takes words); it answers the parts the drop took along so a caller
  can tell what changed. Both, and the orchestrator's `drop`, run one op, `close::drop_and_close`.
- **Routes added on the rebase onto master.** Master's new write routes (groom, night, order, start-now, edit, depend,
  undepend, block) are in the worker guard and in `WritePath` and `ItemVerb`. Exhaustiveness tests hold the lists
  together: the route's `route_samples` must equal the guard's `write_route_samples`.
- **The worker guard covers the new routes** (`worker-dash-write`): `/api/tasks/<id>/{cancel,close,drop}`,
  `/api/asks/<id>/answer` and the five machine routes; the item actions `groom`, `drop-cancelled-deps`, `read` and
  `unread`, which it had missed, are covered too.
