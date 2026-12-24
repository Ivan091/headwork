# A task that waits on an outside event goes to the backlog (2026-11-30)

The tick bullet is superseded by `2026-12-24-one-tick-stage-for-quiet-workers.md`.

Backlog #304, from `notes/stuck-agents-analysis-2026-11-30.md` (P7): 84 quiet hours in 8 days came from tasks whose
rest waited on something the user does outside (an account, a clip, a platform review) with no ask open.

- Worker rule (one line in `rules/worker.md`): a task whose rest waits on an outside event files or updates a backlog
  item with `headwork backlog block <id> --reason event --note ...` (or `backlog add` first) and closes, instead of
  idling. The item holds the wait; the user's event unblocks it and a new task picks the work up from the item.
- Tick: a `working` session that has been quiet for `[watch] idle_park_working_min` (120; 0 turns it off) with an
  unchanged screen, running nothing (no job, part, background work or shell), whose cause is `nothing-pending` (no
  open ask, review, merged pull request, ended job, dependency), with no open pull request recorded and no nudge due,
  frees its worker slot like an idle `in_review` or `merged` session and raises the standing finding `idle-slot`.
  The notice reads "<task> has sat idle at its prompt for N min with nothing pending: park it as backlog ..." and is
  delivered like a stall that needs an action (`wake_orchestrator`: typed into the orchestrator's pane, told again after
  the retell period), since parking is the orchestrator's action. The slot is really freed: `live_tasks` counts an idle
  `working` session as waiting, so a queued task may start.
  The session's next hook call takes the slot back. The `stuck` finding at `stuck_after_min` still comes first;
  `idle-slot` replaces it at the park limit.
- The cause naming is the `StuckCause` of #296; a working task with any other cause keeps only its `stuck` finding.
  An open pull request is now a cause of its own (`pr-open`, informational) in `StuckFacts.open_pr`, so a task that
  waits on checks is never parked and no longer wakes the orchestrator as "nothing pending".
- The effective park wait is the larger of `idle_park_working_min` and `stuck_after_min`, because the screen is only
  read once a session counts as quiet; the `[watch]` doc says so. `idle-slots` in doctor does not cover the new key.
- No store migration; the limit is a machine-local `[watch]` key with a default.
