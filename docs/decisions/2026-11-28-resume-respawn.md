# 2026-11-28: resume respawns lost items once, and only at a resume

Phase P6 (`docs/backlog.md`, section 14) carries out the user's decision D3: a lost task is respawned once by headwork,
then the item stays blocked `task_lost`. The respawn runs only in a resume, for items blocked `task_lost` since the park
began (or since the resume began after a crash), because a task the user or the orchestrator dropped during normal
running is lost on purpose, and the epic runner already re-plans a lost child then. Only an epic child or an item with a
stored brief is respawned, since headwork writes no brief of its own for a plain item; the attempt counts once a task
row exists, even when its spawn fails later, so no item loops. Respawns and the runner run after `finish_resume`
(spawns need the `normal` mode), and the orchestrator is resumed after them so its summary already holds `## Backlog`.
A parked task whose items all ended is dropped and closed rather than restored; a refused drop restores it instead of
leaving it parked.

A task that was dropped on purpose is excluded from the respawn, the user's choice in review 85: the item stays blocked
and the summary lists it as dropped on purpose (`NotRespawned::Dropped`, `ResumeFacts.task_dropped`). The cause is the recorded drop (`Store::task_was_dropped`, the logged transition to
`dropped`), not the task's state at resume, since a drop moves on to closing and closed. The respawn covers
tasks that failed or otherwise ended without a drop.
