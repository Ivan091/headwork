# 2026-12-10: a review's base is floored at the commit the task's branch was created at

`review_start` fetches `origin` quietly (an offline failure is ignored) before taking the merge base with the default
branch, then raises that base to the oldest reflog entry of the task's branch (`branch: Created from ...`) when it is
a descendant of the merge base and an ancestor of `head`. A stale `origin/master`, or a branch made from a local default
branch ahead of origin, otherwise put commits that were not the task's into the range (backlog #578).

The reflog needs no schema change and no new migration. When it is gone or trimmed the floor is skipped and the merge base
stands, as before. The first-parent merge case, `review-empty`, integration tasks and epic parts are unchanged.

A task branch created from another unmerged feature branch now reviews only its own commits; before, the merge base with the
default branch pulled the parent's commits in. A branch rebased onto a newer default branch has a start that is not a
descendant of the merge base, so no floor applies. A failed fetch or a failed ancestry check skips the floor silently; the
merge base stands.
