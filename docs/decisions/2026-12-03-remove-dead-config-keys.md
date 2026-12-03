# 2026-12-03: the dead config keys and compat aliases are removed

Backlog #446, item B3 of the config simplification (epic #441). Every key goes through `RETIRED_KEYS`, so an old config loads with one warning per config hash and the value is ignored.

Retired keys: `machine.max_workers`, `machine.max_children`, `machine.idle_overflow`, `machine.notify_ntfy`, `project.*.max_workers`, `project.*.max_children`, `leads.max_parts`, `reviews.unsettled_timeout_min`, `reviews.unsettled_fallback`. The `[todo]` section is now an ordinary retired key (replaced by `backlog`) and no longer folded: `fold_todo` and `ConfigError::TodoConflict` are gone, and a `[todo]` beside a `[backlog]` is ignored.

The session caps were already inert in practice (no part limit since 2026-11-26) but `check_start` still enforced them when set, which contradicted `doctor`. They are removed from the guard with their refusals (`NoFreeSlot`, `OverflowFull`, `ProjectCapReached`, `PartCapReached`), `PartSlots` and `slots::has_room`; the board header says `N live`. `unenforced-keys` in `doctor` had only `notify_ntfy` to report and goes too. `SECRET_KEYS` keeps `machine.notify_ntfy`: the key is retired, but a tracked layer still must not hold a topic URL.

Compat aliases removed: the `todo` command alias and its deprecation notice, `spawn --todo`, the MCP `todo_*` tool names, the `todo` argument and `todo_unlinked` result key of the MCP `spawn`, `backlog list --state` and the `state` argument of `backlog_list`, `backlog done --drop` and the `drop` argument of `backlog_done`, the `root` alias of `orchestrator`, and the job parameter `heavy`. The dashboard's `/api/backlog?state=` keeps reading the old words.

Left for their own items: the `import` command, `--claude-dir` on `doctor` and `--home` on six commands (section 3.2 of the plan), and the guard's patterns that still name `headwork todo` and `--state`.
