# 2026-12-16: Zellij session servers leave the creator's job, and exited sessions are deleted before a name is reused

Date: 2026-12-16. Backlog #778 (epic #775). Amends `docs/decisions/2026-12-07-zellij-host.md`.

## Decision

- **Breakaway.** On Windows `zellij attach -b` starts with `CREATE_BREAKAWAY_FROM_JOB`, so the session server is not in the
  kill-on-close Job Object of whichever process created the session (launcher, MCP server, tick). The Job Objects of
  `proc::job_for` allow breakaway. When a job forbids it, `attach` is started again without the flag: a session that dies
  with its creator is better than none. macOS has no job objects; its start is unchanged. Chosen over `spawn_detached`
  because `attach` must be waited for and its output read, as before.
- **Delete before create.** `ensure_workspace` lists sessions once; when an `EXITED` session has the wanted name it runs
  `delete-session`, removes the session's label files and notes it. Without that, `attach -b` resurrects the old panes
  (`claude --resume ...`). The note is returned by `TerminalHost::take_notes` (default empty) and `place::workspace_for`
  stores it as the event `host-session-reset` on the task.
- **`notify` is honest.** With no client attached it fails; `show_blocked` still tolerates that. The push outbox keeps its
  cursor until a client is attached.
