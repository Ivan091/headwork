# 2026-12-04: guard rule modes in code

Backlog #450 (config simplification, B8).

- `RuleId::mode` returns `RuleMode::Enforce` or `RuleMode::Log` for every rule, as a `const fn` with no wildcard arm: a
  new rule cannot compile without a mode.
- The 10 rules this machine listed in `enforce_rules` are `Enforce`; every other rule is `Log`. `merge-auto-deletes`,
  `ask-push`, `worker-git-outside` and `heavy-ungated` are the user's open decisions and keep their current mode (`Log`).
- `[hooks] enforce` and `enforce_rules` stay readable and still win (no migration note); `HooksConfig::enforces` is the mode
  in code or either key. `Config load` reports the entries now redundant as droppable.
- The table is in `docs/headwork-guard-rules.md`.
