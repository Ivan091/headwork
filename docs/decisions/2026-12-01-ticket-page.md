# 2026-12-01: The ticket page is keyed by item and copies no task rows

Backlog items get a page that lists every task that worked on them (P1, read only). The store keeps one link table,
`item_tasks (item_id, task_id, role, linked_at)`, and the page reads tasks, pull requests, reviews, asks, recaps and reports
from their own tables through it, so nothing is copied and nothing drifts. `backlog_items.task_id` stays the live link.

The reviewer role is derived from `reviews.part_id` instead of being stored, because a reviewer part belongs to a review, not
to the item. Migration 0040 backfills the other roles from the move and respawn events and the live links; a task already
linked keeps its first role. The page is offered as `headwork backlog show`, the MCP tool `item_show` and
`GET /api/items/<id>`; there is no dashboard panel yet.
