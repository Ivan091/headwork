# The improvement loop is stored on the item and copied to the task (#867)

- `backlog_items` and `tasks` each hold `loop_goal`, `loop_max_cycles` and `loop_metric`; the task keeps the copy taken at
  spawn, so a later edit of the item does not change a running loop.
- Every spawn linked to an item takes its loop (`ops/spawn.rs`, `spawn_on_item`), except the item's own analyzer or epic
  explorer.
- A task with a loop always has `keep`, even when the item's `keep` was cleared. It counts against `[standing] max`, and
  close `silent` refuses it.
- An item edit without a loop keeps the stored one. Nothing clears a loop yet: no command, console or MCP field sets one
  before the epic's last child, which decides how to clear it.
