# 2026-12-18: no hookless fallback; the degraded-mode promise is deleted

Item #837, option B. `docs/history/design.md` (Risks, "Work policies") and `docs/research.md` promised a degraded mode for a
machine whose managed settings set `allowManagedHooksOnly`: spawn-time `--settings` with `permissions.deny`, per-role
`--disallowedTools`, and `doctor` naming the rules that are only soft. It was never built, and it is not going to be:
headwork needs plugin hooks, and a machine that turns them off is not supported.

Why: in the strategy grill (#841, answer 1b, 2026-12-18) the user said headwork already runs on the work machine with
plugin hooks allowed. A static `permissions.deny` or `--disallowedTools` list cannot express the argument- and
state-aware rules (`claude-plugin-dir`, `heavy-ungated`, the commit and push guards), and it replaces neither the
SessionStart rules nor the Stop blocks and reports. It moves no number (the feature test of #841). Claude Code documents
that with `allowManagedHooksOnly` only managed and SDK hooks load, so the hooks of a `--plugin-dir` plugin would not run;
no trial was run to confirm it.

What reopens it: a machine the user uses that turns plugin hooks off. The residue for then: such a session would sit in
`starting` with no SessionStart, and no check names that cause today.
