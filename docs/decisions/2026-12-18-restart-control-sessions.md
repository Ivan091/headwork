# 2026-12-18: restart and close desks, consoles and the control session

Backlog item #826. "Respawn desk" could only call `desk_open`, which added a desk in `headwork-control` and left the old one in a legacy session.

## Decision

- `headwork desk|console --restart [NAME] [--fresh]` ends one live session (`/exit`, then a kill of the launcher after 45 s) and opens it again in a tab with the same title, continuing its conversation through the hidden `--continue-session <id>` (`--fresh` starts a new one). `--close [NAME]` ends it and opens nothing. `NAME` is a tab title or session id; none means the caller, else the newest.
- A session is ended by the exit ladder, then a kill of its launcher when it stays (never when this process runs under it); it is marked ended only when it is gone, so a restart never opens a second Claude on a live conversation. Restarts use the configured model and effort.
- `headwork control restart` ends every live desk and console, ends the host's control sessions (`headwork-control` and the sessions of the workspaces `headwork desk` and `headwork console`, passed in by the caller) through `TerminalHost::end_control_sessions`, and opens each session again, so ones in the legacy sessions move into `headwork-control`. Task sessions are never touched.
- MCP tools `desk_restart`, `console_restart`, `desk_close`, `console_close`, `control_restart`.
- All of them run detached with no surface variables (`ops::control::start_detached`, log `<home>/control.log`), so a session that restarts itself survives.
- The web dashboard was removed on 2026-12-12 (`2026-12-12-dashboard-removed.md`), so the restart button the brief asked for is not built; the commands and tools are the front end.
- No migration note: nothing a pull does not carry changes.
