# 2026-12-29: the video done check is deleted

Backlog #1092 (#1074, proposal 4, option A), accepted by the user on 2026-12-29.

## What went

- `[project.<name>] done_check`, the `done-check-*` refusals and events, and the `scenes` argument of `done`. A session opened
  before the update may still send `scenes`; it is ignored.
- The `merge: ask` default of the listed kinds. The flag table now gives `ask` only in a `merge = "human"` project; an explicit
  `merge ask` behaves as before.
- The doctor check of the check's program, its `kinds-known` list and the eval-home refusal of a project that had one.

The config key is retired: a config that still has it loads with a warning and the key has no effect. No migration is needed.

## Why

The check was bound to the task kind `video`. No task ever had that kind and no `done-check-*` event was ever logged.

## What takes over

A stale-render guard in me-studio (#1077) takes over the purpose. me-studio's `pipeline-ack` command stays.
