# Planned touches and the shadow would-hold (2026-12-08)

Backlog #483 (#223 child, R3 of `notes/ideas/45-vs-223-reconcile.md`). The hard holds stay as in
`2026-12-07-start-holds.md` (a planned store migration per project, a me-sim scene); touches only observe.

- An analysis carries `touches`: `analysis_brief` takes a list of path globs (at most 20, 200 characters each, no control
  characters; `parse_touches` normalizes `\` to `/`, drops `./`, blanks and repeats). They are stored in
  `backlog_items.touches` (migration 0054, a JSON array) beside the plan, not in `ItemPlan`.
- `core::backlog::touches_overlap` is the pure rule: two equal paths, a path under a named folder, or two patterns whose
  literal prefixes (up to the first `*`, `?`, `[`, `{`) nest. A pattern never proves it misses, so it errs toward overlap.
- The runners' claim check (`ops::holds::item_held`, used by the night and epic runners) also compares the item's touches
  with those of every live task of the project that works on another item with touches, found through `item_tasks`. The
  first overlap is logged as `item-held` with `"shadow": true` and the holder, once while it repeats. Nothing is held,
  refused or delayed; the return value of `item_held` is still the hard hold alone.
- Tasks without an item, and items without touches, are not compared. A spawn copies nothing to the task: the link to its
  item is the source. Promoting the check to a hold would copy the touches onto the task as `migration` and `scene` are.
