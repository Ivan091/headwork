# 2026-12-18: hook failures go to a journal file, not the store, and each hook gives itself a deadline

A failed `headwork hook` fails open (exit 1, Claude Code lets the call through) and Claude Code kills a hook that overruns
its timeout without headwork knowing, so nothing was recorded (#834). The hook side writes one JSON line per failure to
`hook-failures.jsonl` in the home and never touches SQLite: the store's `BUSY_TIMEOUT` is 30 s, longer than the 15 s hook
timeout, so a lock wait is the likely cause of a silent timeout and a hook that needed the database to report it would
fail to report exactly then. The tick's `hooks` stage moves the lines into `hook-failed` and `hook-slow` events (no
migration: the events table is generic), raises the standing finding `hook-failing` and feeds the doctor check
`hook-failures`, whose 7-day table by build and kind is the data the fail-closed decision needs.

The hook gives itself a deadline of the plugin timeout minus a margin (13 s; SessionEnd 4 s) by running its answer on a
worker thread, so a timeout is journaled by the hook itself instead of vanishing when Claude Code kills it. The constants
are checked against `plugin/hooks/hooks.json` by a test. Choices taken: lines past 200 per tick become one
`hook-journal-capped` event, not `hook-failed`, so slow lines cannot raise the failure finding; the summary event keeps
only a count.

Fail-closed (reverted in 05751d79) stays open until this data exists; it is out of scope here, as is a binary that cannot
start at all (`HEADWORK_EXE` gone or unset runs `true`; the spawn timeout catches a session that never starts).
