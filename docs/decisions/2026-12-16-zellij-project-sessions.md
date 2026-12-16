# 2026-12-16: Zellij project sessions, one tab per task, behind `zellij_sessions`

Date: 2026-12-16. Backlog #790. The research and live probes are in the item's plan output.

## Decision

- **Opt-in key.** `[machine] zellij_sessions = "task" | "project"`, default `"task"` (one session per workspace, as
  before). No migration note: the key is optional and the default unchanged; the user flips it in `config.toml` after a
  trial.
- **Trait.** `TerminalHost::ensure_workspace_in(group, title, cwd)`, defaulting to `ensure_workspace(title, cwd)`, so
  wmux, cmux and the fake host behave as before. `place::workspace_for` passes the task's project for leads and plain
  tasks; console and desk call `ensure_workspace` and keep sessions of their own.
- **Ids.** A tab workspace is `<session>#<tab_id>`; surfaces stay `<session>:<n>`. An id without `#` still names a whole
  session, so sessions recorded before the flip keep working and the flip needs no park. `workspaces` lists every live
  session whole and, with project sessions, each of its tabs.
- **Hidden client.** A session with no client attached prints a tab id for `new-tab` and makes nothing, so headwork makes
  the tab under a client of its own: `zellij attach <project>` with `CREATE_NO_WINDOW` (and outside the caller's Job
  Object when allowed), waited for in `list-clients` for at most 5 s, ended right after `new-tab`.
- **Verified.** Every `new-tab` id is checked in `list-tabs`; one retry, then a session of its own named after the task,
  with a note. macOS has no hidden client and always falls back.
- **Leads.** A lead gets a tab; its parts and helpers open as panes in it; its release closes the tab
  (`close-tab-by-id`). A session whose last tab closes ends by itself.
- **Blocked.** `show_blocked` also renames the task's tab to `<title> · needs you`, `clear_blocked` restores it, so the tab
  bar shows which task waits.
- **Per tab.** `surfaces`, `layout` and `split` read only the panes of the workspace's tab, since the layout code assumes
  one tab's geometry.
