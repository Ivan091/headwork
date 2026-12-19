# 2026-12-18: every session loads the plugin from files the binary wrote

Epic #833, child 2. The plugin sources in `plugin/` are embedded in the binary (`include_str!`). Before every start of
`claude` (a task launch, the console and the desk, a helper tab that starts a fresh `claude`) headwork renders them with
its own absolute program path in place of `${HEADWORK_EXE:-true}` and `${HEADWORK_EXE:-headwork}`, writes them to
`<home>/plugin/` (a temp file in the same folder, then a rename, and only when the bytes differ), exports
`HEADWORK_PLUGIN_DIR` and passes `--plugin-dir <home>/plugin`. This returns to the 2026-11-13 choice
(`docs/history/decisions.md`, "The plugin is loaded per session with `--plugin-dir`") and replaces the 2026-11-14 install as a
local marketplace on the main checkout. Hooks and the MCP server no longer depend on the checkout's branch, and an
unmanaged session no longer starts `headwork mcp`, which opens the store.

While `~/.claude/settings.json` still enables `headwork@headwork` the flag is left out, so nothing loads twice; `doctor`
warns `plugin-machine-wide` and names the migration note `2026-12-18-plugin-per-session`, whose `user` step removes
the two settings keys. The guard rule `claude-plugin-dir` (enforced) refuses a `claude` session started from a managed
session without `--plugin-dir`; `claude --version`, `claude mcp ...` and the other subcommands that start no session
pass. The no-plugin path goes: `hooks.plugin_dir` is a retired key, the launcher no longer reports `session-started`
(the plugin's `SessionStart` hook does), spawn no longer appends the rules to the brief, and doctor drops `plugin-twice`,
the marketplace checks and `claude plugin list`. Sessions started before an update keep the old hooks until park and
resume.
