# 2026-12-06: sandbox homes for live dev testing

Backlog #33. A worker that wants to try a dev build live had no way to: the enforced `worker-admin` rule refuses a line
that points `HEADWORK_HOME` at another home for any headwork command but `headwork dash`, so every demo needed the
user's `Allow`. Opening the variable alone would not do: the binary takes the caller's role from the store it is pointed
at, and it always drives the real terminal host and `gh`, so a worker could seed a store naming itself orchestrator and
spawn or close real panes. The user chose the sandbox in code over a guard-only opening or tests alone, a built-in demo
seed, and no MCP server in a sandbox yet (this task's ask).

- **What a sandbox is.** A home whose path ends `target/headwork-dev/<name>` (`headwork_core::sandbox::is_sandbox_home`):
  the build output of a checkout, ignored by git. The path decides, never the home's config, so nothing a worker writes
  into the home switches the sandbox off. The binary also resolves the path and refuses one that looks like a sandbox
  but leads elsewhere through a symlink, and a home that holds a symlink, or a file with a second hard link, anywhere
  inside it, so its `state.db` or backlog file cannot be the user's real one. Windows' hard-link count is not readable
  on stable Rust, so a hard link there stays a gap.
- **What runs there.** Only commands that stay inside the store: the board, status, graph, log, backlog (not `start`,
  `unblock`, `analyze`, `retry` or `integrate`, which spawn or run git), digest, review show and reopen, recap, jobs,
  night, usage without `--backfill`, dash on a port other than 8740 without `--open`, config show and reference, flow
  check, shadow-report, rule test and restore's list. `config check` runs git and stays refused. The allowlist is a
  match with no wildcard, so a new command has to be classified. Everything that acts outside the store (spawn, queue,
  close, tick, park, resume, launch, install, update, clean, reap, migrate, mcp, hook, gate, wait) is refused over a
  sandbox. The terminal host and the git host are the fakes, and the actor is the user: the store is throwaway, so its
  sessions grant nothing.
- **Guard.** `worker-admin` lets a worker's Bash line set `HEADWORK_HOME` when every value it sets is a literal sandbox
  path (no `$`, `~`, `..`); `HEADWORK_SESSION` and `HEADWORK_ROLE` stay closed, and PowerShell stays closed.
- **Making one.** `headwork dev init <name> [--empty] [--force]` makes the home in the current checkout's
  `target/headwork-dev/`, writes a minimal config and the store, and fills it with a made-up demo data set unless
  `--empty`.

Left for later: an MCP server over a sandbox (its spawn tools launch `claude`, which needs a fake runtime), and `tick`
over a sandbox (it ends processes by the pids in the store).
