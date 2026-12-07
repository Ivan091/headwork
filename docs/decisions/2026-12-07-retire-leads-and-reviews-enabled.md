# Retire `leads.enabled` and `reviews.enabled` (B13, option C, step L4)

Done in backlog #494.

## Decision

Leads and reviews are always on. `[leads] enabled` and `[reviews] enabled` are retired keys: an old config loads with one
warning and the keys are ignored. Every top-level spawn is a lead; the review trigger, `review_start` and planned reviews
no longer check a switch; a broken flow always fails the doctor `flows` check. No migration note: a config that still sets
the keys keeps working.

## Choices

- `planned_review` lost its `reviews_enabled` argument. The merge facts' `reviews_run` stays a fact of the flag table.
- Tests that need a plain task spawn it with `spawn_shaped` and `TaskShape::Plain`.
- Known effect: an analyzer or explorer is now a lead everywhere, and its worker, lead and analyzer sections together
  exceed the hook's 10,000-character limit, so the session gets the pointer to the rule files instead of the text.
