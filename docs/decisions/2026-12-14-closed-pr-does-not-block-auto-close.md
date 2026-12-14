# A pull request that is no longer open does not block the auto close

Backlog #94. Item 92 passed its planned review (0 findings) but its lead still had to ask the user to close: the task had
recorded a duplicate pull request that was closed unmerged, and `ops::close::is_clean` counted any recorded pull request
as unclean, so `done` was refused as `lead-close-unasked`. This refines `2026-11-30-close-clean-without-pr.md`.

- `is_clean` blocks only on a recorded pull request still `open`. A merged one (also beside a closed duplicate recorded
  after it, where `PrLookup::end()` takes the newest and reads `closed`) and one closed unmerged no longer block. The
  report must still have been sent, and the review, ask, job and part conditions are unchanged. The review stays
  automatic for every task, interactive or not.
- Accepted: a task whose only pull request was closed unmerged (abandoned, not a duplicate) now closes without the
  Close ask once its report is sent; the report is where the worker says so, and `done` still ran its checks.
- Accepted: the state is the stored one, as fresh as the last tick, like every stored-pull-request check.
- A teammate's pull request the task never recorded cannot be told merged; backlog #98 covers adopting it.
