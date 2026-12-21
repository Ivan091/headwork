# 2026-12-21: what the tick costs, kept in `tick_passes` and read by `headwork numbers`

Decided with backlog item #130 (epic #123).

- **A table, not events.** Each full pass of `headwork tick --loop` that succeeded and ran stages adds one row to
  `tick_passes` (`at`, `spawns`, `ms`; migration 0076). A pass that found `tick.lock` busy returns no stages and is not
  recorded; neither are fast passes and failed passes. A failed write is logged as `tick-pass: not recorded` and never fails the pass.
- **Retention.** Rows older than 120 days are dropped by each write. A week older than that reads `null`, the same as a
  week in which the tick did not run; `headwork numbers --since` further back than 120 days shows `null` for those weeks.
- **Figures.** Per ISO week, for the whole machine: `tick.tick_full_spawns` and `tick.tick_full_ms` are medians (the mean
  of the two middle values, rounded down, for an even count); `tick.tick_ms_per_hour` is the sum of the full passes' ms
  over the number of distinct hours of the week in which at least one pass finished. Week and hour come from the finish time.
- **Key path.** The feature check reads them as `tick.<key>`, one token, as it reads `spend.unmanaged_pct`.
