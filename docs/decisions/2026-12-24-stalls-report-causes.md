# The stall report follows the Stop gate as it is (#976)

`headwork usage --stalls` and the quiet hours of `headwork numbers` still named causes by exemptions the Stop gate lost on
2026-12-17 and listed sessions it exempts. The user decided:

- Review tasks and standing sessions (`keep`) are left out, with no separate line.
- An ask that was superseded was open until its first `ask-superseded` event.
- `turn-stopped`, `deny` and `would-deny` events are activity.
- Four causes for all gaps, the first that applies: `lead, part open`, `turn died`, `3 refusals`, `other`. No old names
  for old gaps and no flag for the old way of counting.

`turn died` applies only to gaps that begin after the first `turn-stopped` event in the store, because older turns ended
without one.

Quiet hours are computed from events on each run, so the figures of past weeks change. #982 compares with the corrected
figures.
