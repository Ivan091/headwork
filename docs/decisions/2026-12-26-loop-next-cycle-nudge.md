# 2026-12-26: a quiet loop is told to start its next cycle (#869)

`docs/internals.md`, "Improvement loops", describes the result. The brief left these open:

- **The nudge is two causes of the quiet table, not a second stage.** `next-cycle` and `cycle-open` keep the table's times: a
  line after 20 quiet minutes, a push after 40. A shorter delay would be another clock beside the table's.
- **A loop's merged pull request is no cause.** It ends a cycle, not the task, so a loop never gets "write a recap and wait".
- **An open cycle gets its own line.** A session that stops between the merge and `loop_cycle` `end` would otherwise never
  cycle again, since the open cycle refuses every start.
- **Both lines are typed in `merged` too**, where a loop sits after a cycle merged.
- **A stop nobody recorded yet does not hold the nudge.** Only a refused `start` records a stop and asks the user, so a loop
  told nothing would stand still unasked.
- **Any block of the item holds the nudge**, not only the loop's own: somebody waits on an answer or an event.
- **The goal is in the rules**, as `item_show` does not give it; `loop_cycle` `start` answers with the current one.
- **Three lines without a cycle moving, then only the push.** A start or an end that keeps failing (`gh` logged out) would
  otherwise be asked for every 20 minutes for good.
- **A loop drops the lead's scope and parts sections.** It picks its own work and confirms no scope, and the rules would not
  fit the hook limit with them.
- **A finished review tells a standing session to carry on**, not to call `done`.
- **The loop section overrides one clause of `## Standing session`** (wait for the next ask) instead of repeating the rest.
