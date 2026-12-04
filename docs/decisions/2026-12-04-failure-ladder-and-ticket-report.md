# 2026-12-04: the failure ladder, and the report on the ticket is the report

Backlog #371 (#223 C3, grill decisions 11 and 12).

- **The report is on the ticket.** A task has reported when it stored a `report` output on its ticket (`item_output_add`)
  or sent the `report` tool as `done` or `blocked`. A `SendMessage` to a parent no longer counts, neither for the `Stop`
  gate (`StopFacts::messaged` is gone) nor for closing (`Store::report_sent`). The worker rules say so.
- **The ladder** (`headwork_core::ladder`, tick stage `ladder`). A stall that climbs (`nothing-pending`,
  `pr-checks-failing`, `pr-conflicting`: the causes that need an action nobody took) goes: one nudge line at 5 minutes of
  the finding's age, a restart from the brief and recap at 20 minutes (the session is ended with the exit ladder, the
  tick resumes the interrupted task at once, at any hour), one Opus retry for a task not on Opus (a restart with the model
  set to Opus), then the item is blocked `task_lost` with the note `failed: <cause>` and the user gets one host
  notification (`task-failed`, a failure, so it pushes under `[notify] push = "failures"`). Each later rung is due after
  20 minutes of the fresh stall of the restarted session. Nothing is dropped or closed; the session stays for the user.
- **Thresholds** are constants (`NUDGE_AFTER_S`, `RUNG_AFTER_S`): the `stuck` finding already stands only after the
  watch limit of quiet, so 5 and 20 minutes come on top of it, which is where the observed stalls that recovered by
  themselves had ended.
- **History** is the `ladder` events of the task (shadow mode logs `would-ladder` once an hour and counts nothing). A nudge
  counts per episode (since the last restart); restarts and the Opus retry count for the task. A stall that recovers and
  returns later therefore climbs from where the task stood.
- **Successes** stay in the digest ("merged for you", `2026-12-03-merged-for-you-headline.md`); only failures push.
