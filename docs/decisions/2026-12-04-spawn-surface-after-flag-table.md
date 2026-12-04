# The spawn and plan surface after the flag table (2026-12-04)

Backlog #452 (#441 B10).

- `spawn` and `part_spawn` no longer take `decided_by`, `reason` (a part's Opus reason is `opus_reason`), `flag_reason`,
  `keep`, `in_main` or `--main`, `--mode`. Nobody records who chose a flag or why; a spawn's `decision` is none.
- A task runs in the main checkout exactly when its kind is main-only in its project (the admission rule already
  demanded it), so the kind is the only input; the default kind is `task`.
- `close` becomes `ask_close`, a boolean: true is the old `confirm`, false is the kind's default (`silent` for kind
  `silent`, else `auto-when-clean`).
- The task-level "merged first" name is `after` on the CLI, `spawn` and `part_spawn` (`spawn.depends_on` is gone).
- `plan_add`, `plan_edit` and `analysis_brief` take no `merge` (`2026-12-03-plan-merge-field.md` is superseded for the
  tools): the analyzer writes `review`, and `model` when it differs; `kind` stays for explore children.
- The CLI counts a user-only command named in the brief toward `merge: auto` and `--allow-ask` like the MCP tool does.
- Old callers get an error naming the replacement.
- The close and review tables left `rules/orchestrator.md`, `rules/lead.md` and the planning and grooming skills.
