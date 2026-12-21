# An accepted reject ends done (backlog #938)

Date: 2026-12-21. Amends `2026-12-13-analysis-go-by-default.md`.

## Decision

- A verdict `reject` after the user accepted every proposal (`Accept all and implement`, a reading with go and nothing open)
  finishes the item `done`, not blocked on `decision`: the report is the outcome, and items that `depend` on it start.
  A `reject` without that acceptance still waits in Review.
- The analyzer rules say to call `analysis_finish` in the same turn on that pick, on a `reject` too.
- Accepted proposals that act on other items go in `analysis_finish`'s `follow_ups`; headwork stores each as a `decision`
  output on the named open item (replacing an earlier one of the same analysis), so whoever works it reads it with
  `item_show`. Refused without an accepted round, for the analyzed item itself, and for a done or cancelled item.
  The analyzer edits no other item itself.

## Evidence

Item #934, task 1487: ask answered 09:48Z, the analyzer idle until 15:51Z (about 6 hours), then blocked the item and closed;
#935 to #937 stayed blocked. The quiet-worker mechanism is #852 and the log-only restart rung is #856; this change does not
touch them.
