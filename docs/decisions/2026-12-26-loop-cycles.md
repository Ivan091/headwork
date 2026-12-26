# 2026-12-26: a loop's cycles are stored and its stops are enforced by `loop_cycle start` (#868)

`docs/internals.md`, "Improvement loops", describes the result. The brief left these open:

- **A lower metric is better.** `loop_metric` names a command and no direction. The numbers a code loop works on (time,
  size, count of spawns or warnings) mostly should fall; a command for one that should rise prints it negated. Nothing sets
  a `loop_metric` yet, so this can still change before #872 without breaking a loop.
- **Only a merged cycle improves the metric**, since only its change is in the product. The first one sets the value to
  beat. Every other ended cycle without a lower value than all merged ones before it counts towards the plateau, measured
  or not, those before the first measured merge included.
- **Every outcome but `merged` counts as a failed cycle.** With `abandoned` left out, a loop could go on for ever by giving
  its picks up.
- **`merged` is checked.** The git host has to call the pull request merged, a task of the loop has to have reported it, it may
  not have ended an earlier cycle as merged, and a loop with a metric has to give it. The streaks rest on the outcome, so a
  claimed merge would switch the stop off. The metric itself is the worker's word: headwork does not run the command.
- **Cycles count per item, not per task.** A session that is lost and started again keeps its streaks, its day's cap and its
  open cycle, which the new session ends. `loop_max_cycles` therefore spans restarts of the item too.
- **A day is the last 24 hours**, not the calendar day, so a loop cannot run two days' cycles around midnight. A limit of 0
  turns its stop off, as `[standing] max` does.
- **A stop is recorded, not worked out again.** The refused start writes it on the last cycle in the transaction that blocks
  the item, so a changed `[loop]` limit neither lifts it nor leaves the item blocked with nobody waiting for the answer. The
  block is the loop's own when it holds the stop's note; any other block is somebody else's question and stays.
- **Only the user clears a stop.** The worker asks with `AskUserQuestion` headed `Loop` and the `PostToolUse` hook acts on the
  answer, only when question and options are those of the stop. A worker's `item_unblock` leaves the stop standing. The
  user's own unblock (terminal, console, desk) of the stop's block means go on. A release counts even when the stop was
  cleared meanwhile: it is about the session, not the stop.
- **Another goal takes a second ask**, headed `Loop goal`, after the user picked `Change the goal` at that stop. Typed words in
  the first ask change nothing, since "not tonight" is no goal.
- **Another goal drops the metric.** The old command measures the old goal, and kept it would stop the new work at once. The
  loop then has no plateau stop until #872 can set a metric.
- **A stop comes before the open pull request and the day's cap**, so a loop with three failures asks at once. The git host is
  asked only when nothing the store holds refuses already, or only an open pull request does, so an outage never hides a stop. In an outage the start is
  refused. A used-up `loop_max_cycles` only refuses, with no ask, as the brief names two stops.
- **A pull request the host cannot resolve is the user's call.** Its row would refuse every start for good. headwork does not
  count it as closed by itself, since a login that lost access looks the same and the pull request may still be open. With
  no pull request recorded a lost repository only warns: the cycle fails on its own, and three of those ask the user.
- **An open cycle refuses the next start.** Not in the brief, but without it a failure that is never ended never counts.
