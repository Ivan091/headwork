# 2026-12-24: One tick stage for quiet workers

Backlog #980, step 3 of #852. The stage `quiet` replaces `stuck` and `quiet_nudge` and reads the table of
`core/src/quiet.rs` (`docs/quiet-workers.md`). This supersedes `2026-12-17-tick-nudge-acts.md` and
`2026-11-30-tick-nudges-per-cause.md`.

- **The record is the finding.** The `stall` in the detail of `stuck:<session>` names the event of the session's last move. The
  tick reads that event before the session's clock, so a hook that runs in between always shows as a move.
- **The first tool call of a stall is logged.** `Bash`, `Edit` and most other tools leave no event, so a worker that answered the
  line by working would have been pushed about at 40 minutes. The `PreToolUse` hook logs `tool-pre` once per recorded stall.
- **The line is recorded before it is typed** and taken back only when the pane refused the text. A crash in between costs the
  line, never a second one; the push still comes.
- **A wait of 20 minutes or more that ends starts a new clock**, else a review that ran for an hour would push the moment its
  result arrives. **A stall found late counts as 20 minutes old**, else a machine that slept would push about every session at once.
- **The screen sample stays**, for one case: a turn that writes for a long time fires no hook, and only its changing screen tells
  it from a frozen one.
- **`idle-slot` is gone.** The `session-idle` event and the `stuck` finding say the same. Findings older builds left open are
  cleared.
- **A session with only gated jobs gives up its place at 20 quiet minutes.** It used the deleted stuck limits (30 or 60).
- **The four `[watch]` keys behind the old clocks** were already ignored in a config file. They moved to `RETIRED_KEYS`, so no
  migration note is needed.
