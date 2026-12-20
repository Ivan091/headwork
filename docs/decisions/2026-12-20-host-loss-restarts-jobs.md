# 2026-12-20: a host loss parks restartable jobs as lost and the tick starts them again

Item 911. The me-sim Zellij session died at 22:49Z on 2026-12-19; two delayed GPU resumes of #861 (`rerun`, `restart` true) were marked `done` ("the process ended") and nothing ran them, so both GPU slots idled about 11 hours.

## The change

- A running job whose process is gone is `done` only when no `host-down` or `machine-loss` event was logged since it was registered or last started (`Store::host_lost_since_job_start`). Otherwise it was lost with the host: `parked` with a `lost: ` note when it has `restart` and policy `rerun` or `checkpoint`, `failed` with that note otherwise. No schema change: `JobRow::is_lost` reads the state and the note prefix.
- The fast tick stage `lost_jobs` (after `auto_resumes`) settles the jobs and starts the lost ones again, `checkpoint` first. It waits while the host is down (so `host_loss` has logged the loss before any job is judged), while the machine is not normal and while dispatch is paused.
- A mechanical recap, the facts of a crash handoff, lists the user's five newest answered questions as `the user already decided, do not ask again`. Before, only open questions and the event log reached the fresh session, and the session's own recap predated the answer.

## Choices

1. **Delayed jobs.** The stored command line runs unchanged, so `sleep N; ...` sleeps N again. Chosen: write an absolute due time into the command line (see `docs/operations.md`). Rejected for now: a `not_before` column on `jobs` that the tick checks before it starts a job; it is the right shape and costs a migration, a registration field and a tool change, so it waits for a second case.
2. **Jobs outside the Zellij session.** `job_start` already starts a job detached, not as a child of the pane. The job in the incident was the worker's own `bash -lc "sleep ...; ..."` registered with `job_register`, which the pane's process tree owns and a session loss ends. Chosen: no new supervisor process; restart after the loss covers both kinds, and `rules/worker.md` already says to use `job_start`. Rejected: a headwork-owned job runner service, since a machine-wide loss (reboot, power) kills it too and the tick restart is needed either way.
3. **Residual risk.** A job that finished normally between the last tick that saw the host up and the loss, with no refresh in between, reads as lost and runs again. The stage is fast (about every minute), and a rerun is the stated policy of such a job.
