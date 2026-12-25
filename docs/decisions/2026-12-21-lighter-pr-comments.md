# Lighter `pr_comments` passes

Supersedes the live-task rule of `2026-12-11-pr-comments-batched.md` and `2026-12-19-pr-comments-listing-watermark.md`
(every pull request of a live task is read on each pass).

- `pr_comments` reads a live task's pull request only when the listing shows an `updatedAt` past its stamp, it has no stamp,
  its repository could not be listed, or the daily window is due. Cost: a change the host does not stamp in `updatedAt` (a thread
  resolved by hand, a comment deleted) reaches the tick at the daily window, up to a day late, and a resolved-thread
  comment can hold the Stop gate and `done` until then. The brief fixed this trade (`updatedAt` rule for live tasks, the daily
  window as the safety net).
