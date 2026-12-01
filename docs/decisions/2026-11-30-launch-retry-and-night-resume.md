# Launch retry after a host timeout and one night resume (2026-11-30)

Backlog #302. Two overnight losses waited for the user: a launch that failed because the terminal host answered too slowly, and a
session lost while the user slept.

- Launch retry: the new trigger `retry-launch` moves `failed` to `queued`, keeping `state_before_park`. The tick stage `launch_retries`
  uses it for a task whose newest `launch-error` (the one right before its move to `failed`) is a host timeout, that has stood failed
  for 60 s to 1 h, and has no `launch-retry` event yet: once ever. The 60 s lets a slow host settle; the 1 h keeps old failures from
  coming back when this ships.
- First starts only: a task with `state_before_park` set failed while resuming, and a new start would lose its recap, so it is left to
  the user.
- A pane that exists counts as the attempt: a host timeout may still have opened the pane, so when the task's session surface or a
  running pane labelled `<project>/<slug>` is on the host, the task stays failed, `launch-retry` is logged with
  `"skipped": "pane exists"` and the orchestrator is told to look. The old session row is ended before a requeue.
- The retry acts whatever `hooks.enforce` says, like a spawn timeout. The failure blocked the task's backlog item as `task_lost` and
  unlinked it, so the retry moves each item whose newest block names this task back to in progress, linked to the task (a
  `spawn` move by headwork), and exports the backlog file; otherwise a resume's respawn or the dashboard could start a second
  task for it.
- Night resume: the tick stage `night_resumes` resumes an `interrupted` task through `resume_interrupted` (the crash resume, no logon
  gating) only while night is active, the machine mode is normal, the host answers and `resume_after_crash` is not `never`. It waits
  10 minutes after the task became interrupted and resumes it at most once per 12 h (nights are at least 12 h apart), counted from
  the `night-resume` event.
- Slots: `resume_task` bypasses the start guard, so the night stage first asks the store for the guard's room refusals
  (`Store::slot_refusal`: no free worker slot, full overflow, project or part cap, busy main-only kind). With no room the task
  is left silently, no event, and tried again on a later tick.
- Skipped outcomes (a part whose lead is not back) log nothing, so the part can still come back once its lead does; every other
  outcome (fresh, failed, dropped) is logged, told, and counts against the cap. It acts whatever `hooks.enforce` says.
- No store migration: the new event types and the trigger name are plain text.
