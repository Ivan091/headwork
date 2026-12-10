# 2026-12-10: a user's close of a task with no pull request and no done report blocks its item

Closing a task by hand (`force-close`) used to run the task-end table's `closed` row, which finished the in-progress item
even though nothing merged and the worker never said done (items #546 and #585). `task_ended` now reads the event log
inside the transaction: when the newest transition of the task into `closing` was a `force-close`, the task has no merged
pull request, and its newest report is not `done` and it stored no `report` output, the item is blocked `task_lost`, so the
user presses Done, Cancel or starts it again.

A worker's own close, a close after a merge, a forced close with a merged pull request and a forced close after a `done`
report finish the item as before. Epics and analyzers are unchanged. The trigger is read from the event rather than passed
through `CleanupFacts`, so no caller of `Cleaned` changes.
