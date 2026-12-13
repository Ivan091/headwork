# Analysis goes by default (backlog #679)

Date: 2026-12-13. Supersedes the `Go` ask of `2026-12-03-analyzer-grill.md`; `2026-12-04-auto-start-after-go.md` still
describes what a Go does.

## Decision

A finished analysis starts the item (its task, or its epic's runner) without a final `Go` / `Park` / `Drop` ask.
`analysis_finish` decides, in this order:

1. the user's recorded pick (Go, Park, Drop), as the hook records it from an analyzer that still asks;
2. a park request: the event `analysis-park-requested`, logged by the user's `backlog later` on an item under analysis with
   its analyzer live, or by `backlog analyze --park`;
3. the analyzer's optional `park` argument: the user's words, quoted and not empty;
4. else Go.

A verdict `reject` with none of them stays in Review (blocked `decision`, note `analysis ready: reject`). A recorded Go
with `reject` is still refused. Drop stays the user's (`backlog cancel`); the analyzer cannot drop.

The guard row that lets the analyzer unblock its item reads the fact `go_default`: true unless the newest pick since the
analyze move is Park or Drop, or a park request was logged in that window. The refusal is `ParkRequested`.

## Why

- Park is the conservative, reversible direction (`backlog start` starts the item from the backlog), so an analyzer's own
  claim that the user said to park is allowed and logged with `by: analyzer` and the words. Go needs no claim: it is the
  default.
- A `reject` is the analyzer saying the item is not worth doing; starting it would contradict that, and dropping it is the
  user's call, so it waits in Review, and `digest` lists it.
- No risk gate at the analysis. What stands downstream is unchanged: Allow asks for user-only commands, review and merge
  levels, the WIP limits, the dispatch pause (a go under a pause is only recorded), start holds, the epic churn cap.
- Analyzers spawned before the switch still ask `Go`: the hook keeps recording the question (`record_grill`,
  `GoQuestion`), and a recorded pick is honoured first.

## Consequences

- `ops::analysis::finish` has no `grill-unasked` refusal.
- `## Answers` and the plan output's `meta` record how the outcome came about (`Pick: go (default)`,
  `Pick: park ("<words>", the analyzer)`, `Pick: park (requested by the user)`, `Pick: park`).
- No store migration; the new event is an ordinary event row.
