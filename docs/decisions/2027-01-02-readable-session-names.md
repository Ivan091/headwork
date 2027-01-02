# 2027-01-02: Sessions are named by item number and readable title (#1185)

A session's name was a slug cut to 4 words and 32 characters, cut again by the sidebar, and shown on both of the
sidebar's lines. The user accepted the change on 2027-01-02, with the go for the frozen area Surfaces.

- **Name.** A task that works on one backlog item is shown as `<id> <title>`, at most 40 characters: `a<id>` for an
  analysis (a task of kind `explore` that is the item's analyzer, or whose item belongs to no epic; an epic child's own
  task gets no letter and the line of a build), `r<id>` for the part `review`, `<id> <part>: <title>` for any other part, on the
  lead's item. The title loses quotes, backticks, brackets, `/` and unsafe characters, and is shortened at `; `, `: `,
  `, ` or ` (` that keeps at least 10 characters, else at a word, without trailing filler words, ending in `…`.
- **Fixed for the session's life.** It is also the `SendMessage` address. It is stored in `sessions.rc_name` at spawn;
  running and parked sessions keep theirs. No store migration.
- **Replaces, in `2026-12-19-short-session-names.md`,** the shown name of a task with an item. Slugs, branches,
  worktrees and the rule for a task with no item stay. `find_task` also takes the shown name.
- **Replaces, in `2026-12-19-short-tab-titles.md`,** the workspace title of such a task: the readable name in the
  `project` and `one` modes. With `zellij_sessions = "task"` the title names a Zellij session, where spaces would become
  `-`, so it stays the slug. In `one` mode an item's tab drops the `<project>/` prefix. Lookups accept the new name, the
  older `<project>/<slug>`, the slug and the full task name.
- **Second line.** The sidebar's `task` field carries project, stage and pull request or epic instead of the name
  (`docs/zellij.md`, "Sidebar"). The tick sends it again when it changed.
- **Agents' titles.** `backlog_add`, `plan_add` and `analysis_finish` refuse a worker's title over 34 characters. The
  user's titles keep the limit of 70.
- **File names.** The eval home names its scripts and dialog files after a session, so spaces and the characters a file
  name refuses (a part's `:`) become `-` there.
