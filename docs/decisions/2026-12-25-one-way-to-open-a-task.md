# 2026-12-25: one way to open a task, and one retry of a start

Backlog #1014 of epic #1009. Two functions opened a task's session, one for the queue and one for a resume, and each had its own
retry. Three faults came from that: a failed resume retried after a machine loss started from the brief alone (task 1357);
only host timeouts were retried, so three starts that failed with "opened no pane" waited 6 to 19 hours; and a start counted
as failed as soon as the Zellij command erred, though in tasks 1342, 1347 and 1472 a working `claude` came up 5 to 50 seconds
later and was ended. It replaces five decision files (launch retry, spawn timeout retry, dead reviewer part, one worker per
task, MCP probe), which git keeps.

The single retry was replaced on 2026-12-26 by three tries with growing waits (`2026-12-26-starts-survive-a-busy-machine.md`).

## Decision

- **One function**, `ops/open.rs`, opens a session for the queue start, the retry, `resume`, the tick's automatic resume, the
  relaunch for a pull request comment and `backlog retry` on an interrupted task. Callers keep their own conditions. It passes
  the newest recap whenever the task has one, or was ever lost or parked.
- **An error decides nothing.** The host's, the launcher's or a `claude` that exits before `SessionStart` is logged as
  `launch-error` and the task stays `spawning`; the caller sees the outcome `unconfirmed`. The one test is whether the session
  starts within `[watch] spawn_timeout_s` (120). The launcher records
  its own pane when the host never named it.
- **The worktree comes first**, before the session is recorded, so a slow worktree command does not use up the 120 s. One that
  cannot be made, or is gone, fails the task at once: a retry would find the half-made folder and trust it. A start that
  recorded no session within 10 minutes lost its maker and fails too.
- **One retry per start**, by the tick stage `starts`: it ends the processes, the recorded pane and any pane with the task's label,
  waits until they are gone, logs `launch-retry` and opens the task again. The event comes first, so a tick that dies in
  between never starts a third one. The second time the task is `failed` (`spawn-timed-out`). The task never leaves `spawning`
  in between, so its backlog item is never blocked and nothing has to be linked again.
- **The retry waits**, unused, while dispatch is paused, the machine is not in normal mode, a part's lead is not back, the host cannot
  run or the task's Zellij session is hidden. A user who declined the folder trust prompt through headwork gets no retry.
- **Never two sessions.** `headwork launch` still refuses when any session of the task has a process that runs as itself
  (`duplicate-launch-refused`, #805). New: a pane names the session it was opened for (`--session`), and the launcher refuses
  one that is no longer the task's newest, before and right after `claude` starts (`late-launch-refused`); the `SessionStart` hook
  accepts only the newest too. A first start that answers after the retry therefore ends itself.
- **A reviewer is a session like any other.** It is started again once, or reopened as an automatic resume, in the same part
  with the same review; the nodes its dead session had running are forgotten so it takes them again. When that fails, the
  review ends `failed` and its lead is told. Before, a replacement part was made beside the general retry, and on 2026-12-12
  and 12-18 both started a reviewer for one review.
- An open review's reviewer is also reopened when its session ended by itself: other tasks leave that to the user, but here a lead waits.
- A reviewer that reported it has no headwork tools (`headwork mcp-missing`) is ended and counts as lost.
- The tick no longer starts a review left `requested`. The lead saw why its start failed and has `review_start`. The tick cancels a
  review with nothing left to review, and fails one whose lead is `in_review`, waits on no answer and had an hour to start it.
- A machine loss lifts the 12 h cap once for each task it took, not for every later loss of the task.

## Kept from the files this replaces

- An interrupted task is resumed by the tick 10 minutes after its loss, at most once per 12 h, and only when its session was lost
  and its project has room. A skip (the lead is not back) logs nothing, so it is tried again.
- `failed` is a review state of its own: `cancelled` means someone ended the review, `failed` that headwork could not keep it alive.
- A resume ends every earlier session's processes before it builds the handoff, so the recap reads the last commit.

## What gets worse

- A pane start that is certain to fail is known only after two timeouts, about 4 minutes, where it was at once.
- A reviewer that never calls `review_next` is not looked for. That check only logged, since its stage never acted.
- The column `reviews.respawns` stays in the store, unused.
