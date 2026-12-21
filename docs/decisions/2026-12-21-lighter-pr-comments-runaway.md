# Lighter `pr_comments` and `runaway` passes

Supersedes the live-task rule of `2026-12-11-pr-comments-batched.md` and `2026-12-19-pr-comments-listing-watermark.md`
(every pull request of a live task is read on each pass).

- `pr_comments` reads a live task's pull request only when the listing shows an `updatedAt` past its stamp, it has no stamp,
  its repository could not be listed, or the daily window is due. Cost: a change the host does not stamp in `updatedAt` (a thread
  resolved by hand, a comment deleted) reaches the tick at the daily window, up to a day late, and a resolved-thread
  comment can hold the Stop gate and `done` until then. The brief fixed this trade (`updatedAt` rule for live tasks, the daily
  window as the safety net).
- `runaway` walks at most once an hour (`RUNAWAY_WALK_EVERY_S`) and on the first pass after a start (`TickCache`). The time
  of the last walk is stored with the samples (`machine.runaway_sampled_at`, migration 0078, set with `replace_file_samples`
  after a walk that succeeded), so a failed walk is retried next pass, and growth is divided by the age of the samples whoever
  took them (the loop or a one-shot `headwork tick`).
- Costs: a runaway file is found up to 1 h later, and its kill (a shadow stage) with it; `disks` still reacts every pass.
  The time to find it holds for the size limit (`file`, 20 GB by default). Growth is a per-minute rate averaged over the
  age of the samples, so on an hourly walk with the defaults (1 GiB/min, 20 GB) it would need about 60 GiB in the hour,
  and the size limit fires first: growth is effectively judged only on young samples (the first walk after a start, a
  one-shot `headwork tick`). The real bound on a fast writer is the size limit at the next walk plus `disks` on every pass.
  A skipped walk leaves the standing `runaway` finding as it is.
