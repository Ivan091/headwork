# 2026-12-24: a part excuses its lead only when it will wake it (#975)

The `Stop` gate and the tick counted every part that was not `closed` as something that would wake its lead. Four gaps of
5.0 h (12-18 to 12-20) had a part that had delivered its review, gone quiet, failed or was closing.

`headwork_core::wake::part_wakes` is now the one rule, read by the gate and the tick (`ops/wake.rs` gathers its facts):

- The reviewer of the lead's open review wakes it until the findings are delivered, even failed or interrupted, since the
  review watch replaces it or tells the lead.
- Any other part wakes it unless failed, dropped, interrupted or closing; a closing part of a lead whose
  pull request merged, with none left open, still counts, since the close follows.
- A part that would count is quiet, and does not, after `QUIET_NUDGE_S` without a hook event with no ask open, no dialog
  waiting and no job, background work or shell. A part with no live session, or whose `claude` pid is unknown, is never
  quiet.

The tick names such a lead's cause `part-quiet` and its quiet nudge types one line for it. The quiet nudge also types the
`review-findings`, `review-finished` and `review-failed` lines and looks at `merged` leads.

Choices the plan left open:

- The review lines are not typed by the quiet nudge while a part will wake the lead: "report and call done" would be
  wrong with a part still at work. The per-cause nudge is unchanged.
- A line the quiet nudge typed counts as nudged for the per-cause stage and for freeing the idle slot, so the lead still
  gives up its slot.
- A part that leads its own review is judged by the same rule in the tick as well as in the gate.
- `lead-parts-live` and the slot and board counts still count every part that is not closed.

#852 (one quiet-worker mechanism) can build on `part_wakes`, `LeadParts` and the `part-quiet` cause.
