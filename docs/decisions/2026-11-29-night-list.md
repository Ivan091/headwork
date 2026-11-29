# 2026-11-29: the night list

When every piece of work the user approved before bed is one chain, a single stuck review or ask stops the machine for
the rest of the night. The night list is a set of independent backlog items the user approved ahead of time, which
headwork starts on its own through the night as room frees up.

## The flag

A backlog item carries `night_ok` (migration 0037, default off). The user and the orchestrator set and clear it with
`backlog edit <id> --night on|off` and the `night_ok` field of `backlog_edit`; `backlog list` marks it `night`, `--night` lists
only flagged items, and the JSON carries `night_ok`. It is not exported to `backlog.md`: it is a decision for the coming
nights, not part of the item. Setting the flag is the user's approval to start the item, so the orchestrator sets it only
from the user's answer to the night fill ask (`headwork:grooming`, section 7).

## The trigger

The night runner starts items only while night is on, which is either:

- the evening window: the local hour is `[night] from_hour` (default 23) or later, or before `[night] until_hour`
  (default 7); `from_hour = until_hour` turns the window off;
- the switch: `headwork night on` holds night on until the next `until_hour`, `headwork night off` holds it off until
  then (to skip one night), `headwork night` shows the state. The switch is one row in the store (`night_switch`), so
  the tick sees it.

Hours, like `digest.push_hour`, read the local clock through SQLite (`'localtime'`). Nothing else is time-dependent:
items that night started keep running into the day.

## What starts

`spawn::pump` runs the queue, then the night runner, then the epic runner, so every caller of `pump` (the tick's `queue`
stage, a close's finish, `headwork queue`, resume) runs it, and an epic the night runner starts gets its children in the same
pass. It does nothing while the machine is not in `normal` mode.

An item is ready when it has `night_ok`, is top-level (an epic's child is its runner's), is owned by an agent, is
analyzed, is past its `not_before`, its project is one headwork runs, a plain item's plan makes a task request, and it is
either in `backlog` (so every dependency is done) or in Review (blocked `decision` by its analysis: the flag approves the
analysis). Ready items start in id order while fewer than `[night] max_running` (default 3, 0 for no limit) flagged items
are `in_progress`, and while `[watch] many_sessions` minus the live sessions leaves room, as in the epic runner's pass.

The runner always acts as headwork, whoever ran the pump. Each start is a claim, then the start. The claim
(`Store::claim_night_item`) is one immediate transaction that reads the item again and moves it to `in_progress` with no
task, from `backlog` or out of Review, only if it is still flagged and ready and `max_running` leaves room; a second pump
then finds it `in_progress` and skips it. The start is `start_item`, the pump-free part of the user's `backlog start`
that `backlog unblock` also uses: a plain item spawns its task from its stored plan, linked to it; an epic needs nothing
more, its runner takes over in the same pass. Each start logs `night-started` (`item`, `task`).

A start that fails after its claim blocks the item `task_lost` with the error as the note and logs `night-start-failed`
(`item`, `error`): it shows in the "Needs you" digest, the dashboard's Retry respawns it, and it is not tried again by
itself. A claim no task took within 10 minutes (a crash, a killed tick) is blocked the same way, with the note `claimed
but never linked`, at the start of a later pass, unless a live task named for it runs, which it is linked to; the
claim is found by its move's reason `night claim`, not by the flag. A task that started unlinked counts as started, and a
stored plan that does not parse fails after the claim instead of being skipped silently. A store write that fails inside the pass is logged as `night-error`
with the start's error, once until a pass goes through (`night-ok`), and the tick keeps the standing finding `night-error` while it fails.

The flag lasts while the item runs: the store clears it with the move when the item is finished, cancelled, back in the
backlog (reopen, later) or analyzed again, and keeps it through `in_progress` and blocks, so a running flagged item
counts toward `max_running` and a failed start keeps its approval for the Retry. `headwork night on|off` logs
`night-switch` (`mode`, `until`).

## Why not more

- No new statuses and no new queue: the flag only says "the user already said go"; everything after the start is the
  existing lifecycle.
- A cap on flagged items as well as on sessions: `[watch] many_sessions` bounds sessions, as for the epic runner;
  `max_running` bounds how much unreviewed work one night produces.
- The window is in hours, not minutes, to match `digest.push_hour` and keep the config check trivial.
- The flag is not one-shot on the start: an item that runs keeps it until it ends, so `max_running` counts it, and a
  failed start keeps it for the Retry. Finishing, cancelling, reopening, a later and a new analysis clear it, so an old
  approval never starts an item again.
