# 2026-12-09: The console, an on-demand session for steering headwork

Superseded in part by `2026-12-11-console-haiku-forwarder.md` (the model, the open reading and the config edit steps) and by `2026-12-10-several-consoles.md`: consoles are no longer one at a time, and `--project` can run one in a main checkout.

Backlog #90. With the orchestrator gone (`2026-12-08-remove-orchestrator.md`), the user steers headwork from the
dashboard or by typing CLI commands. Two gaps remained: the dashboard can be unreachable (tick down, port taken, phone off
the tailnet), and a change of many steps takes many clicks. `headwork console` opens a Claude session with the headwork
tools for those moments. It is a tool the user opens, not a coordinator: no worker reports to it, nothing is pushed to it,
and it acts only on the user's words.

- **Name.** `console`: a session you type in to steer headwork. The word was free (no subcommand, role or actor) and does
  not clash with the retired `orchestrator` and `root`, which keep parsing as before.
- **Store.** A `sessions` row with role `console` and no task. Migration 0056 rebuilds `sessions`, `usage` and
  `usage_daily` so their role CHECK lists allow `console`; `orchestrator` and every older word stay allowed, so stored
  rows read as before. The `sessions` rebuild runs with foreign keys off (`REBUILDS`), as `asks` and `screen_samples`
  point at it. New words: `Role::Console`, `Actor::Console`, `UsageRole::Console`; the console's backlog moves count as
  the user's (`BacklogActor::User`), since it acts on their words, while the event log says `console`.
- **Start.** In a host pane, in the workspace `headwork console`, by default; `--here` runs it in the current terminal
  (a host that is down, an ssh shell). `claude --remote-control`, Sonnet at effort medium (routine work under the model
  ladder), cwd `<home>/console/` (no repository: no project hook or `CLAUDE.md` applies, and it holds no task folder, so
  `restart` never waits on it). The session's role variable says `console`. `--continue` resumes the last console
  conversation by its recorded session id.
- **One at a time.** A live console (its row not ended and its launcher alive) is focused (`TerminalHost::focus`: cmux
  `workspace.select` and `surface.focus`, tried; wmux `select-workspace` and `focus-surface`, and Zellij `action
  focus-pane-id`, not tried) or, with `--here`, named; no second one starts. A row whose launcher is gone is marked ended.
- **Tickets only.** The console has no free `spawn`: every task starts from a backlog item (`backlog_start`,
  `backlog_analyze`), so its plan, flags and review level come from the item, as on the dashboard.
- **No park tools.** No `park`, `resume`, `update` or `restart` tool: the user types them in the console's pane as
  `! headwork park`. Park and resume leave the console out: it is not asked for a recap, not closed, not reopened, so it
  can never hold up an update. It writes no recap.
- **Tools are the dashboard's ops.** Every console write calls the op of the matching dashboard route (`dash_write`,
  `dash_actions`) with the actor `console`, so the two cannot drift; a parity test maps every dashboard write route to a
  console tool or a named exclusion. `answer` is for the asks the tick raised, after the user's pick in the console's own
  `AskUserQuestion`.
- **Config edits after a go.** The console may edit the scratchpad and `<home>/config.toml`, nothing else
  (`console-edit`). A config edit gets an `AskUserQuestion` first and `headwork config check` after; a failing check is
  put back from the copy the console took. The hook also keeps the pre-edit file as `config.toml.console-backup`.
- **Guard.** `console-edit`, `console-git` (git writes, `gh pr create|merge`, delivery skills), `console-build` (build
  tools, heavy commands, `headwork gate run`), `console-delivery` (projects' deliver and worktree scripts) and
  `console-admin` (the admin CLI and the CLI forms of its tools; the refusal names the tool). All five are enforced.
  Reading stays open. A worker's `SendMessage` to `console` or `headwork` is refused (`message-unsent`): the console is not
  a channel.
- **Fail closed.** `console-admin` lets the console run only read-only headwork subcommands: `board`, `status`, `graph`,
  `log`, `digest`, `jobs`, `shadow-report`, `doctor`, `snapshot`, `release-notes`, `wait`, `recap <name>`, `review show`,
  `backlog` reads, `config check|show|reference`, `flow check`, `migrate list|show|check`, `usage` without `--backfill`,
  `leftovers` without `clear`, `gate status`, `rule test`, `restore` without a copy, `reap|clean --dry-run` and `dash
  --tailnet`. Every other subcommand, one added later included, is refused. The same rules run on its PowerShell lines,
  Read of a dashboard token file and dashboard write routes.
- **A live session on the machine.** The console counts in `live_session_pids()`, so in `[watch] many_sessions` and in the
  room for go-starts and analyses, on purpose: it is a real Claude session. A console row with no recorded launcher is
  dead; `--here` records its launcher before it starts `claude` and ends the row on any start failure.
- **Dashboard.** `POST /api/console` (`{}`) calls the same op and answers `{outcome: opened|focused|running}`; the Machine
  panel shows the console with an Open console (Focus console while one runs) button. A host that is down is a 500 shown
  under the button.
- **One task.** The user picked one pull request over a split into three (session and read tools, write tools, dashboard
  button).
