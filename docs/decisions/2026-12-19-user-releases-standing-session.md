# The user releases a standing session

Date: 2026-12-19. Epic #827, item #830.

Only the user ends a standing session (a `keep` task). The release clears `keep` (event `keep-cleared`, `via` `cli`,
`console`, `desk` or `tab`) and is reached three ways: `headwork close <name>` from a plain terminal, the console's or
desk's `task_close` after the user's go, and `release` typed in the task's tab. Workers, the Stop hook and the tick are
refused (`ops::standing::release`).

Choices:

- **The close after a release is the checked close, not a force-close.** Before this change the user's
  `headwork close` of any task, keep included, was an unchecked `ForceClose`. A keep task now goes through
  `begin_checked_close`, so an open pull request, ask, job, live part or missing report refuses with its usual reason.
  `keep` stays cleared after such a refusal and the session finishes with `done`; a second `headwork close` meets a
  plain task and force-closes it as before. A task with no session to finish it (queued, failed, interrupted, parked)
  is released and closed as the user's close of a plain task, since nobody would call `done`, and a queued one would
  otherwise start later as a plain worker.
- **`force` does not release.** `headwork close --force` and a forced `task_close` act only on a task stuck in
  `closing`; on a standing session they are refused and `keep` stays set.
- **The word `release`.** The bare word, as the user chose it for #827 (plan answer 2), matches only as the whole
  prompt; in me-sim and me-studio publishing is a command (`release.sh`), never this word typed alone.
- **The user's close is the lead's go.** A lead released by the user's `close` does not need its own `Close` ask
  (`CloseGoBy::User`).
- **The typed `release` does not close.** The hook runs inside the session's own turn; it clears `keep`, the reply
  carries the filled `## Closing yourself` section, and the worker closes itself with `done`.
- **The session learns of a release from outside.** Clearing `keep` resets `rules_seen` of the task's live session, so
  its next prompt gets the plain worker rules; until then the tick's `rules-stale` finding stands, which is accurate.
- **One refusal text.** `Refusal::KeepTask` now reads "a standing session is released by the user (...)", used by the
  lifecycle, a worker's own close, `done` and the release guard; the digest's `merged-idle` line says to release it.
