# 2026-12-28: dead Zellij tabs are closed before a launch (#1066)

When the last program of a tab ends by itself with no client attached, Zellij 0.46.2 often keeps the tab with only its bar
plugins and refuses every new pane (measured on Windows: 14 of 19 tries). headwork checked only that the tab or session
exists.

- `ensure_workspace` and the tab lookup of `ensure_workspace_in` and `ensure_control_tab` reuse a session or tab only when
  it holds a terminal pane, at the cost of one `list-panes` call for each reuse.
- A session or tab is ended or closed only after Zellij has answered for 5 s that it holds no terminal; a failed or late
  listing changes nothing. A session with a terminal in any tab is never ended.
- A task's recorded workspace with no surface is not resumed into directly: it is ensured again. What `refused` rejects
  is unchanged.
- Left as they were: the 120 s wait after a failed start, and no match on Zellij's error text.
- Not covered: a part or helper opens in its lead's recorded tab without this look. It never creates a workspace, so it
  fails there until the lead is resumed.
