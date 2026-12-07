# 2026-12-07: Task and machine actions in the dashboard

Backlog #374 (epic #223, child C4; plan `S:/Code/notes/ideas/223-vision-user-2026-11.md`, rows 6 to 8). The operations
only the orchestrator ran (answer a tick ask, close, force-close, drop, `clean`, `reap`, `park`, `resume`, the night
switch) are dashboard routes now (`docs/dashboard.md`, section 8c), and the tick runs `reap` itself. Choices the brief left
open:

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
  and no write may hold the lock that long. So that two clicks never start two parks, the route records the park itself
  under the write lock (`begin_park`, a compare-and-set that moves the machine only from `normal`, else a typed 409
  refusal) before it starts the process, which carries that park on (the op's branch for a park already `parking`).
  Liveness is a lock, not a clock: the one live `headwork park` process holds an OS file lock `<home>/park.lock` from
  before it begins or joins a park until after its last step (the system frees it when the process dies), so a park
  process that cannot get it within a few seconds refuses with "a park is already running", and the dashboard shows a
  park as `stalled` only when the machine is `parking` and the lock is free. A second Park while the lock is held is
  409; with it free (a process that died, or one that has not taken the lock yet) the route starts a process that
  carries the park on, and two such processes race for the lock, the second refusing. A start that fails takes the park
  back (`abort_park`), and only a failed spawn does: an event that cannot be logged after the process started is a
  warning beside the 200, never a reason to undo a park whose process runs. This is stricter than the op, which carries
  on any `parking` park whose lock it gets; the mode rules both share (`park_refusal`, `resume_refusal` in `core`) are
  one table.
- **Park and resume need no orchestrator.** Both already skipped it when none lives (`begin_orchestrator` finds no live or
  unmanaged session; `orchestrator_to_resume` answers none). What was missing was hearing about it: a finished park now
  notifies (`park::parked_notice`: sessions parked, safe to restart or not), resume already notified with its summary
  path, and `GET /api/machine` shows the newest park and the text of its resume summary (only a `.md` file directly in the
  home's `recaps` folder, by the store's path, cut at 256 KiB).
- **The tick reaps whatever `[hooks] enforce` says.** Ending processes is enforcement elsewhere in the tick, but `reap`'s
  own rules (`core::reap`) are the proof of safety the brief asks for: only processes of ended sessions' trees and
  orphaned `tail`/`bash` idle past 10 minutes, never `claude`, headwork, me-studio, a registered job or what they started,
  each killed only while it is still the process the snapshot saw. The orchestrator ran the same op on request without
  enforcement, and this machine runs with `enforce = false`, so gating it would leave the stage dead. It runs as stage
  `reap` after `closing`, is left out over a sandbox home and while the machine is not `normal`, and runs through a
  `Reaper` seam (`SystemReaper` in production, `NoReaper` in tests and over a sandbox), so a test never ends a process of
  the machine it runs on. The op logs each end as `reaped`; a tick that ended or failed to end any logs `tick-reaped`.
  What the rules spare (busy shells, shells that run other programs, protected trees) is listed by the Reap button's dry
  run and left alone: the button runs the same rules. A process whose end fails is held back by pid and start time on the
  next ticks (the `held` list of the newest `tick-reaped`), so a process the tick cannot end is not tried and logged every
  run; a new failure notifies once.
- **A dry run's failure is a warning.** A `clean` dry run over a project that cannot be read answers 200 with a warning,
  so the page can still list and confirm; only a real run's failure is 500, its body keeping the report the page shows.
- **One drop op.** `close::drop_and_close` serves Cancel task, the drop route and the orchestrator's `drop`. A task already
  dropped is only closed, so a retry after a failed close writes no second `drop-reason`.
- **Drop keeps the old route.** `POST /api/tasks/<id>/cancel` (the board's Cancel task) stays the page's button; its
  confirm lists the parts from the board's `parts` and `asking_parts`, since a confirm runs before any reply.
  `/api/tasks/<id>/drop` is the same op with the caller's `reason` recorded as the drop's words (the brief names drop as an
  action of its own, and the orchestrator's `drop` tool takes words); it answers the parts the drop took along so a caller
  can tell what changed. Both, and the orchestrator's `drop`, run one op, `close::drop_and_close`.
- **The worker guard covers the new routes** (`worker-dash-write`): `/api/tasks/<id>/{cancel,close,drop}`,
  `/api/asks/<id>/answer` and the five machine routes; the item actions `groom`, `drop-cancelled-deps`, `read` and
  `unread`, which it had missed, are covered too.
