# 2026-12-19: a recorded surface is used only while it is still the task's

Item #874. Zellij numbers panes from 0 in a new session, so a task that was lost with its session kept a place (`me-sim#0`, `me-sim:1`) that a freshly spawned task then held. The tick's close of the old task closed the new task's tab and killed its program. The user accepted these choices.

- **Ownership check.** `close_pane` (close, park), the tick's `end_session` and the first branch of its `pane_exists` use a recorded surface only when the host shows no program there with another task's label. A different label skips the surface and logs `stale-place-skipped` (task, surface, label found); a skipped surface counts as gone, so the close goes on. A pane with no label (a host that keeps none, wmux with its never-reused UUID surfaces) never blocks.
- **Forget stale places.** `set_session_place` clears the place from every session that is not `starting` or `live`; a Zellij session reset (`take_reset_sessions`, raised where the exited session is deleted) forgets the places of every gone session in it, logged as `host-places-forgotten`. No schema change.
- **Desk revive.** `backlog_retry` also resumes an in-progress item whose task is `interrupted` by `process-lost` with its session `gone`, at once, through `resume::resume_interrupted`, and logs `auto-resume`, so the tick's 12 h cap counts it. It is refused with the reason while dispatch is paused or the project has no room.
- **Refusal texts.** A retry refusal for such a task names the pause or the missing room; a refused `backlog start` names that the task is interrupted, why it waits and in about how many minutes the tick resumes it.
- **Not changed.** Titles and blocked marks already go only to `starting` and `live` sessions' surfaces.
