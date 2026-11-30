# 2026-11-30: the tick closes what a review leaves holding the lead

Backlog #301, from `notes/stuck-agents-analysis-2026-11-30.md` (P6). Details in `docs/review-flows.md`, section 17.

- Both cases act whatever `[hooks] enforce` says, like the dead-part watch: nothing else resolves them, and in shadow
  the case would never be fixed. Each is one applied finding (`review-part-closed`, `review-never-started`), not a
  standing one.
- The finished part gets 10 minutes after `finished_at` to send its outcome and close itself; the thresholds are
  constants (`FINISHED_PART_GRACE_MIN`, `UNSTARTED_AFTER_MIN = 30`), not config, until a case needs them tuned.
- A review left `requested` starts only while its lead is `in_review`: a planned review is requested at
  `report review` or `done`, but a user's `review <level>` can be requested mid-work, and a `working` lead with an open
  pull request may still be fixing CI or feedback. Merged work cancels the review instead of starting one nobody can
  act on.
- A failing start is tried again on every tick (a spawn or worktree failure is often transient) and cancels the review
  only once it was requested 60 minutes ago (`UNSTARTED_GIVE_UP_MIN`), so the user's request is not lost to one
  failure and the lead is not held forever.
- The state rules are pure functions in `headwork_core::review` (`closes_finished_part`, `unstarted_step`); the store
  query only drops reviews whose part is already over.
