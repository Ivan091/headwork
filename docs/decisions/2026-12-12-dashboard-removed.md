# 2026-12-12: the web dashboard is removed

Epic #659. Children: #660 moved the shared op layer to `ops/actions.rs`, #661 removed the server and what was wired to it, #662 (this change) retired the docs. The analysis is the plan of 2026-12-12 (ticket #659 outputs).

## Decision

headwork has no web dashboard. The console (`headwork console`, also through the Claude app with Remote Control on the phone) and the CLI are the front ends; `AskUserQuestion`, `PushNotification`, wmux pane titles and blocked states tell the user what needs them.

## Why

- **Usage.** 57 page writes from 2026-12-01 to 2026-12-11 (mostly analyze and mark read), none after the console arrived on 2026-12-11. The console made 69 writes in its first two days.
- **Parity.** Every console write tool runs the dashboard's own op; `mcp_console::parity` maps each action to a console tool and a CLI command. The page added nothing the console could not do, except a few user-only buttons the CLI also has.
- **Cost.** About 13.7k lines of dashboard-only Rust (5.9% of the workspace), about 18.2k lines of JS, CSS and vendored Cytoscape and fcose, a token, the guard rule `worker-dash-write` with its `HEADWORK_HOME` carve-outs, a tick stage, a `doctor` check, a restart daemon kind and the Tailscale admission rules. Dashboard paths touched 14% of the commits since 2026-11-01.
- **Market scan** (16 tools, 2026-12-12). A kanban web board is the least durable form: Vibe Kanban's company shut down on 2026-04-10 and Crystal was folded into Nimbalyst. The labs' own apps show session lists, not boards. The common pattern is chat or pull request steering plus a phone push on "finished" or "needs you", which headwork already has. The tools that look like replacements (Conductor, Nimbalyst, the Codex app) replace headwork whole.

## What replaced each view

| Dashboard view | Now |
|---|---|
| Live agent graph with replay | `headwork graph [--json] [--at T]`, `headwork log`; no picture (the command was deleted later: `2026-12-25-graph-command-deleted.md`) |
| Kanban board, epic colours | `backlog list`, `board`, `status`, `limit` |
| Ticket panel | `backlog show <id>`, the console's `item_show` |
| Backlog tab (ideas, Go, Analyze, Start, Cancel) | `backlog list`, `add`, `edit --go on`, `analyze`, `start`, `cancel` and the console's `backlog_*` tools |
| History tab with filters and search | `backlog list --status done --json`, filtered by the reader; no date or text filter |
| Machine panel (gates, consoles, park, dispatch) | `board`, `gate status`, `doctor`, `usage`, `dispatch`, `park`, `resume` |
| Answer, close, drop, clean, reap buttons | the console's `answer`, `task_close`, `task_drop`, `clean`, `reap` tools; `headwork answer`, `close`, `clean`, `reap` |
| Phone view over Tailscale | the console in the Claude app (Remote Control) plus push notifications; `headwork snapshot` |
| Snapshot download | `headwork snapshot` |
| Unread-result marks and buttons | `backlog read`, `backlog unread`, the console's `backlog_read` |
| Item order by drag | the console's `backlog_order` (no CLI command) |

User-only actions stay the user's: go is the analyzer grill's Go pick or `headwork backlog edit <id> --go on`; park, resume and the dispatch pause are typed `headwork park`, `resume` and `dispatch pause|resume` (in the console pane with `! headwork ...`). A console path that runs them on a recorded `AskUserQuestion` pick can be added later if typing chafes.

## What was dropped

- The graph picture and its replay slider, the visual board with drag ordering, the history search, one-click user-only buttons, the phone browser view.
- The `http://127.0.0.1:<port>/#item=N` links in `backlog show` and the `view:` URLs of outputs.
- The `[dash]` config table (a retired key, ignored with a note), the dash token files, the `dash` tick stage, `DaemonKind::Dash`, the `dash` doctor check, the sandbox `dash` carve-outs.

## Reversible

The code stays in git history before the merge of #661; restoring the page means reverting it.
