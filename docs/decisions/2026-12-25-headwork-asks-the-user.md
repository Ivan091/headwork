# 2026-12-25: headwork asks the user when it cannot go on

Item #1015 of epic #1009. The user decided when to ask, how, and how often to remind; this file records what was left open.

- **The topic is the memory.** An ask's topic is `needs-you:<reason>:<mark>`, the mark being the id of the transition the task is stuck in, or of
  the `tick-error` finding. "Asked already" is one lookup, "Leave it" stays final for that situation, and no schema change was needed.
- **The ask does not count as a waiting ask of the task** in the close checks. It exists because the task does not close, so counting it would hold
  the close it asks about. A question about an error does not make a quiet worker count as waiting on the user either.
- **Reopening counts whoever did it.** "Lost again within an hour" is measured from the last `resume` transition out of `interrupted`, so a reopening
  the user picked is not followed by an automatic one. A park and its resume are no reopening.
- **A failed start starts again through its item** (`backlog retry`), as a new task, and the failed task is closed. The alternative, a transition from
  `failed` back to `spawning`, would have to link the item again and could race the epic runner, which plans a lost child anew. A task with no plain item
  is offered only close and leave.
- **An answer is recorded first and put back when it cannot be carried out,** so two answers never both act.
- **An answer to an old situation does nothing.** The mark is compared again before anything runs.
- **A refusal that a job or the worker itself will settle is not asked about.** Of the refusals of a finished task with a live session only the missing go is
  the user's, and it is asked only after `merged_idle_min`, when the typed line has had its turn.
- **One stage failing for several tasks is one question.** GitHub down for an hour would otherwise ask once per task. An error that has a notice with
  its own way out is not asked about.
- **`Ok` from the host's `notify` now means somebody could see it.** Zellij with no session at all answered `Ok` before.
- **Reminders run in full passes only,** since one that reached nobody is now tried again and each try starts processes.

It replaces the 12-hour limit and the exception for a machine loss (`2026-12-11-machine-loss-resume.md`, `2026-12-16-fast-lost-session-recovery.md`)
for tasks. The `machine-loss` event stays for the jobs.
