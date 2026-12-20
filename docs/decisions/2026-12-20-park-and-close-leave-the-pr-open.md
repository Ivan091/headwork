# A park or a user-confirmed close leaves an open pull request open

`done` refused every close while the task's pull request was open, so a task whose pull request only a teammate can merge
could neither park nor close, and the Stop hook kept pointing at the refused call.

- `done` with outcome `partial` while the task's item is blocked with reason `event` is a park: an open pull request does
  not refuse it. The item stays blocked; the recap and the event block bring the task back.
- An `AskUserQuestion` headed `Close` answered with a Close option records `close-go` for any task (it was a lead's only),
  and a task with that go closes with its pull request left open.
- The refusal and the stop-unfinished deny name both ways out. Worktree cleanup deletes a task branch only when it is
  empty, so a branch with commits (the open pull request's) is kept.
