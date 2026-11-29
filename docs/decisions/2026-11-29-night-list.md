# 2026-11-29: the night list

On the night of 2026-11-28 the agents worked from 23:46 to 01:02 and then produced nothing for 9.3 hours: all approved work
was one chain behind F1, and when F1's review stopped on an ask, nothing else was allowed to start
(`S:/Code/notes/productivity-bottlenecks-2026-11-29.md`, item 1). The night list is a set of backlog items the user
approved ahead of time, which headwork starts on its own through the night as room frees up.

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
analyzed, is past its `not_before`, its project is one headwork runs, and it is either in `backlog` (so every dependency is
done) or in Review (blocked `decision` by its analysis: the flag approves the analysis). Ready items start in id order
while fewer than `[night] max_running` (default 3, 0 for no limit) flagged items are `in_progress`; finished ones
(`done`) no longer count, so a slot frees when an item's task merges. Worker caps, gates and `[watch] many_sessions` apply
as to any spawn: a task that has no slot waits in the queue.

A start is the same as the user's `backlog start` or Review start (`start_or_approve`), without that call's own pump: a
plain item spawns from its stored plan, an epic moves to `in_progress` and its runner takes over. Each start logs
`night-started` (`item`, `task`). A start that fails clears the item's flag and logs `night-start-failed` (`item`,
`error`), so one broken item is tried once, not on every tick; the item is left as the failure left it.

## Why not more

- No new statuses and no new queue: the flag only says "the user already said go"; everything after the start is the
  existing lifecycle.
- A cap on flagged items rather than on sessions: the existing caps already bound sessions; `max_running` bounds how much
  unreviewed work one night produces.
- The window is in hours, not minutes, to match `digest.push_hour` and keep the config check trivial.
- No claim step like the epic runner's: two pumps at once (a tick and a close's finish) can both pick an item, and the
  second start is refused by the spawn link's guard before any task exists. That refusal clears the flag of an item that
  is already running, which is harmless, and `max_running` can be passed by one for a moment.
