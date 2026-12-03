# 2026-12-03: a planned review that cannot start falls back by itself (backlog #396)

A planned review (`tasks.review_plan`) whose flow did not load cleared the plan and told the lead "Tell the user"; `done`
was refused with "tell the user, then call `done` again", and a review the tick gave up on ended with "Ask the user whether
a new review is wanted". The task then waited for the user to type `no review` or `review N` (3 blocked reports in the
flow audit of 2026-12-02, section 6, item 12).

Choice: no step waits for the user.
- `start_planned` tries the kind's flow, then the built-in default flow `code`; the review requested uses whichever loads.
- When neither loads, the plan is cleared and the review is skipped (event `review-planned` with `error`). A task on
  `merge: auto` that `check_merge` now refuses without a review goes back to `ask` (decided by `judged`).
- `done` goes on after a broken flow; the lead's note says the review did not run and needs no answer.
- The tick's give-up cancel notice likewise needs no answer.
