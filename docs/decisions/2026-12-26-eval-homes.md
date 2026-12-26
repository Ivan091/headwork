# 2026-12-26: eval homes, where the real lifecycle runs and nothing outside is reached

Item #900, the first child of the evaluation suite (#899). The suite has to drive spawn, launch, hooks, tick, close and
reap for real. A sandbox home (`2026-12-06-sandbox-homes.md`) refuses all of those by design, and a plain second
`HEADWORK_HOME` could end, type into or remove anything on the machine.

The proposals round of #899 was parked with nothing decided. The user then picked #900 to #905 for this run at the desk
(2026-12-26, ask 1765) and #906, the live tier, was taken out of the epic. That pick is read as the go for the
recommended shape of proposals 1 to 5; the live tier stays the user's to start.

## Choices

- **A class by path.** `<checkout>/target/headwork-eval/<name>` (`headwork_core::sandbox::is_eval_home`), decided as a
  sandbox is, so nothing written into the home widens it. The name is kebab-case because it is also the terminal session's.
  A folder there with any other name is refused, not run as an ordinary home.
- **Links.** The refusals of a sandbox home apply. One thing changed for both classes: hard links that all lie inside the
  home are fine, since `cargo` and a local `git clone` make them; one with a name outside is refused, after three looks, so
  a build that links while the home is read is not mistaken for it. Windows' link count stays unreadable, the known gap.
- **Commands.** Everything a sandbox runs, plus the lifecycle: `spawn`, `launch`, `hook`, `mcp`, `mcp-missing`, `close`,
  `answer`, `reap`, `backlog start`, and `finish`, `self-exit` and `exited`, which headwork starts by itself on the way. A
  new command is refused until it is let in. `park`, `resume`, `wait`, the job commands and `backlog analyze` stay out until
  a case needs them. The MCP tools are an allow list too
  (`EVAL_TOOLS`), and a test holds the two to each other. A path has to lie inside the home, checked in the operation as well as
  on the command line. `--home` may name another eval home, since a pane inherits `HEADWORK_HOME` from a shared session.
- **Projects are checked at load, by asking git.** The main checkout, the worktree folder, `extra_writable` and every
  remote (fetch and push, after `insteadOf`) must lie inside. The checkout needs a repository of its own: without one, git
  answers for the headwork checkout around the home, whose origin is the real one. Custom worktree commands and
  `done_check` are refused, `shell` and `host_bin` ignored. This costs two git calls per project and command, over eval homes only.
- **Recorded worktrees are checked when the store opens**, since a close removes the folder the store names. A worktree a
  worker makes outside is logged and not recorded, so a worker cannot bring the home into that state.
- **A refused home fails closed, and one command gets out.** Every command is refused, close included, the `PreToolUse` hook
  blocks the call and the MCP server answers with the refusal. Letting recovery commands through would run them over the
  project that was refused. `headwork eval init <name> --force` ends what the store recorded, whatever its schema, and
  makes the home anew: the home is throwaway, so nothing is lost that the runner cannot make again.
- **One terminal session, enforced below the host.** `OnlySession` wraps the Zellij runner and refuses every command that
  names another session, reading included, so a store that names a pane of the user's session reaches nothing. Two checkouts
  with an eval home of the same name share a session; both are throwaway, and the runner picks the names.
- **The kill guard reads the store.** A session's process is ended only when the store recorded that pid with that start
  time. `reap` ends only a recorded process or one it started; a leftover known by its folder alone stays, and so do the
  machine's idle orphans, each listed and logged. This leaves a detached unix orphan running: the runner's hygiene check
  (#904) has to report it.
- **No git host yet.** The local one is #901 and the process host #902. Until then an eval home knows no pull request, and
  never asks GitHub.
- **Claude's files are inside the home**, as over a sandbox, so folder trust is not written to the user's `~/.claude.json`.
  The live tier has to point `CLAUDE_CONFIG_DIR` there or decide otherwise.
- **The guard rule `worker-admin` stays closed.** A worker may point `HEADWORK_HOME` at a sandbox home, not at an eval
  home, which can start sessions. The tests start the binary themselves and need no opening.
