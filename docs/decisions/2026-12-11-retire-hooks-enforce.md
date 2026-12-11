# Retire `[hooks] enforce`

Epic #604, part 5. The user decided on 2026-12-11 that every guard rule and every tick stage follows the mode it has in code.

- `HooksConfig.enforce` is gone and `hooks.enforce` is a `RETIRED_KEYS` entry (`2026-12-11`): a config that sets it loads, is
  stripped and warns once per config hash. `HooksConfig::enforces(rule)` is `rule.mode() == Enforce`.
- The tick's acting stages each have a mode in code, `TickStage::acts` in `crates/core/src/watch.rs`. `MergedGrace`,
  `ReportedDone` and `ClosingSession` act, as `docs/decisions/2026-12-09-tick-stage-modes-in-code.md` fixed. The stages that read
  `enforce` before keep today's default (`enforce = false`) as an explicit shadow mode: `ReapStray`, `RunawayKill`,
  `StuckLadder`, `Nudge`, `DroppedClose`, `SpawnTimeout` and `ReviewWatch`. No decision record named any of them acting.
- `doctor` drops the `enforce` switch and its wording. The tick checks (`tick`, `tick-agent`, `tick-task`, `tick-loop`) warn when
  the tick is missing or stale in every case, because the closing stages always act and need it; they said "not needed in shadow
  mode" before.
- `rule test` prints `allowed` instead of a mode for an allowed command; `shadow-report` and the tick report lose their
  `enforcing` and `enforce` fields.
- Tests: `TickEnv.also_acting` and `HooksConfig.also_enforced` (not read from a file) let a test exercise an acting stage or a
  logging rule's block.
- `migrations/2026-12-11-retire-hooks-enforce.toml` tells a machine that set `[hooks] enforce = true` that it loses the force-all
  switch.
