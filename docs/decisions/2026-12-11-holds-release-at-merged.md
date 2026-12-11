# 2026-12-11: a start hold lasts until the holder is merged, and a task notice after a reminder is still a notice

Epic #601, part 6.

- `live_hold_facts` now leaves out `merged` as well as `queued`, `closed`, `dropped` and `failed`. A migration or scene
  hold used to last until the task closed, 10-60 minutes or more after its merge. A later pull request that moves a
  merged task back to `review` brings the hold back. The refusal reads "this task starts when it is merged". This amends
  "Holds" in `2026-12-07-start-holds.md`, where a held task starts "after its holder closes".
- `Notice::of` (`ops/hook.rs`) also takes a prompt that opens with a `<system-reminder>` block and carries a
  `<task-notification` later as a task notice, with its task id. Such a prompt no longer starts a new turn in
  `turn_so_far`, so the background starts of the turn are not forgotten and `review-unfinished` does not deny a stop
  while subagents still run. No store migration: the event data keys are the ones `2026-12-03-subagent-hand-backs-are-notices.md` set.
