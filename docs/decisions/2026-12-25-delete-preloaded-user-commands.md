# 2026-12-25: preloaded user-only commands are deleted

`allow_ask` (user-only commands stored on a backlog item, or passed to `spawn` and `part_spawn`, and appended to the brief
as the worker's first `Allow` ask) is gone, with its CLI flags, MCP and console fields, events and guards of its own
(backlog #1026, proposal 9 of #1009). It never granted anything: the permission always came from the user's answer to an
`Allow` question, recorded by the hook. No replacement is added.

What stays: the hook guard on user-only commands, the check of a brief that names one (main-only kind, a part only what
its lead was allowed, an explorer may quote, `headwork release` on any kind), a part with a go running in the main
checkout, and the `release` tool. There is no store migration: the column `backlog_items.allow_ask` (migration 0051) stays
and nothing reads or writes it, and old `allow-ask` and `item-allow-ask` events stay in the log.

A command still stored on an item is not reported and reaches no brief. None was stored when this was decided (the live
store was checked on 2026-12-25). A store that has one needs the command written into the item's brief; the worker then
asks for it with its own `Allow` question.
