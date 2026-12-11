# Doctor checks every config-dependent refusal

Date: 2026-12-11

Backlog #635. Every refusal a config value can trigger has a `headwork doctor` check (table in `docs/internals.md`, "Doctor: config refusals"). Decided with the user: an empty `models.allowed` means every model (`Config::allowed_models` now matches `ModelsConfig::allows`), a check Fails only where every task of a kind or project breaks and Warns otherwise, and the `user-only-scope` heuristic is included as a Warn.

- The pure checks (`models-allowed`, `kinds-known`, `user-only-scope`) are `Config::lint` in core; the disk and git checks are a doctor submodule.
- `[models]`, `reviews.lead_model`, `reviews.flows` and `[epics]` are retired config keys, now constants in code, so a config file cannot set them; their lints guard the in-code values and the structs tests build.
- A kind counts as known when it is built in (`code`, `explore`, `review`, `silent`) or named by two different lists (a project's `jobs` table is a list), so a custom kind that only `main_only` names warns once.
- `project-scripts` resolves the first word that is not an interpreter (bash, sh, python, node, pwsh, cmd) after filling placeholders with dummy values, in the main checkout or on PATH, and Warns when the word is shell syntax it cannot judge.
