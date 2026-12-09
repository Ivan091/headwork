# Retry a spawn timeout once (2026-12-09)

Since the orchestrator was removed (2026-12-08) nobody restarts a task the tick failed with `spawn-timeout`; the user did it by hand
for #223. Decided at the #223 re-plan grill: retry it once automatically.

- A task whose newest move to `failed` came from the trigger `spawn-timed-out` qualifies for the `launch_retries` stage like a host
  timeout: first starts only, failed for 60 s to 1 h, once ever (one `launch-retry` event), in the same store transaction. The store
  reads it through `spawn_timeout_failure`, which reports the error `spawn-timeout`.
- Pane still on the host (`pane exists`): leave it. The tick ends the session of a timed-out task when `hooks.enforce` is on, so a
  pane that remains is one nobody is sure about; closing it could kill a session that started late. The task stays failed, the
  skip is logged and counts as the one attempt, and the notifier tells the user. Never two sessions for one task.
- `item respawned` skips the same way. A skip goes to the notifier, not to an orchestrator: the earlier sentence "the orchestrator is
  told to look" in `2026-11-30-launch-retry-and-night-resume.md` now reads "the notifier tells the user".
- A second spawn timeout stays failed and the tick's `spawn-timeout` notice reaches the user.
