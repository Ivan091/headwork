# 2026-12-04: the role comes from the store, and worker-admin is enforced

Backlog #458 (#456 M2; `S:/Code/notes/ideas/headwork-mcp-vs-cli.md`, section 7, item 2; audit G7 of 2026-11-22). The MCP
server and the CLI took the caller's role from `HEADWORK_ROLE`, which any shell of a session can change, so a worker
could pipe JSON-RPC into `HEADWORK_ROLE=orchestrator headwork mcp --serve` and get `spawn`, `close` and `update`.

- **Role.** `Identity::resolve` (`ops/mcp.rs`) reads only `HEADWORK_SESSION` and takes the role from that session's
  row in the store, which the launcher writes before `claude` starts. `HEADWORK_ROLE` is never read; the launcher still
  sets it, for older binaries. A session the store does not know gets no role: the MCP server lists no tools, and the CLI
  acts for it as a worker (the role with the fewest rights) and refuses it a backlog write. No session is the user. The
  gate's event actor uses the same lookup.
- **Guard.** `worker-admin` refuses `headwork mcp` (in `ADMIN_COMMANDS`; the hidden `mcp-missing` fallback stays open)
  and a line that sets or removes `HEADWORK_SESSION`, `HEADWORK_ROLE` or `HEADWORK_HOME` for a headwork command
  (`NAME=...` in front, also after `time` or `sudo`, `env NAME=`, `env -u NAME`, `env -i`), a command of assignments
  alone naming one (`HEADWORK_SESSION=x; headwork mcp` changes the exported variable for the rest of the line), or
  exports, unsets or reads into one (`export`, `unset`, `declare`, `read`, `printf -v`, ...; `IDENTITY_VARIABLES`; names
  compare without case, as Windows reads them). `HEADWORK_HOME` stays open to `headwork dash`, whose preview over a
  scratch home is an allowed pattern the `worker-dash-write` rule governs. `worker-admin` and `worker-hook-cli` are `Enforce` in `RuleId::mode`, by
  the user's choice in this task's ask (replacing the earlier choice to keep `worker-hook-cli` shadow). Shadow data
  before the switch: 11 `worker-admin` would-denies in 30 days, all real (workers running `spawn`, `install`, `update`).
- **Hidden denies.** A line's denies are now gathered across all its commands and the enforced one is reported first,
  so a shadow rule's deny of an earlier command (`cargo check && headwork mcp`) no longer lets an enforced deny of a later
  one through.
- **PowerShell.** A worker's PowerShell line was checked only by the dashboard rule, so `headwork spawn` there passed
  every guard. It now gets the same `worker-admin` and `worker-hook-cli` checks on the commands the Bash reader finds in
  it, and refuses a write of an identity variable (`$env:NAME =`, `Remove-Item env:NAME`, `SetEnvironmentVariable`).

Threat model. The guards stop a session's mistakes and casual forgery, not an adversary running as the same OS user.
Gaps that stay: a script the shell reader does not see into (`python -c`, a file it writes and runs, `xargs`) can set
`HEADWORK_SESSION` to another session's id, which is readable in the store, or write `state.db` directly. Closing those
would take proof of the caller's process (the session's recorded `claude` pid as an ancestor of the server), left for
later. A worker testing headwork against a scratch home uses `cargo test`, since `HEADWORK_HOME=... headwork` is refused.
