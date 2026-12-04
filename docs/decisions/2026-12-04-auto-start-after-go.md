# 2026-12-04: a Go at the grill starts the item

Backlog #387 (flow audit 2026-12-02, section 6, item 3; `docs/backlog.md`, section 15, "The grill"). Until now a Go left
the analyzed item blocked `decision` in Review for the user's start, a second step for a decision the user had already
made at the grill (`docs/decisions/2026-12-03-analyzer-grill.md`, answer 1). Now `analysis_finish` starts it.

The choices taken here:

- **The recorded pick is the go, not a tool argument.** The item asked for `analysis_finish` with `go: true`; it was
  written before the grill existed. Since #386 the user's pick is recorded from the hook, and the analyzer's claim never
  counts, so an extra `go` argument would only add a way to disagree with the record. A recorded Go starts the item; there
  is no Go that leaves it in Review.
- **The analysis block stays, for an instant.** "Skips the decision block" is read as "never waits in Review": the block
  is still written, then left in the same transaction (`Store::finish_analysis`), exactly as Park and Drop do. The block's
  `backlog-moved` event of kind `analysis` is what makes an item analyzed, and the start of an analyzed item needs it.
- **The F1 guard relaxes only for a recorded Go.** A new grill row lets the analyzer (`Worker` `via grill`, its own
  analysis block, no live task) unblock the item back to its status before the block, and only when the fact
  `MoveFacts::grill_go` holds: the acting task's newest `analysis-picked` on the item since its analyze move is Go. The
  store reads it inside the move's own transaction (`grill::picked`), so no caller can pass it in. Without it the move is
  `GoNotPicked`. The user's and the orchestrator's start from Review are unchanged.
- **headwork spawns, not the analyzer.** The start after the move runs as `Actor::Hook` (a backlog `Headwork` actor): a
  worker may link no task but its own, and the act carries out a fact headwork recorded. It is the user's start from
  Review (`ops::backlog::unblock`) step for step: a plain item's task from its stored plan (`spawn_planned`, with the flag
  table of #367 for every flag the plan leaves out), an epic's queue pump.
- **An epic's runner waits for the analyzer's close.** The epic runner holds an epic while a live task records it
  (`explorer_live`); the analyzer is such a task and could still edit the plan. So the pump in `analysis_finish` starts
  nothing for an epic, and the children start at the pump that follows the analyzer's `done`, a few calls later. The rule
  and the `next` text tell the analyzer so.
- **A failed start never fails the call.** The item has already moved, so a retry of `analysis_finish` would be refused.
  The failure is returned in `start_failed` and `next`: a plain item stays `in_progress` with no task, and `backlog start`
  spawns its task; an epic's children start at the next pump.
