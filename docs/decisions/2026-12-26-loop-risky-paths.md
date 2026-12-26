# 2026-12-26: a loop's pull request on a risky path waits for the user's merge (#870)

`docs/internals.md`, "Improvement loops", describes the result. The brief left these open:

- **A `Merge` answer counts for the pull request its question names, and only when it starts with `Good`.** Elsewhere one
  answered `Merge` ask releases every later merge of the task. A loop merges many pull requests in one task, so that would end
  the hold after its first one. A time cut ("answered after the last merge") was dropped: a merge's time is recorded only by a
  later poll. It is not tied to the head commit, as no `Merge` answer is.
- **A loop merges only with `headwork wait --merge`,** which alone reads the pull request's files. The new rule
  `merge-loop-unchecked` blocks every other merge from the start, unlike the logged merge rules: logging would let a risky
  pull request merge unattended, which is what the item is against.
- **A delivery-script project's loop runs the script with `--no-merge`** and merges with the wait. Whatever the script does
  only when it merges is skipped for loops; none are switched on yet (#872).
- **`[loop] ask_paths` is one list for all projects,** like the rest of `[loop]`; its default names headwork's own paths.
- **The charter's frozen areas are not paths here,** though the plan named them: they are areas of features, and the loop
  rules (#869) forbid picking them.
