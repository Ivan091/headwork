# The `stuck` finding names its cause (2026-11-30)

Backlog #296, from `notes/stuck-agents-analysis-2026-11-30.md` (P1).

- The cause is computed in `headwork_core::stuck` from facts the tick has, in a fixed order, and the tick fills the facts
  from the store (`ops/tick.rs`, `stuck_facts`). One test per cause.
- Informational causes (open ask, own job or background wait, reviewer waiting on its lead) raise the finding with no
  notice; the digest skips informational findings.
- The key includes the cause word so a finding whose cause changes raises a new notice instead of staying silent.
- Checks failed and conflicts on a pull request are not in the store (only `open`, `merged`, `closed`), so they are left
  out; adding them needs the git host adapter to read check state first.
- A finished or failed review counts as a cause only while no pull request is merged, so a merged lead reads "PR merged".
- No store migration.
