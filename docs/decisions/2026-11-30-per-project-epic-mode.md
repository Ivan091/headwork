# 2026-11-30: each project chooses how its epics run, and an integration epic can ship its finished stages first

Backlog #323, from `notes/ideas/310-feature-branches-for-all.md` (model A: feature branch with parallel stages; model B: one
stage at a time straight to the default branch).

1. **Per-project keys.** `epic_max_parallel` and `epic_integration` under `[projects.<p>]`, also allowed in `.headwork.toml`
   (`OVERLAY_KEYS`; the machine config wins). Effective values: `max_parallel_for(project)` is the project's key, else
   `[epics] max_parallel`; `integration_for(project)` is the project's key, else `[epics] integration` and not a cap of 1.
2. **Cap 1 is model B.** The cap of 1 turns the integration default off for the project, so stages merge to the default
   branch; `epic_integration = true` keeps a branch with one stage at a time. `epic_step` starts no early child under a cap
   of 1 (it could not fit anyway: the code-done dependency is live).
3. **Hand path.** `spawn_linked` refuses starting a child of an epic whose project caps at 1 while another non-explore child is
   in progress, naming it (`Store::live_stage_of_epic`). The claim in the store already took the cap as an argument, so the
   runner needed only the per-project value.
4. **Integrate now.** `Store::integrate_epic_now` moves the open children (not in progress) to a follow-up epic, in
   progress, same project and section, text `<epic text> (rest, split from epic #N)`, and adds the integration child with no
   dependencies. A stage in progress is refused rather than moved: its task's base is the epic branch. The follow-up epic
   starts with no branch and gets its own when its first stage starts. No migration.
