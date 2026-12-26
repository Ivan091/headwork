# 2026-12-26: a loop's cycles are stored and its stops are enforced by `loop_cycle start` (#868)

`docs/internals.md`, "Improvement loops", describes the result. The brief left these open:

- **A lower metric is better.** `loop_metric` names a command and no direction. The numbers a code loop works on (time,
  size, count of spawns or warnings) mostly should fall; a command for one that should rise prints it negated. Nothing sets
  a `loop_metric` yet, so this can still change before #872 without breaking a loop.
- **Every outcome but `merged` counts as a failed cycle.** With `abandoned` left out, a loop could go on for ever by giving
  its picks up.
- **`merged` is checked.** The git host has to call the pull request merged, it may not have ended an earlier cycle as merged,
  and a loop with a metric has to give it. The streaks rest on the outcome, so a claimed merge would switch the stop off.
- **Cycles count per item, not per task.** A session that is lost and started again keeps its streaks, its day's cap and its
  open cycle, which the new session ends. `loop_max_cycles` therefore spans restarts of the item too.
- **A day is the last 24 hours**, not the calendar day, so a loop cannot run two days' cycles around midnight. A limit of 0
  turns its stop off, as `[standing] max` does.
- **Only the user clears a stop.** The refused start blocks the item and gives the ask; the worker asks it with
  `AskUserQuestion` headed `Loop` and the `PostToolUse` hook acts on the answer, only when the question is the one the stop
  gave. A worker's `item_unblock` leaves the stop standing. The user's own unblock (terminal, console, desk) means go on.
- **Another goal takes a second ask**, headed `Loop goal`, after the user picked `Change the goal`. Typed words in the first ask
  change nothing, since "not tonight" is no goal.
- **The refusals that need the user come first**, so a loop with three failures asks at once and not after the day's cap. The
  brief names two of them (failures, plateau); a used-up `loop_max_cycles` only refuses, with no ask.
- **An open cycle refuses the next start.** Not in the brief, but without it a failure that is never ended never counts.
