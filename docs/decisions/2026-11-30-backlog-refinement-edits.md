# 2026-11-30: refinement edits reuse notes and the existing edit

Backlog #318, child of epic #315.

1. `backlog edit --parent` and `--project` already existed; the gap was a guard on the project. A project change is now refused
   for an item with a live task and for an epic that has an epic branch. Epic children of other projects stay legal (the runner
   skips them), so no same-project rule joins an item to its epic.
2. Related items (see also, duplicate) are note lines on both items, not a table: no store migration, and the export and import
   carry them. The cost is that a link is text, not queryable by id; #319's detector can read the `See also #N` lines.
3. A duplicate link does not close or cancel anything: the user decides that.
