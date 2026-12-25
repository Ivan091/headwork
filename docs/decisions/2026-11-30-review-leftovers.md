# 2026-11-30: the tick closes what a review leaves holding the lead

Backlog #301, from `notes/stuck-agents-analysis-2026-11-30.md` (P6). Details in `docs/review-flows.md`, section 17.

- Both cases act whatever `[hooks] enforce` says, like the dead-part watch: nothing else resolves them, and in shadow
  the case would never be fixed. Each is one applied finding (`review-part-closed`, `review-never-started`), not a
  standing one.
- The finished part gets 10 minutes after `finished_at` to send its outcome and close itself; the thresholds are
  constants (`FINISHED_PART_GRACE_MIN`, `UNSTARTED_AFTER_MIN = 30`), not config, until a case needs them tuned.
- The tick never starts a review left `requested` (`2026-12-25-one-way-to-open-a-task.md`). It cancels it once nothing is
  left to review: the work merged, or a `working` lead has no pull request 60 minutes after the request
  (`UNSTARTED_GIVE_UP_MIN`).
- The state rules are pure functions in `headwork_core::review` (`closes_finished_part`, `cancels_unstarted`); the store
  query only drops reviews whose part is already over.
