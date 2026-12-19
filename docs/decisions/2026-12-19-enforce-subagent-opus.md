# 2026-12-19, subagent-opus enforced

`headwork shadow-report` (2026-11-14 to 2026-12-18) shows two would-deny samples of `subagent-opus`, both before 2026-12-14 and
both an `Agent` call on Opus without a reason; none came from a review part (exempt through `scope.reviewer`), the desk or a lead.
No legitimate work would have been blocked, so the rule moves from `Log` to `Enforce` (#847, epic #842).

- `Agent` and `Task` on Opus without an `Opus because:` line are refused; `part_spawn` on Opus already refused without `opus_reason`.
  Fable keeps its `Allow` ask (`worker-fable`).
- `default_model` in `crates/core/src/flags/table.rs` documents the one model ladder; `rules/worker.md`, `rules/lead.md` and
  `rules/explorer.md` point at it in one line.
- Opus share is read from `headwork usage --by delegation` until `headwork numbers` lands (#843). Target: at most 25% of worker
  subagent cost, read four weeks after the merge.

Review 343 corrected the ladder cut: the flag table decides only the model of a task start, so the criteria for a subagent or
part model (Haiku, Sonnet, Opus with a reason, one Opus retry) stay as one short line in `rules/worker.md` and `rules/lead.md`,
the text agents actually read; `rules/explorer.md` keeps naming the table's picks; the `default_model` doc is back to what the
function computes.
