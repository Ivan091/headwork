# 2026-12-19: Tab and workspace titles are shorter (#898)

#878 shortened the pane title only. `place::workspace_title` now returns `title::shown_of` (the newest session's `rc_name`, else `shown_for_new`) for a lead and for a plain task in `workspaces` mode; a part and `panes`/`tabs` mode keep the project's name. A lead's part tabs keep `[leads] part_title`.

- **Shown name, not the template.** The `[layout] title` template is not used and there is no new setting: the workspace title is a lookup key and must stay stable.
- **Every host and mode.** Zellij project tabs, Zellij task-mode session names and wmux workspace titles all take the title from `workspace_title`, so all three shorten. `me-sim-i896-knife-cut-pixel-reveal` becomes `i896-knife-cut-pixel-reveal`; a clash with another project's live slug shows `<project>-<slug>`. `· needs you` is stripped before every compare and needs no change.
- **Lookups accept both names.** `workspace_for` first reuses the newest recorded workspace of the task's sessions when it is still open and titled with the shown or the full name (so a task started between #878 and this change does not open a second tab on resume); a recorded workspace with another title is not reused. `lead_workspace` tries the recorded id, then a workspace titled with the lead's shown or full name.
- **Open tabs are left alone.** No re-titling on the tick and no new host rename operation. A task started before #878 has `rc_name` equal to its full name, so it keeps its long title by construction.
- No migration note and no doctor check: new spawns only.
