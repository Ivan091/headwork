# The analysis file is always home-local

Date: 2026-12-11. Backlog item #597. Since 241be18d (v2026.12.6) `ops::epic::notes_file` returns `<home>/<dir>/<id>-<words>.md`
whatever `[hooks] brief_writable` holds, so `backlog analyze` and Re-analyze never read it and are not refused without a root.

- An analysis or epic plan file is `<home>/ideas/<id>-<words>.md` (the legacy `<home>/epics/` file for an epic P4 spun up),
  never committed or pushed. The ticket's `plan` output holds the analysis.
- `NotesFile.exported` and every branch that read it are removed: `notes_file` and `analysis_file` return the path,
  `AnalysisBrief.exported` is gone (the brief always says the file is never committed), and `spawn_planned` points a started
  task at the `plan` output, never at a file.
- `[hooks] brief_writable` only adds an export folder for `item_output_add` outputs and the explorers' report paths.
- Supersedes the wording in `2026-12-05-retry-from-task-brief.md` that Re-analyze needs `[hooks] brief_writable`.
- Behavior is unchanged; docs, help text and dead code only.
