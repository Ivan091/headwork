# 2026-11-29: the board's idea-flow columns (idea flow F5)

Phase F5 of the idea flow (`S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, section 1 and the user's answers Q1 to
Q6; backlog #252) turns the board's columns into the stages an item passes, with the Review panel and its buttons
(`docs/history/dashboard.md`, sections 7a and 7b). It supersedes `2026-11-28-kanban-analysis-column.md`: the derived Analysis column,
`core::kanban::needs_analysis` and the `analyzed:` note convention are gone. Choices the proposal left open:

- **No stored stage.** A card's column is told from facts the store already holds: in progress under its analyzer
  (Analyzing), blocked `decision` (Review), in progress otherwise or a not yet begun child of a started epic (In progress,
  group Planned), other blocks (Blocked). `core::kanban::build` stays pure: the two facts that need the event log (this
  item's linked task is its analyzer; this block is an analysis) come in as `Marks`, read by `ops::kanban` with
  `Store::is_analyzer` and `Store::analysis_blocked`. No migration.
- **The Backlog and Done / cancelled columns stay.** The Backlog tab (F4) and the History tab (F7) are other phases; until
  they land the board keeps both columns so no open or finished item disappears from the page. F4 and F7 remove them.
- **Planned means a started epic's idle children.** A child in `backlog` or blocked `depends` whose epic is in progress
  is a Planned card of In progress; one blocked `dep_cancelled` is Blocked, because it needs the user. The children of an
  epic that is not started (an analysis under way, or in Review) stay in Backlog, and the epic is one card in its own column
  while it is analyzed and reviewed.
- **Review holds every decision block**, told apart by the `analysis_ready` flag and the chip: the analysis block gets Start,
  Later and Re-analyze; another decision (a worker's, the runner's churn block) gets Unblock and Re-analyze, since the start
  route's "unblock of an analysis" would not apply to it.
- **The panel reads one new route, `GET /api/items/<id>/analysis`.** It takes the plan file's path only from the stored brief
  of the analyzer (the newest `analyze` move's task, `Store::analyzer_task`), never from the request, and cuts the text at
  256 KiB. The fixed sections are read by `core::backlog::plan_view`, next to the code that writes them.
- **Buttons need the token.** They are hidden when the page has none (`headworkCanWrite()`), and every write goes through
  `headworkWrite`; `kanban.js` itself never builds a `fetch` with a method. Start confirms with the children count, verdict
  and estimate. Re-analyze sends the note and the non-empty answers as F3's `reanalyze` body takes them.
- **Retry on Blocked** is offered for `task_lost` and `partial` only, the reasons `retry_refusal` accepts for a plain item;
  the server still decides (a refusal is shown on the card).
