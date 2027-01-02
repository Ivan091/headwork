# 2027-01-02: four harmless refusals lifted

Backlog #1191 (epic #1184). Four refusals only wasted calls; each now works inside a limit.

- **`headwork tick` over a sandbox home.** `worker-admin` lets it pass when the command itself assigns `HEADWORK_HOME` to
  sandbox homes only, on a line whose every write of it is one. The allowed words are listed (`--json`, `--nudge`, `--loop`,
  `--runs`, `--every-s`) instead of refusing `--install` and `--uninstall`: a word built from a variable or a glob could
  become either. The binary already keeps a sandbox tick off the real process table, git and scheduler
  (`2026-12-06-sandbox-tick.md`).
- **Ticket outputs from the task's worktree.** A text kind given only a `path` reads a file in the calling task's own
  worktree, compared after links and `..` are resolved. It is only read. A main-only task has no worktree of its own.
- **Not the scratchpad.** Claude Code 2.1.358 sends no `scratchpad_dir` to a hook in a captured headless `PreToolUse`
  input, and the folder's name is not derived from the session id, so headwork cannot know it reliably.
- **`review_next` during a re-check** lists the findings that wait and names `review_verdict`; it changes no state.
- **`part_drop` on a closing or closed part** answers that it is, and changes nothing.
