# 2026-12-08: a stored go and an all-day item runner replace the night list

Backlog #516, child of epic #508 ("remove the night list entirely"); it replaces #482. Exploration #509
(`~/.headwork/reports/headwork-explore-auto-start-epics-and-items.md`, finding 4 and proposal P2).

- **The go is one stored fact with no time window**: `backlog_items.go_at`, the time the user said go, none without it
  (migration 0052). It replaces `night_ok`; the migration gives every flagged item a go, so no approval is lost, then drops
  `night_ok` and the `night_switch` table.
- **Only the user says go**: `ops::backlog::edit` refuses `go` from any actor but `Actor::User` (the dashboard, or
  `backlog edit --go on|off` in the user's own terminal). The MCP `backlog_edit` has no go field. Go on an item never
  analyzed is refused as the night flag was. Who set it needs no column, since only the user can.
- **The go ends with the same moves the night flag did** (`MoveKind::ends_go`): finish, cancel, reopen, later and a new
  analysis clear it, with `go_cleared: true` in the move's event.
- **The item runner** (`ops::items::run`, `Store::claim_item`) is the night runner without the window: on every pump in
  normal machine mode it claims and starts ready items with the go, in backlog order, under `[items] max_running` (a
  tuning knob, 3) and `many_sessions`, through the same start holds. `claim_item` keeps the checks of `claim_night_item`
  (ready, analyzed, the cap) and its stale-claim reconcile, which also settles claims made under the old reason
  `night claim`. Events and the tick stage are renamed (`item-started`, `item-start-failed`, `item-runner-error`,
  `item-runner-ok`, stage `items`).
- **No `not_before` and no `hooks.enforce` precondition** on this change (user, 2026-12-08). Items keep their own
  `not_before`, which the runner reads as before.
- **Gone with the window**: `headwork night`, the `[night]` keys (now a retired table, stripped with a warning), the
  evening push of the night candidates and the candidates themselves, and the morning batching of `Review` asks: review
  asks are raised and reminded as any other ask (user, 2026-12-08). The `asks.batched_at` column and its readers
  went in migration 0053 (#518, under #508).
- **The tick's crash resume runs at any hour** (user, 2026-12-08): stage `auto_resumes`, event and finding `auto-resume`,
  still once per 12 h per task and only in normal mode. `ResumeOccasion::Night` is `Tick`.
- **The stall push runs at any hour** (user, 2026-12-08): a stalled task that blocks others asks for one phone push when
  the stall is first raised, day or night.
- Not here: the grill Go and the dashboard Start setting the go, the To Do column built from it, and dropping `groomed`
  (#514); the analysis runner (#513).
