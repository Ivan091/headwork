# 2026-12-01: Agents read and write the ticket (P6 of epic #306)

Choices taken:

- **"Linked" means an explicit item at spawn** (`--backlog <id>`, the `backlog` field of `spawn`, or an epic runner spawn).
  Every task gets an automatic item after its spawn, so judging by the final link would make `explore-no-report` vacuous;
  an exploration with no explicit item keeps needing `Writes:`.
- **The explorer stores its own report.** `done` still stores a `Writes:` file, but a linked exploration without one stores
  the report itself with `item_output_add` (kind `report`, `body`). Headwork exports it to
  the brief's `Writes:` file, else `<first brief_writable root>/reports/<id>-<slug of the title>.md`, by giving the row
  that path (decided in `outputs::explorer_report_path`). Other titles get their own file; the same title is a new
  version. No root: the report stays on the ticket only.
- **SessionStart adds one line**, not a dump: the item (and its epic) and `item_show`. Several items list all ids.
- **Analyzer and re-plan briefs keep their `Writes:` plan file** (the analyzer's `analysis_finish` writes the fixed
  headings into it and stores it as a `plan` output); they now name the item id and `item_show` as the place to read, and
  the re-plan explorer stores its plan file as a `plan` output on the epic.
- **No migration.**
