# 2026-11-30: the tick closes what a review leaves holding the lead

Backlog #301, from `notes/stuck-agents-analysis-2026-11-30.md` (P6). Details in `docs/review-flows.md`, section 17.

- Both cases act whatever `[hooks] enforce` says, like the dead-part watch: nothing else resolves them, and in shadow
  the case would never be fixed. Each is one applied finding (`review-part-closed`, `review-never-started`), not a
  standing one.
- The finished part gets 10 minutes after `finished_at` to send its outcome and close itself; the thresholds are
  constants (`FINISHED_PART_GRACE_MIN`, `UNSTARTED_AFTER_MIN = 30`), not config, until a case needs them tuned.
- A review left `requested` is not started while its lead still works with no pull request: a planned review is
  requested at `report review` or `done`, but a user's `review <level>` can be requested mid-work, and starting then
  would review half-done work. Merged work cancels the review instead of starting one nobody can act on.
- A start that fails cancels the review and tells the lead, rather than retrying every tick.
