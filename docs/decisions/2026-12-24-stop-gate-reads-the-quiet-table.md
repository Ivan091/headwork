# The Stop gate reads the quiet-worker table

2026-12-24, backlog #981, step 4 of #852.

- `stop-unfinished` asks the table of `core/src/quiet.rs` whether something will wake the worker: the cause
  (`StuckCause::of`) and its group (`group_beside`). Its own list of jobs, parts and background work is gone.
- The hook and the tick stage `quiet` read the facts through one function, `ops::cause::stuck_facts`.
- Newly allowed: a lead whose review is under way (running, re-checking, asking, or requested with a reviewer part). The
  delivery wakes it, and the tick never nudged it.
- The refusal leaves the cause's line out when the unwatched target is a pull request and the line is about that or would
  say to call `done` (`pr-open`, `pr-merged`, `review-finished`): the hint owns the wait command, which knows the project's
  delivery and the pull request's URL.
- A pull request the git host says merged counts as merged when the gate picks the cause, before the store records it.
- A review part's close at its stop is held, as before, by its job, its background work and a waking part only.
- Newly refused: a review requested and never started while another part of the lead works, which the tick nudges.
- A live `headwork wait` of any target stays a way out. A `claude` that cannot be found counts as running nothing at the
  gate and as busy in the tick; the gate reads the process list only when it would otherwise refuse.
- `keep` tasks stay exempt at the gate for every cause, through `kanban::is_standing`. The tick still types its line into
  a `keep` task for a cause other than nothing pending or an open pull request, so there the two differ on purpose.
- A worker that reported `done` is still not closed at its stop while a part will wake it.
