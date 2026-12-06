# 2026-12-06: a part's planned review starts, its reviewer beside it under the lead (backlog #60)

Epic #44 spawned three parts with `review: 2`. None of their reviews started, and the lead merged on its own read.
Backlog #60 blamed the order of events: the tick moved the part to `in_review` from the pull request it found before the
part's `report` came in. The order was not the cause. The `report` handler calls `start_planned` whether or not the task
is already `in_review`, and it skips only the transition. The cause was `core::flags::planned_review`, which requested a
review only for a lead. The store kept the parts' `review_plan = 2` and ignored it. Meanwhile `part_spawn` accepted
`review`, the lead rules told leads to pick a level for parts, and the flag table quietly cleared `reviews_run` for
parts, which turned their `merge: auto` into `ask`.

Choice: a part is reviewed as a lead is.

- `TaskShape::review_host(own)` gives the lead a reviewer runs under. For a lead, that is the lead itself. For a part,
  it is the part's lead, since parts start no parts. For a plain task, there is none, and a plain task is not reviewed.
  `planned_review` takes "reviewable" in place of "is a lead". `spawn_reviewer`, the reviewer respawn and the leftovers
  close use the host.
- `review_start` and `review_resolve` move from the lead tools to the tools of a task under review: a lead, or a part
  that is not itself a review. The user's `review N` in a part's tab requests a review. The stop rules
  `review-unstarted` and the "waiting on a part" allowance apply to a part waiting on its reviewer.
- `part_spawn` no longer clears `reviews_run`, so a part planned at level 1 or 2 may be `merge: auto`.
- Either order of the first review report and `done`, with or without the tick's `in_review` first, starts the review
  once. `start_planned` clears the plan in the same store step that requests the review, so the later moment finds no
  plan. A review already open only clears the plan.

Rejected: refusing `review` on `part_spawn` and leaving each part's review to its lead's own reading. That was the
smaller change, but it keeps the gap that made epic #44 merge unreviewed and rules out `merge: auto` for parts.

Not changed: the close words (`silent`, `confirm`) and `no review` in the flag prompt still apply only to leads.
