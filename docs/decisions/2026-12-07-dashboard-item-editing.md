# 2026-12-07: grooming edits are dashboard routes over the existing ops, ordered by the existing `position`

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Epic #223 child C5: the backlog edits grooming made through the orchestrator are dashboard writes (`docs/history/dashboard.md`,
section 8a): `edit`, `depend`, `undepend`, `block`, `night` (several items) and `order`. Each runs the op the CLI runs
(`backlog::edit`, `depend`, `undepend`, `block`, and the new `backlog::order`) as the user, under the same token, origin
and lock rules.

No rank column and no migration: `backlog_items.position` already orders the export, the board and an epic's children,
so "order" moves an item in it (`Store::order_backlog_item` renumbers the positions of the items it passes, in one
transaction, and logs `backlog-ordered`). The one runner that still started by id, the night list
(`Store::night_candidates`), now follows `position, id`, so a hand-ordered night list starts in that order. The queue and
the epic runner already followed the stored order. The drawer, the night checkboxes and the drag handles are in the
Backlog tab; the board's cards keep opening the ticket panel.

A block from the dashboard is for a decision or an event only (the other reasons are headwork's), with a note.
