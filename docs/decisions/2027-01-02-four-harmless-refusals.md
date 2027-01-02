# 2027-01-02: four harmless refusals lifted

Backlog #1191 (epic #1184). Four refusals only wasted calls; each now works inside a limit.

- **`headwork tick` over a sandbox home.** `worker-admin` lets it pass when the command itself assigns `HEADWORK_HOME` to
  sandbox homes only, on a line whose every write of it is one. The allowed words are listed (`--json`, `--nudge`, `--loop`,
  `--runs`, `--every-s`) instead of refusing `--install` and `--uninstall`: a word built from a variable or a glob could
  become either, and the line itself must hold no `<`, `>`, `#`, `$`, `(`, `)` or `\` but a `2>&1` of its own: around those the shell reader
  can lose a word the shell keeps (substitutions, `>&2#`, odd here-document delimiters), and patching spellings one by one
  would leave more. Write the sandbox path with forward slashes. The binary already keeps a sandbox tick off the real process table, git and scheduler
  (`2026-12-06-sandbox-tick.md`).
- **Ticket outputs from the task's worktree.** A text kind given only a `path` reads a file in the calling task's own
  worktree, compared after links and `..` are resolved. It is only read. A main-only task has no worktree of its own.
- **Not the scratchpad.** Superseded by `2027-01-02-ticket-outputs-from-the-scratchpad.md`. Only a hook ever sees a scratchpad path: `pre_tool` makes the input's `scratchpad_dir`
  writable when it is there, but nothing stores it for the MCP server, and the folder's name is not derived from the
  session id. A headless `PreToolUse` input captured from Claude Code 2.1.358 held no such field; an interactive one was
  not checked. So headwork cannot know it reliably, and the scratchpad is not read.
- **`review_next` during a re-check** lists the findings that wait and names `review_verdict`; it changes no state.
- **`part_drop` on a closing or closed part** answers that it is, and changes nothing.
