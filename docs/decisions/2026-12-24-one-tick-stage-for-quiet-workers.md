# 2026-12-24: One tick stage for quiet workers

Backlog #980, step 3 of #852. The stage `quiet` replaces `stuck` and `quiet_nudge` and reads the table of
`core/src/quiet.rs` (`docs/quiet-workers.md`). This supersedes `2026-12-17-tick-nudge-acts.md`,
`2026-11-30-tick-nudges-per-cause.md`, `2026-11-30-stuck-holds-until-the-session-moves.md`,
`2026-11-30-stall-notices-wake-the-orchestrator.md` and the tick bullet of `2026-11-30-outside-waits-go-to-the-backlog.md`.

- **The idle park is gone**, with its "park it as backlog" notice after 120 minutes. The place is freed at the push, in every
  state, and the push already names what to do.
- **A stall the worker can act on is told again after 6 hours, not 1.** The first push now comes at 40 minutes, so an hourly
  repeat would only add noise.
- **The push ignores `[notify] push = "failures"`.** One push per stall is the whole backstop: digest-only would leave the worker
  quiet until the morning.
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
- **A session with only gated jobs keeps its old limits**, 30 quiet minutes and 60 in `in_review`, now constants beside the stage.
- **A line belongs to its stall.** For a stall seen for the first time, a line typed since the last move counts when an older
  build typed it (its event has no `for_stall`) or when it is the same line again, so an upgrade or a cause that comes back types
  nothing twice, and a `keep` task whose cause changes gets a line for the new one.
- **The four `[watch]` keys behind the old clocks** were already ignored in a config file. They moved to `RETIRED_KEYS`, so no
  migration note is needed.
