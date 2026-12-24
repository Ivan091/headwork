# The quiet-worker table lives in `core/src/quiet.rs`

2026-12-24, backlog #979, step 2 of #852.

- `StuckCause`, `StuckFacts` and `ReviewView` moved to `core/src/quiet.rs`; `core/src/stuck.rs` re-exports them and keeps
  only the finding's verdict and nudge until the tick switches over (#980). The stored words are unchanged.
- `part-quiet` (#975) is a cause the worker can act on, with the line naming the part, as today.
- A review never started cannot be cancelled by the worker, so its line offers `review_start` or asking the user to run
  `headwork review end`.
- A stall whose line could not be typed before the push may still get it afterwards: the worker can still act on it.
- A `merged` task gets no line but the user still hears of it.
- A standing task is told of every cause but nothing pending and an open pull request, and never gives up its place.
- A review result (findings, finished, failed) with a part that will wake the lead waits: no line, and the user hears of it
  after 6 hours. This keeps the #975 choice for the one table.
