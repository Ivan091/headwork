# 2026-12-24: the restart ladder of a stalled session is deleted

The ladder restarted a stalled session from its recap, retried it once on Opus and then blocked its task `failed`. It ran
only in shadow mode (`would-ladder`). #815 measured it: it asked for a restart twice and was wrong both times, once for a
session waiting on an open question and once for an expired login. The user accepted the deletion on 2026-12-24.

The quiet line and its one push stay (`quiet_step`), as do auto-resume after a crash, `lost_sessions` and `host_loss`.

Choices:

- The finding ids `ladder-step` and `task-failed` are removed. The tick only logged them inside `finding` events, whose data is
  read as plain JSON, and never stored them as rows of `findings`. Stored findings are read as text too.
- A `[watch.retell_after_h_by_rule]` entry naming them does not break a config: the key is stripped before parsing.
- Old `ladder` and `would-ladder` events stay in the log and are read like any other event. No migration rewrites them.
- The stage `stuck-ladder` was named only in code, so `shadow-report` drops it and no stored data or config needs a change.
