# The `stuck` finding names its cause (2026-11-30)

Backlog #296, from `notes/stuck-agents-analysis-2026-11-30.md` (P1).

- The cause is computed in `headwork_core::stuck` from facts the tick has, in a fixed order, and the tick fills the facts
  from the store (`ops/tick.rs`, `stuck_facts`). The review-state policy lives in core; one test per cause.
- The detail of the finding is the serialized `StuckVerdict`; the digest reads it back with the same type.
- Informational causes raise the finding without a notice and are told after the retell period, so a hung shell or job is
  never silent for good. They stay in the digest.
- The key is `stuck:<session>`. The detail is refreshed each tick; a change of cause to an actionable one is told once
  and resets the retell clock.
- A shell counts as a background wait only when the session's `claude` process is known; with it unknown
  `busy_facts` assumes a shell runs, which would hide a real stall.
- A finished or failed review is a cause only while no pull request is merged, so a merged lead reads "PR merged".
- Checks failed and conflicts on a pull request are not in the store (only `open`, `merged`, `closed`), so they are left
  out; adding them needs the git host adapter to read check state first.
- The first tick after an upgrade may tell once for a stuck finding whose old key is gone. No store migration.
