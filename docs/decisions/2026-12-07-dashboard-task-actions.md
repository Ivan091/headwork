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
  (`mcp::detached_command`, surface variables removed), through a `Detach` seam that tests replace. A park waits up to its
  deadline (300 s), and no write may hold the lock that long. The route refuses a park unless the machine is `normal`
  and a resume while it is `parking`, before anything starts; the op checks again.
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
  run and left alone: the button runs the same rules.
- **Drop keeps the old route.** `POST /api/tasks/<id>/cancel` (the board's Cancel task) stays as it was;
  `/api/tasks/<id>/drop` takes the user's `reason` as the drop's words and answers the parts the drop took along, so the
  page's confirm can list them.
- **The worker guard covers the new routes** (`worker-dash-write`): `/api/tasks/<id>/{cancel,close,drop}`,
  `/api/asks/<id>/answer` and the five machine routes; the item actions `groom`, `drop-cancelled-deps`, `read` and
  `unread`, which it had missed, are covered too.
