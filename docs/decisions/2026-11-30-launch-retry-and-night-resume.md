# Launch retry after a host timeout and one night resume (2026-11-30)

Backlog #302. Two overnight losses waited for the user: a launch that failed because the terminal host answered too slowly, and a
session lost while the user slept.

- Launch retry: the new trigger `retry-launch` moves `failed` to `queued`, keeping `state_before_park`. The tick stage `launch_retries`
  uses it for a task whose newest `launch-error` (the one right before its move to `failed`) carries `host_timeout: true`, a typed
  flag set where the host call times out and no longer a match on the error text; that has stood failed for 60 s to 1 h, and has no
  `launch-retry` event yet: once ever. The 60 s lets a slow host settle; the 1 h keeps old failures from coming back when this ships.
- First starts only: a task with `state_before_park` set failed while resuming, and a new start would lose its recap, so it is left to
  the user.
- Atomic: one store method does it in a single transaction: it logs `launch-retry`, moves `failed` to `queued`, ends the task's old
  session rows and moves its backlog items blocked `task_lost` back to in progress, linked to the task. The items are found by the
  task's link, so items the epic runner or night runner blocked without naming the task are included. The retry acts whatever
  `hooks.enforce` says, like a spawn timeout, and the backlog file is exported afterwards.
- Skipped, still logged as `launch-retry` with `skipped`: `"pane exists"` when the task's session surface or a running pane labelled
  `<project>/<slug>` is on the host (a host timeout may still have opened the pane; the task stays failed and the notifier tells the user
  to look), and `"item respawned"` when the item was already respawned to another task, so a second task for it is not started.
- Night resume: the tick stage `night_resumes` resumes an `interrupted` task through `resume_interrupted` (the crash resume, no logon
  gating) only while night is active and the machine mode is normal, re-checked before each task so a park stops it. Only a task whose
  newest interrupt came from `process-lost` qualifies, never a session the user ended. It waits 10 minutes after the task became
  interrupted and resumes it at most once per 12 h (nights are at least 12 h apart), counted from the `night-resume` event.
- `resume_after_crash`: `never` stops the night resume. `always` and `ask` both allow it. `ask` means the root asks at logon, but the
  night resume exists because the user asked for unattended overnight recovery (backlog #302) and nobody is there to answer at night,
  so waiting on an answer would defeat it. The meaning of each value lives in one core function on `CrashResume`.
- Slots: `resume_task` bypasses the start guard, so the night stage first asks the store for the guard's room refusals
  (`Refusal::is_room`: no free worker slot, full overflow, project or part cap, busy main-only kind). With no room the task is left
  silently, no event, and tried again on a later tick; a task with no interrupted transition counts as settled. The `Resume` trigger gets
  no slot guard in `apply`, because a park/resume must bring back every task that ran before the park.
- Skipped outcomes (a part whose lead is not back) log nothing, so the part can still come back once its lead does; leads come before
  parts. Every other outcome (fresh, failed, dropped) is logged, told, and counts against the cap. It acts whatever `hooks.enforce` says.
- No store migration: the new event types and the trigger name are plain text.
