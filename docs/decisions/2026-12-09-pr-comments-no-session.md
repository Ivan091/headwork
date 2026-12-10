# 2026-12-09: PR comments for a task with no session

Epic #501 (#537). Where the plan said "an in_review task whose newest session ended is relaunched", the tick already
moves such a task to `interrupted` (`lost::reconcile`, with `state_before_park = in_review`), and its auto-resume leaves
a session the user ended alone. So the relaunch is a resume of an `interrupted` task that was in review, through
`resume_interrupted`, not a launch of an `in_review` task that has no session; that state lasts less than a tick.

Caps. One relaunch per burst: none since the newest undelivered comment was seen. And `[pr_comments] relaunch_per_day`
(3) `pr-comment-relaunch` events per task in a day. The cap is on events, so a failed pane counts too.

The follow-up for a merged or closed pull request of a closed task needs the comment to be reachable from the new task,
so `pr_reply`, the Stop hook and the counts find it. Migration 0059 also adds `pr_comments.routed_task` and every query reads
`COALESCE(routed_task, prs.task_id)`; the alternative, a second `prs` row for the new task, would copy every old comment
into it as new. The follow-up item is found by the newest `pr-comment-followup` event of the pull request, not by a
column, so no table gains a link only this feature reads; while that item is open and has no live task, nothing new is
filed.

A dropped task gets neither a relaunch nor a follow-up: the user threw the work away. The digest also leaves it out.
