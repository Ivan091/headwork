# 2026-12-08: stalled epic children show as findings (#515)

- `epic-child-skipped` and a day-old `item-held` were logged once and read by nobody. The tick's `epics` stage now keeps
  `epic-child-stalled:<item>` and `item-held-long:<item>` while the item is open with no live worker task, so a stalled epic
  no longer looks like a running one.
- Both findings show in the digest at once (no `finding_hours` wait), with the item, the reason and the next step.
  `epic-child-stalled` is a failure kind (it pushes under `[notify] push = "failures"`); `item-held-long` is digest-only.
- The ticket view carries the skip reason as `stalled`; the ticket page shows Start for it, which `start_item` accepts for a
  skipped child since #512.
- The hold age is 24 hours, a constant, not a config key: nothing needed a different value.
