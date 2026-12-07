# 2026-12-06: the MCP server over a sandbox home

Epic #490 (every headwork command over a sandbox home), part `mcp --serve`. `docs/decisions/2026-12-06-sandbox-homes.md`
left an MCP server over a sandbox for later, on the belief that its spawn tools launch `claude` and need a fake runtime.
No MCP tool runs `claude` in process: a tool that starts work opens a pane through the terminal host, and over a sandbox
that host is the fake one, which runs nothing. So no fake runtime is needed; `launch` and `orchestrator` stay refused.

- **`mcp --serve` runs over a sandbox.** `sandboxed::outside` allows it; `mcp` without `--serve` (the relay, which execs
  the installed build) and `mcp-missing` stay refused. The server builds its git host with `ops::git_host`, so a sandbox
  gets `FakeGit`.
- **The role comes from `HEADWORK_SESSION`.** The user's choice. Over a sandbox the server looks the session up in the
  sandbox store (`Identity::resolve_serving`), so a seeded worker, analyzer or orchestrator session can try `report`,
  `done`, `plan_*` and `analysis_*`; without it no tool is listed at all. The sessions are made up and the store is the
  caller's own, so the role forges nothing real. `HEADWORK_ROLE` is not read, and every other command keeps the user as
  the actor over a sandbox.
- **Store tools only.** The user's choice: `spawn`, `part_spawn`, `queue`, `close` and `drop` stay refused. A second line
  of refusal (`SANDBOX_REFUSED_TOOLS`, checked in `dispatch` before any tool runs, with `ops/sandbox.rs` `refuse_outside`)
  covers every tool that starts or ends a process or runs git or files outside the home: the job tools (`job_register`
  too, which identifies the pid and takes gate slots), `worktree_add`, `park` and `resume` (detached processes), `update`,
  `config_sync`, `clean`, `reap`, `migrate_list` and `migrate_mark`, `answer`, the `review_*` tools (git worktrees in the enclosing checkout), and the backlog tools that spawn. The done
  check's command refuses too. `job_status` skips the liveness refresh by pid, as `jobs` does. `helper_tab` stays: it
  reaches the fake host only.
- **A test walks the tool table.** Every tool is in exactly one of store, host and refused, so a new tool has to be placed.
- **Guard.** `worker-admin` lets a worker's Bash line run `headwork mcp` and set `HEADWORK_SESSION` on a headwork command
  that assigns a literal sandbox `HEADWORK_HOME` itself. This is stricter than "anywhere on a line whose homes are all
  sandbox": a line that assigns the sandbox home to one command and the session to another would set a session for a
  command over the real home, so each session write on the line must belong to a command that carries the sandbox home.
  `HEADWORK_ROLE` stays closed.
