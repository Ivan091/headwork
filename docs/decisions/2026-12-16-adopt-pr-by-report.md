# Adopting a pre-existing pull request is `report` with `pr`

Backlog #98. Item 92's worker took over a teammate's pull request (#31133, opened before the task) but named it only in
`links` of its `done` reports. headwork tracked only the worker's own duplicate (closed), so `done` read the task's end as
closed and the Close ask was forced. This refines `2026-12-14-closed-pr-does-not-block-auto-close.md`, whose last line
left the teammate's pull request to this item.

- No new tool parameter and no CLI. `report` with `pr` (status `review`) already adopts: `Store::record_report` records
  any URL the worker names, and `ops::prs::lookup` asks every recorded URL with no `opened_before` filter (O10: "Recorded
  URLs are not filtered: the worker named them"). What was missing was telling the worker.
- `rules/worker.md` ("Closing yourself") and the `pr` description of the `report` tool say that a pull request taken over
  from before the task is reported like one the worker opened.
- The `report` reply carries a `note` when `links` holds a pull request URL that is neither the reported `pr` nor
  recorded by any task (a lead's parts own theirs; `Store::pr_recorded_anywhere`, repository compared without case): "<url> is not tracked as this task's pull request; if you work on it, report it as `pr`."
  Nothing is refused; the note joins any other note of the reply.
- The ordering rule stays: with none open, the last pull request of `PrLookup::seen` decides (`PrLookup::end`). The
  lookup now places the pull requests a worker reported after the others, in the order of their latest report
  (`Store::reported_pr_urls`), because a re-report never changes a row's id. A worker who adopts a pull request beside
  a duplicate of its own reports the adopted one last, and it decides even after the duplicate closed.
- The branch guard stays: a branch's pull request opened before `queued_at` is an earlier task's on a reused branch and
  is dropped, unless the worker reports it.
- Tests: `hooks.rs` (adopted pull request kept, `done` through `Merged` without a Close ask, the item 92 shape, the
  unreported earlier pull request still ignored, the links note) and `tick.rs` (the tick moves an adopted merged
  pull request `in_review` to `merged`).
