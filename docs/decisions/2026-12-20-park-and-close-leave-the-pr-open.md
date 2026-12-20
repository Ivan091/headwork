# A close on an event wait or the user's go leaves an open pull request open

`done` refused every close while the task's pull request was open, so a task whose pull request only a teammate can merge
could neither wait for it nor close, and the Stop hook kept pointing at the refused call.

- `done` with outcome `partial` while an item of the task is blocked with reason `event` closes the session and leaves an
  open pull request open (`PrEnd::LeftOpen`, the core guard and step table decide; event `pr-left-open`). The item stays
  blocked; the recap and the event block bring the task back. The word park is not used for it: the glossary keeps it
  for the machine-level park.
- An `AskUserQuestion` headed `Close` answered with a Close option records `close-go` for every task (it was a lead's
  only), and `close-kept` is recorded for every task too. The newest go counts only while no `close-kept` and no
  `pr-state` event came after it (`Store::close_go_current`), so a later pull request needs a new go. This is a change for
  leads too: a lead with the user's go can now close with its pull request left open.
- The intent is inferred from `partial` plus an event-blocked item of the task, not from a new argument of `done`: the
  rules already tell a worker to block with `event` and finish `partial` when it waits on an outside event.
- The refusal and the stop-unfinished deny name both ways out. Worktree cleanup deletes a task branch only when it is
  empty, so the open pull request's branch is kept.
