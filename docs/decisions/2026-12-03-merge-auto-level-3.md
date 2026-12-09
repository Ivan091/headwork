# `merge: auto` at review level 3, behind an enforced deletion guard (backlog #389)

Flow audit 2026-12-02, section 6, item 5. `core::flags::check_merge` refused `merge: auto` for every review of level 3,
so security, concurrency and ledger tasks kept the `Review` ask even after a strict review passed. Level 3 may now merge
unasked, but only where the one check that replaces the orchestrator's judgment on deletion work really runs.

## What keeps the ask

- **Publishing, uploads, releases** run through user-only commands, so such a task has an `allow-ask` event and
  `check_merge` refuses `auto` (`MergeRefusal::AllowAsks`), as before.
- **Ledger work** has no fact headwork can read at spawn; it stays the spawner's judgment (the rules say "not
  publishing, ledger or release work"). The publish commands that write the me-studio ledger are user-only; a change
  to ledger code itself is not detected and relies on the spawner naming `ask`.
- **Deletion work** is checked in code at the merge. The guard rule `merge-auto-deletes` refuses a `gh pr merge` of a
  task on `merge: auto` while the user has not answered a `Review` ask of the task and the pull request deletes a file
  or its deleted files cannot be read.
- **Level 3** needs `flags::strict_guarded`: `merge-auto-deletes` is in `[hooks] enforce_rules` (or `enforce` is on)
  and the project has `deliver = "pr"`. A shadow rule blocks nothing, and a project that merges inside its delivery
  script (me-sim and me-studio `scripts/ship.sh`) runs no `gh pr merge` the hook sees, so in either case level 3 keeps
  the ask (`MergeRefusal::LevelThree`). With today's machine config, which enforces neither, nothing changes until the
  user adds the rule.
- **Defaults** never give level-3 work `auto`: `MergeFacts::unnamed_mode` returns `ask` at level 3, so `auto` there is
  always named by the user, the spawner or a plan, and still checked against `strict_guarded`. A plan names `auto`
  with review 3 only where the item's project is strict_guarded when the plan is written (`PlanFields::checked_as`);
  when a start drops a planned or kept mode anyway (`MergeFacts::planned_merge`, the config changed since), it logs
  `flags-refused` with the item and the reason. A respawn keeps the replaced task's mode over the plan.

## How the deletion check works

`core::guard::merge_ask` decides from the facts the hook reads (`ops/hook.rs::merge_ask_facts`): whether a `Review` ask
of the task has the user's answer (`Store::review_answered`), and, only for an `auto` task whose ask is not known to be
answered and only for a command that merges, the files the pull request deletes. An answered ask releases every merge
before the diff is read, so a diff that cannot be read (a pull request over GitHub's diff limit, a timeout) is held only
until the user answers. A failed read of an `auto` task's diff is `MergeAsk::DeletionsUnread`, filed under
`merge-auto-deletes`, so enforcing that rule alone covers it; `merge-ask-unanswered` stays the `ask` tasks' rule. When
`epic-merge-hold` and `merge-auto-deletes` both refuse one merge, the guard reports the enforced one (`Scope::enforced`),
so a shadow epic hold never hides an enforced deletion refusal.

The files come from `gh pr diff` (`adapters::git::Gh::deleted_files`) in the repository the merge's `-R`/`--repo` names
(`MergeTarget::repo`, else the folder's), with `HOOK_GH_TIMEOUT` (6 s); an epic part's `gh pr checks` in the same
hook uses it too, so both calls end as errors inside the hook's 15 s. `deleted_in_diff` counts each `diff --git` header
followed by `deleted file mode`; a header git quoted (non-ASCII, tab, quote, backslash) is reported as written, never
skipped, and a path holding ` b/` is read from the header's two equal halves. Renames carry `rename from`/`rename to`, not `deleted file mode`, so they are not deletions.

## Known limits

The hook sees one command line: a deletion pushed in the same line as the merge, `gh pr merge --auto` that merges later,
`gh api` merges, `GH_REPO` and a `cd` before `gh` are not followed, and any answered `Review` ask releases the hold.
`strict_guarded` is read when the mode is set (plan, spawn, `merge auto`), not again when `enforce_rules` or `deliver`
change later. A `plan_edit` that sets `merge` or `review` alone is not checked against the other stored field (#240).
These were listed by review 194 and left for later; enforcing the rule closes the plain path, which is the one the
worker rules prescribe.

To enforce it, add `merge-auto-deletes` to `[hooks] enforce_rules` and to the rule list in claude-config
`docs/headwork-guard-rules.md` (outside this repository).

Superseded 2026-12-09 by `2026-12-09-one-merge-flow.md`.
