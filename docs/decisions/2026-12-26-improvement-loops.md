# 2026-12-26: improvement loops are switched on (#872, epic #863)

`docs/internals.md`, "Improvement loops", describes the result.

- **A loop is a standing session with a goal.** It is its own analyst and implementer and ships one pull request per change, so
  it adds no second planning path and no new kind of hands.
- **Agents' backlog powers wait until after 2027-12-18.** No agent adds, orders, cancels or self-approves items, and no agent
  sets or ends a loop. They come back only if the loop numbers show that one session per goal is the bottleneck.
- **`--loop off` ends the loop and its `keep`**, because the loop set it; `--keep on` in the same edit holds on to it. A `keep`
  the item had before the loop goes too, since the item does not remember who set it. On an item with no loop `off` changes
  nothing.
- **An edit reaches the next task, not the running one**, as for `keep`. To stop a running loop, release it.
- **`keep off` is refused on an item with a loop**: its spawn would set `keep` again.
- **The plan tools take the loop fields and always refuse them**, so an explorer or analyzer that tries hears why instead of
  having the field dropped.
- **The number for the feature test:** untouched loop merges (`loop_untouched`), at least 5 a week 30 days after the switch,
  with under 1 in 10 reverted (`loop_reverted_30d`).
