# One meaning per word

Item #857 (epic #842). The user accepted all six proposals of the round.

- The `Review` ask is the `Merge` ask. `is_review_header` accepts both headers, so asks raised under the old one keep working; the stored kind `review` is unchanged.
- The item stage after an analysis is `decision`; "review" means code review only.
- "gate" means only the CPU/GPU gate; CI is "checks"; `done_check` is "your check" in prose. The `gate` job of `gate.yml` and the `done_check` key keep their names.
- "park" means the machine park; the `parked` task state keeps its stored value; the item word is `backlog later`.
- "lead" is retired in prose: a task and its parts. `rules/lead.md`, the stored `lead` values and CLI flags stay until a store migration with an alias makes the rename safe. "Keep task" is "standing session".
- Remaining rows: "hold" in prose is a start hold (the On hold and Paused columns are column names, defined under board columns), "blocked" is the item status (a report says "reports blocked"), tick findings are tick conditions in prose, "slot" is only the gate slot.
- The glossary table "Words with several meanings" is empty.
