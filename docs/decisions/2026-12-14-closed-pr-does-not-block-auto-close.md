# A pull request closed unmerged does not block the auto close

Backlog #94. Item 92 passed its planned review (0 findings) but its lead still had to ask the user to close: the task had
recorded a duplicate pull request that was closed unmerged, and `ops::close::is_clean` counted any recorded pull request
as unclean, so `done` was refused as `lead-close-unasked`.

- `is_clean` ignores recorded pull requests in state `closed`; an open one still blocks, a merged one is handled by the
  `merged` argument. The review stays automatic for every task, interactive or not.
- A teammate's pull request the task never recorded cannot be told merged; that case is unchanged.
