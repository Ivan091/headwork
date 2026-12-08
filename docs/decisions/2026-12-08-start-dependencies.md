# Start the dependencies of a waiting item (2026-12-08)

Backlog #517. A card showed only `waits for #12`, the ticket showed each dependency's raw status, and no button started a
dependency. The grill chose the ready frontier, Analyze for an idea, Start epic for an epic child, and a ticket block plus a
card chip with no card button.

- `core::backlog::dep_action(facts) -> DepState { label, action, skip }` is the table of `docs/backlog.md`, section 11, "Starting
  the dependencies". `DepAction` is Analyze, Start, Approve, Retry, `StartEpic(id)` or Resume. An idea never analyzed gets
  Analyze, never Start now. An epic child whose epic has not started gets `StartEpic`; a child of a started epic gets no action
  (#512). A paused dependency and one with a future `not_before` carry a `skip` reason and are never in the default selection.
- `core::backlog::dep_frontier(item, items)` is the transitive not-done dependencies that wait for nothing open themselves; it
  crosses projects and epics, and a cancelled dependency is a leaf. A proptest checks that it never holds an item that waits.
- `DepLabel` (cards) and the ticket's `ItemRef` carry `label`, `action` and `skip`; the item view carries `frontier`. The server
  fills them (`ops::dep_view`) from the same marks as the board, so the page never offers an action the op refuses.
- `ops::backlog::start_deps(item, ids)` runs each chosen dependency on its own through `analyze`, `start_or_approve`,
  `resume_backlog::retry`, `start` of the epic and, for an explicitly chosen paused one, `unblock`. Two children of one epic
  start the epic once. Without `ids` it runs the frontier minus the paused and the held; with `ids` an id off the frontier is
  refused before anything runs, and a held one is refused in its result.
- Route `POST /api/items/<id>/start-deps {ids?}` (a new `ItemVerb`) answers `results` per dependency, 200 when at least one
  started and 409 when none did. CLI `headwork backlog start-deps <id> [--only <ids>] [--json]`. No MCP tool: the orchestrator
  starts items one by one.
- The planned card's chip names the states, `waits for #12 (in progress)` or `waits for 3 (1 working, 2 idea)`, with one
  tooltip line per dependency. The paused or held dependency's checkbox is unchecked and disabled with the reason shown, so a
  paused one is resumed only by its own Resume button, the CLI `--only`, or an explicit id.
