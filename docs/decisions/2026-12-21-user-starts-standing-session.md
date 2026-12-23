# The user starts a standing session

Date: 2026-12-21. Item #134 (epic #827 left no way to turn `keep` on).

History: `spawn --keep`, the `keep` field of `spawn` and `part_spawn` and `FlagDecision` bookkeeping were dropped on
2026-12-04 (`2026-12-04-spawn-surface-after-flag-table.md`, backlog #452) with the rest of the spawn flags, and every task
has been created with `keep: false` since. The standing-session work of #827 (watchers, rules, the user's release) built
the other half and never restored a setter.

Choices:

- **A start sets it, through the item's plan.** `plan.keep` is stored with the item (`backlog_items.keep`, migration 0081).
  The planned spawn and every respawn read it, so a respawn keeps it. `backlog_add` and `backlog_edit` take `keep`, the CLI
  `backlog add|start --keep`, and `backlog_start` with `keep` marks the plan just before it starts. `task-created` logs
  `keep: true` and `keep-set` (`via` `start`) follows.
- **A live task takes it from the user's words.** `keep` typed in the tab (`FlagPrompt::Keep`) and the console's or desk's
  `task_keep` (after the user's go) set `tasks.keep`, log `keep-set` with `via` and reset `rules_seen`, as the release does.
- **Only the user.** `standing::check_may_keep` refuses every actor but the user, the console and the desk with
  `keep-not-user`, including a plan edit that carries `keep`. Worker tools have no `keep` field, so a worker, a lead's
  part, a reviewer and the item runner cannot set it, and a standing session cannot set it on itself.
- **`keep` is refused with `close` `silent`**, not overridden: a planned start fails with the reason, `task_keep` and the
  typed word refuse a silent task. A standing session never closes on its own, so a silent close contradicts it.
- **Release is unchanged:** it clears `keep` (`keep-cleared`); the item's `plan.keep` stays, so a respawn of the same item
  would be a standing session again until the user edits it off (`backlog_edit` with `keep: false`).
- **No standalone CLI for a running task:** the typed word and `task_keep` cover it.

Added when the work was carried to #832 (2026-12-23):

- **`[standing] max` holds for a live task too** (#831 came later): `task_keep` and the typed `keep` are refused at the
  cap, checked in the store's transaction, with the standing sessions that hold it.
- **A typed `silent` is refused on a standing session**, the same rule from the other side.
- **Parts and review tasks are refused** (`standing::keep_refusal`): each ends with its lead's task or its review.
- **The plan tools have no `keep`.** #832 listed `plan_add`, `plan_edit` and `analysis_brief`, but they are worker tools
  and only the user sets `keep`; `plan_list` shows it.
- **`backlog edit --keep on|off`** is the CLI's edit path.
- **The event stays `keep-set`** with `via`, not the `flags-set` #832 named.
- **A refused start leaves no `keep`.** `backlog start --keep` and `backlog_start` with `keep` put the plan back when the
  start is refused.
- **A respawn carries it over.** A task that replaces a standing session never released is one too, with its close mode,
  whether `keep` came from the plan or from the live task.
