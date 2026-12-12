# Dashboard first, host re-ping, timed tick log

After the restart of 2026-12-11 the dashboard came up 13 minutes after the loop, a host that started after the loop's first ping stayed "not running" for 18 minutes, and `tick.log` could not say when a pass ran or which stage was slow.

- `dash` is the first stage of `tick_pass` and `Cadence::Fast` (its check is a TCP connect, `ops::dash::is_serving`, no child process); `host_loss` is fast too and runs second, so a host coming back is logged by the fast pass that saw it.
- A fast pass reuses a cached `host_up` only when it is `Some(true)`; a host cached down is pinged again every fast pass.
- `Run::stage` times each stage and counts its spawns into `TickReport::stages`; the loop writes `<hh:mm:ss> tick-pass: <kind> <n> spawns <ms> ms; slowest <stage> <spawns>/<ms> ms, ...` (three slowest), and the `tick` header carries the pass start time in the loop. `headwork tick` by hand prints no time.

No migration.
