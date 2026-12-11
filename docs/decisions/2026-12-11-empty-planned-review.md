# 2026-12-11: A planned review with nothing to review no longer blocks `done`

Epic #601, part 1 (hit by #598 to #600). A task with a planned review and no commit got a `requested` review row at `done`;
the automatic start failed with `review-empty`, the next `done` was refused `review-open` and every stop `review-unstarted`,
and the tick only cancelled for a lead in review or a merged pull request.

- `done` checks the range first (`ops::review::nothing_to_review`). Empty and a review `requested`: it is cancelled
  (`cancel_open`). Empty, a plan and no recorded pull request: the plan is cleared. Either way `review-empty-dropped` is
  logged and `done` goes on to the checked close. With a recorded pull request the plan stays.
- The tick's `settle_unstarted` cancels at once when the start fails with `review-empty`, and `unstarted_step` cancels a
  `working` lead with no recorded pull request once the review waited `UNSTARTED_GIVE_UP_MIN` (60) minutes.
- The stop rule `review-unstarted` yields to an `AskUserQuestion` or a report in the turn, so a blocked worker can stop.
- The follow-up task for a user's pull request comment sets `review` to 0 in its plan: it answers a comment, nothing to review.
