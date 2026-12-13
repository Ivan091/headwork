# PreToolUse drops Read; DaemonKind collapsed (2026-12-13)

Read joined the PreToolUse matcher only for the guard rule `worker-dash-write`, which went with the dashboard
(`2026-12-12-dashboard-removed.md`). `check_tool` has allowed every Read since, so each Read started `headwork.exe` for
nothing. Read leaves the matcher, `ToolCall::Read` is removed (a Read would be `ToolCall::Other`), and a migration note
tells machines the plugin files change.

`DaemonKind` had one variant, `Tick`, once the dashboard daemon went. The enum is removed; `Daemon` keeps its `pid`
and a restart prints `tick`. `restart --json` loses the `kind` field; nothing read it.
