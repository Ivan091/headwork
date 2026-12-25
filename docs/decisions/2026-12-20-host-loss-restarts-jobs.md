# 2026-12-20: a host loss parks restartable jobs as lost and the tick starts them again

Item 911. The me-sim Zellij session died at 22:49Z on 2026-12-19; two delayed GPU resumes of #861 (`rerun`, `restart` true) were marked `done` ("the process ended") and nothing ran them, so both GPU slots idled about 11 hours.

## Jobs

- A running job whose process is gone is `done` only when no `host-down` or `machine-loss` event was logged since it was registered or last started (`Store::host_lost_since_job_start`). Otherwise it was lost with the host: `parked` with a `lost: ` note when it has `restart` and policy `rerun` or `checkpoint`, `failed` with that note otherwise. No schema change: `JobRow::is_lost` reads the state and the note prefix (replaced by the `park_cause` column, `2026-12-25-stopped-jobs-stay-stopped.md`).
- The fast tick stage `lost_jobs` (after `auto_resumes`) settles the jobs and starts the lost ones again, `checkpoint` first. The stage logs `job-survived` for jobs still alive after a loss, so a job that outlived it and ends normally later is `done`. Only the tick (and a park) settles gone jobs: `job_status` and `headwork jobs` no longer write, so no caller can settle a job `done` before the loss is logged. It is fast because the loss must be judged within a minute, before a job's end blurs with it (`docs/decisions/2026-12-10-tick-cadence-groups.md`). It waits while the host is down (so `host_loss` has logged the loss before any job is judged), while the machine is not normal and while dispatch is paused (the settle still runs while paused; only the restart waits). A lost job of an interrupted task waits for the task.
## Recap (question 3 of the item)

- A mechanical recap, the facts of a crash handoff, lists the user's five newest answered questions as `the user already decided, do not ask again`. Before, only open questions and the event log reached the fresh session, and the session's own recap predated the answer.

## Choices

1. **Delayed jobs.** The stored command line runs unchanged, so `sleep N; ...` sleeps N again. Chosen: write an absolute due time into the command line (see `docs/operations.md`). Rejected for now: a `not_before` column on `jobs` that the tick checks before it starts a job; it is the right shape and costs a migration, a registration field and a tool change, so it waits for a second case.
2. **Jobs outside the Zellij session.** `job_start` already starts a job detached, not as a child of the pane. The job in the incident was the worker's own `bash -lc "sleep ...; ..."` registered with `job_register`, which the pane's process tree owns and a session loss ends. Chosen: no new supervisor process; restart after the loss covers both kinds, and `rules/worker.md` already says to use `job_start`. Rejected: a headwork-owned job runner service, since a machine-wide loss (reboot, power) kills it too and the tick restart is needed either way.
3. **Lost as `parked` plus a note, not a `JobState::Lost`.** A new state needs a rebuild of the `jobs` table to change its `CHECK` (migration 0001 holds it), for no behaviour the note does not give; `JobRow::is_lost` is the one reader.
4. **Residual risk.** A job that finished normally between the last tick that saw the host up and the loss, with no tick in between, reads as lost and runs again. The window is one fast tick; a rerun is the stated policy of such a job.
