# What a loop shows on the board, in the digest and in the numbers (#871)

- The digest's loop lines stand under their own heading and make a digest without anything else, so the daily push tells
  what the loops did; it stays one push a day. Only loops with a cycle in the last 24 hours get a line.
- A loop's open pull request leaves the `pr` lines of `Needs you`: the loop merges it, and where the user must (a risky
  path, `merge ask`) the worker's `Merge` ask names it.
- A `reverted` cycle counts as merged (its change reached the default branch) and not as failed, so reverted stays a part
  of merged. The loop's own stop still counts it among the failures.
- "Untouched merged items from loops" is `loop_untouched`, counted per cycle: a loop's item stays in progress across many
  changes, so the per-item figure (a) cannot see them.
- Reverts are read with `git log` from the project's main checkout, only for projects with a loop pull request. Nothing is
  fetched.
