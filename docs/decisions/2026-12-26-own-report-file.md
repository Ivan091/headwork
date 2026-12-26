# 2026-12-26: a granted file is not always the file of the task's own report

Item 1030. The epic runner grants every `explore` child the epic's plan file, and headwork read the same `Writes:` line as
the file of the child's report. Reports went over the plan, and at `done` the plan was stored as the child's report and hid
the real one.

## Decisions (the user's)

- One rule (`ops::outputs::granted_file`): the plan of the item's epic, another item's text output and this item's non-report
  output are never the report's file; the report goes to `<home>/reports/`. Briefs and write access stay as they are.
- At `done`, an edited epic plan is stored as a new version on the epic; an unchanged one is not stored.
- A file whose last text came from another item or kind is copied to `output-backups` before it is written, also for an
  explicit path.
- The reports already hidden stay as they are.

## Choices

1. **Owners are read from current outputs, not from `output_exports`.** For a file already hit by this fault the export row
   names the wrong owner. The row is used only to decide the backup.
2. **A plan with no path counts as unchanged.** A plan kept only in the home is stored without a path, so `done` also
   compares the file with the epic's current outputs that have none; otherwise every child would store it again.
