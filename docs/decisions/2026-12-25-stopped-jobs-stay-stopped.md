# 2026-12-25: a job stopped on purpose stays stopped until started by its id

Item 1004. On 2026-12-24 the user paused a training with `job_stop`; it was recorded `parked` like a job a park stopped, and `headwork resume` started it again.

## Decisions (the user's)

- One column, `jobs.park_cause` (migration 0082), with three values: `park`, `lost`, `stopped`. It is set exactly when the state is `parked`. Resume starts `park` and `lost` and leaves `stopped`; the tick still starts only `lost`. This replaces the "no schema change, note prefix" choice of `2026-12-20-host-loss-restarts-jobs.md`; the note stays for people.
- A parked job starts by its id: `job_start` with `id` for the session's own job, `headwork job start <id>` for the user. No new tool.
- Stopped jobs read `stopped on purpose, waiting for a start by hand` in the resume summary, `headwork jobs`, `job_status` and the recap. No notification.
- `job_stop` refuses a `done` or `failed` job.

## Choices

1. **A move carries its cause.** `Store::set_job_state` takes a `JobMove`, whose `Parked` variant holds the cause, so no caller can park a job without one. Rejected: a separate `park_job` method, which leaves `set_job_state(Parked)` open.
2. **A parked row with no cause reads as `park`.** A headwork process started before the migration can still write one; `park` is what every parked job did before.
3. **`job_stop` on a parked job signals nothing.** Its recorded pid is stale and may belong to another program by now; only the cause and the note change.
