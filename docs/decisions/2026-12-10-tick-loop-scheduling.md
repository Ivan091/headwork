# The scheduler keeps `tick --loop` running (2026-12-10)

Epic #523, child #525. `headwork tick --loop` (2026-12-09-tick-loop.md) is now what the machine schedules.

- **Windows.** `tick --install` creates "headwork tick" from a task XML (`schtasks /Create /XML <file> /TN "headwork tick" /F`,
  UTF-16 with a BOM, `ops/schedule.rs`): a logon trigger, a time trigger every 5 minutes with no end as a watchdog,
  `MultipleInstancesPolicy IgnoreNew`, `ExecutionTimeLimit PT0S`, no stop or no start on battery, `LeastPrivilege`. It runs
  `headworkw.exe tick --loop`. The watchdog only matters when the launcher is gone: while it runs, `IgnoreNew` drops the start.
- **The launcher supervises** (`ops/windowless.rs`, `supervise`). `headworkw tick --loop` stays alive and starts the `headwork`
  beside it again: at once after exit code 75 (a new build or a newer schema); after any other non-zero code with a wait of 5 s
  doubling to 5 min, while no loop holds `tick-loop.lock` (a run that lasted 10 min resets the wait); not after code 0 (a loop that
  ended itself or found another one running). A plain `headworkw tick` still forwards once. Every 30 s it reads `tick.started`;
  a stamp of the child's own pid held past the hung threshold (15 min) gets the child's process tree ended and the loop started
  again. The restart is a `tick-loop-restart` event whose `reason` is `tick-hung` (hung run) or `crashed` (with the exit code and
  the wait), beside the loop's own `build-changed` and `schema-too-new`.
- **macOS.** The plist runs `headwork tick --loop` with `RunAtLoad`, `KeepAlive` and `ThrottleInterval` 30, no `StartInterval`.
  launchd is the supervisor, so exit 75 starts the new build after at most 30 s.
- **doctor.** `tick-task` reads the task XML back and calls it outdated when it runs a single tick, has no logon trigger, runs
  `headwork.exe` directly, or has a time limit or a battery stop; `tick-agent` calls an agent with a run interval and no `--loop`
  outdated; both name `headwork tick --install`. `tick-loop` says whether a loop holds `tick-loop.lock` and when a tick last ran.
  The stale-tick limit of `tick` and `tick-agent` is now 10 min, since the loop ticks every 5 minutes from the end of a run.
- **restart.** `schtasks /End` ends the launcher and its loop; any `headworkw` or `headwork` `tick` of the home that is left is ended
  too, the launcher first, since a live launcher would start the loop again. `schtasks /Run` starts the loop, which takes its life
  lock once the old one is gone. `park` and `resume --logon` touch neither the tick nor its lock.
- **Migration.** A machine keeps its old task until the user runs `headwork tick --install` (note `2026-12-10-tick-loop-task`).

Review round 1 (2026-12-10):

- The loop watches its own run: a thread ends the process with exit code 75 when `tick.started` holds the loop's pid past 15 minutes
  (`tick-loop-restart`, reason `tick-hung`), so a hung stage is recovered on macOS too, not only under the Windows launcher. The
  launcher's own look stays as a second guard.
- An exit code 75 after a run shorter than 30 s waits like a crash (5 s doubling to 5 min), so a persistent restart code is no hot loop.
  A start failure is recorded with its error text.
- `tick --uninstall` sends `schtasks /End` before `/Delete`, so the running loop does not outlive the task.
- The stale-tick limit of `doctor` is `[tick] every_s` plus the 15-minute hung limit.
- Kept: `KeepAlive true` on macOS, as the brief says. `SuccessfulExit=false` would leave a loop that exited 0 (a by-hand loop held the
  life lock) dead until the next logon, while the throttled start of a loop that finds another one running costs one cheap exit per 30 s.
