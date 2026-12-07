# CLI fallback for report and recap (#461)

- The fallback runs the MCP server's own `report` and `recap` through `Server::run_tool` instead of a second
  implementation, so the role check, the store writes and the replies stay one code path. The role comes from the store
  by `HEADWORK_SESSION` (`Identity::resolve`); over a sandbox home the caller is the user and the commands refuse, as every
  CLI command does (only `mcp --serve` resolves a sandbox session).
- `recap --write <text>` stores the caller's own recap; `-` reads the text from standard input, so a long recap needs no
  shell quoting. `recap <name>` still shows a task's newest recap.
- `done` has no CLI form: `close <own task>` is the checked close but skips the done-time review and `done_check`, so the
  unreachable-server text names only `report` and `recap`, and `close <own>` stays as the guard already allowed it.
- The Bash guard gets no row: neither word is an admin command, and the CLI acts on the caller's own task only.
