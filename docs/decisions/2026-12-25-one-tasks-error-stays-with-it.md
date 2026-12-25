# 2026-12-25: one task's error stays with that task, and an unreadable session is unknown

Item 1012. On 2026-12-16 one locked file stopped the `closing` stage for 18.7 hours, and on 2026-12-24 one Zellij session that
could not be listed stopped the listings for every task. #1003 had made only a refused access tolerable.

## The user's decisions (epic #1009)

- A stage that loops over tasks records a task's error under that task and goes on. No stage changes what it decides.
- A session whose listing fails for any reason is skipped, and a pane in it is unknown: never gone, never another's.
- A close whose own pane is unknown while its processes are gone may finish.

## Choices

1. **Unknown is an error variant, not a third listing result.** `HostError::Unreadable` joins `Unreachable` under `is_unknown`,
   so the callers that already skipped a hidden session skip an unreadable one. Rejected: a listing type that carries its skipped
   sessions, which changes every caller of `panes()`; `unread_sessions` names them instead.
2. **A failed listing is kept for the pass.** A hung session costs one 60 s timeout a pass, not one per task.
3. **A store error is not told apart.** An error that hits every task fails again when it is recorded, which ends the stage.
4. **The sweep keeps a failed task's findings** of the rules that stage sweeps. A step that failed said nothing about them; clearing them would raise and
   notify them again on the next pass.
5. **A socket-id session that cannot be read may be any pane's**, as a refused one may: nothing is declared lost on its absence.
6. **A launch retry asks about the recorded surface only.** A failed launch with no recorded pane is retried while some
   session is unreadable; `end_launched` has already ended the launched processes, and waiting would stop unrelated retries.
7. **The rule covers every loop a pass runs**, parts of modules included; `docs/internals.md`, "One task's error stays with that
   task", lists what is covered and where each error is recorded.
8. **Left on purpose:** list queries that parse all rows at once, loops whose only fallible step is the tick's own bookkeeping,
   and the `push_outbox` cursor, which must not skip a line. The held notices move past a notice the host refuses.
9. **A task the pump could not start is told only where the pump's result is shown:** the CLI `queue`, the write actions and
   the tick (`tick-error:queue:<task id>`). A close, `done` or a part drop ignores it; the task stays queued and the next tick
   pass tries it and records it.
10. **A host that cannot be run fails no queued task.** The pump asks the host before the first start and leaves every task
    that would start queued; the tick records the one `tick-error:host`.
