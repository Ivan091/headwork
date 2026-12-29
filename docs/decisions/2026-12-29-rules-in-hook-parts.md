# 2026-12-29: long rules arrive whole, over two hook strings

Backlog #1081. The user accepted all four proposals of the analysis (2026-12-29).

Claude Code 2.1.358 (hooks documentation and a live session with four `SessionStart` hooks): each hook string is measured
on its own, in characters; 9,900 arrives whole, 10,001 is cut to a 2,000-character preview; several hooks of one event all
arrive, in the order they finish, not the order in `hooks.json`; one hook returns one `additionalContext`, so a second
string needs a second hook command. In the newest 60 injections of 27 to 29 December every new code and review session got
the preview and every explorer a pointer to the raw templates; 34 of 96 explorers since 20 December opened none of them.

- **Three `SessionStart` commands.** `session-start` records the start and returns the rules, or their first part;
  `session-rules` returns the second part; `session-context` returns the backlog item line and the MCP tool hint. The last
  two write no session or task state.
- **Split at a `## ` heading** into the two most even parts that both fit, each opening with `headwork rules, part N of 2`,
  since the hooks finish in any order.
- **One rendered file** under `<home>/rules/rendered/` only when two strings are not enough (a user's own rule files), and
  for any over-long mid-session change: `UserPromptSubmit` sends a pointer and the waiting lines, with no second prompt
  hook. The file goes when the task closes.
- **Parallel start.** The readers accept a conversation id the session does not own while a switch is pending, and else
  read the session once more; they never adopt. Files in the rules folder are renamed into place, so a reader never sees
  a half-written one.
- **Old sessions.** A session keeps the `hooks.json` it loaded. `session-start` without `--split` therefore gives
  everything in its one string: the rules or the file's pointer, then the item line and the tool hint.
- **A lost part.** Part 1 ends by naming a rendered copy of the rules to read if part 2 is not in the context, since the
  second hook can fail on its own. A rendered file that cannot be written never fails a hook.
- **Measured.** `rules-injected` records `how` (`whole`, `parts`, `file`), the length of each string and whether it was a
  start; `doctor` warns about a `file` start of the last 7 days; the size test measures every string of the real start
  hooks for every role and kind and fails over 9,700 characters or on a file.
- **Rejected:** a file and a pointer as the main route (every explorer would still have to obey it);
  `--append-system-prompt-file` (undocumented on `/clear` and compaction); cutting the rules until one string holds them.
