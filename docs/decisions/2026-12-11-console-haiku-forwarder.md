# 2026-12-11: The console runs on Haiku in auto mode as a forwarder

Backlog #629. Supersedes the Sonnet line of `2026-12-09-console-session.md` ("Start") and its "Reading stays open" and
"Config edits after a go" lines.

The console launched on Sonnet in permission mode default with every built-in tool and every MCP server, and a resume
outside headwork (the Claude app, Remote Control, `/model`) fell back to the user's settings model, Opus. It ran shell
commands, read files and sent files, which is not a steering job.

- **Model and mode.** Haiku at effort medium, permission mode auto, recorded as the session's mode. `[console] model` and
  `effort` in `config.toml` override the built-in default (validated by `config check`, listed in `docs/reference.md`);
  `--model` and `--effort` override the config; the dashboard's New console uses the config.
- **Pinned across resumes.** Each launch writes `<home>/console/.claude/settings.json` (model, `permissions.defaultMode`
  `auto`): a project's settings beat the user's. A `--project` console cannot take a file in the checkout, so it gets the
  same through `--settings <home>/console/settings.json`.
- **Forward only.** `--tools AskUserQuestion`, `--strict-mcp-config` with a `--mcp-config` naming only `headwork mcp`,
  `--allowedTools mcp__headwork__*`, `ENABLE_TOOL_SEARCH=false`. Checked with `claude -p`: under `--strict-mcp-config` the
  plugin's server is not loaded (its hooks still are), so the console's own config file is needed, and the server's tools are
  named `mcp__headwork__<tool>`; no claude.ai connector, chrome-devtools or other server loads, so
  `ENABLE_CLAUDEAI_MCP_SERVERS` is not needed. Reading is no longer open: the guard's five rules stay as a second layer.
- **Config edits are tools.** `config_show` and `config_edit` hold the backup, the check and the rollback in code instead
  of steps Haiku must remember. `old_text` must occur exactly once.
- **Reads the shell gave.** `recap_show` and `review_show`. The first is not called `recap`: that is the worker's write
  tool, and a console is refused the worker's tools by name. `doctor`, `snapshot`, `leftovers` and `gate status` stay the
  user's, typed as `! headwork ...`.
- **Rules.** `rules/console.md` is short and literal: forward the user's words to the tools, ask with `AskUserQuestion`
  before a drop, a cancel, a forced close and a config edit.
