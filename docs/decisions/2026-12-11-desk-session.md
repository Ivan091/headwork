# The desk: a third session role (#630)

## Decision

`headwork desk` opens a general session with no task and no worktree, beside the worker and the console. #629 (PR #431)
made the console a Haiku forwarder with `--tools AskUserQuestion`, so the general work it used to do (event logs with
`wevtutil`, `reg query`, grepping projects, writing files) needed a home. The desk is that home.

The user's picks:

- **Opus at high effort** by default; `[desk] model` and `effort` in `config.toml`, then `--model` and `--effort`, override it.
- **The console's tool set** from headwork's MCP server (reads, `backlog_*`, `task_*`, `queue`, `answer`, `clean`, `reap`,
  `review_reopen`, `recap_show`, `review_show`, `config_show`, `config_edit`), logged as actor `desk`. Every built-in tool,
  the plugin and the user's own MCP servers come too (no `--tools`, no `--strict-mcp-config`, tool search on).
- **No project edits.** Edit and Write inside a configured project's main checkout or a task or helper worktree are refused
  (`desk-edit`), so a project change becomes a backlog item (`backlog_add`). Git writes, builds and gates, and delivery
  scripts in a project are refused too (`desk-git`, `desk-build`, `desk-delivery`), and the user-only commands
  (`desk-admin`, reusing the console's fail-closed CLI list).
- **Left out of park and resume**, like the console: no task folder and no recap; `headwork desk --continue` reopens it.
- **One task**, with a store migration (`0063_desk_role.sql` adds `'desk'` to the role CHECKs of `sessions`, `usage` and
  `usage_daily`).

## Choices the design left open

- One launcher: `ops/console.rs` is generalized over a `Profile` (role, name, command, workspace, folder, prompts) and
  `ConsoleStart` gains a `role` (default console), so the console's names, argv and tests are unchanged.
- The pin file is `<home>/desk/.claude/settings.json` with `model`, `effortLevel` and `permissions.defaultMode: "auto"`;
  a `--project` desk gets the same through `--settings <home>/desk/settings.json`, never a file in the checkout.
- headwork's MCP server reaches a desk through the plugin, as it does a worker's; the desk writes no `mcp.json`.
- The guard's folders come from the hook: every configured project's main checkout plus every recorded worktree (task and
  helper). The git, build and `gh pr` rules apply where the command runs (the working folder followed through `cd`, or
  `git -C`); a folder the guard cannot tell counts as a project's. The delivery-script rule and the delivery skills
  (`commit`, `push`, `create-pr`, `contribute`, `ship`) are refused where they would act on a project.
- The stop rule's plain-question check applies to the desk: it is a working session, not a forwarder.
- `headwork status` lists no console today and lists no desk; `board` (text and JSON), `doctor` and the dashboard's Machine
  panel list live desks.
