# Lighter `pr_comments` and `runaway` passes

- `pr_comments` reads a live task's pull request only when the listing shows an `updatedAt` past its stamp, it has no stamp,
  or the daily window is due; the unconditional read of live tasks' pull requests is gone.
- `runaway` walks at most once an hour per loop (`RUNAWAY_WALK_EVERY_S`, in `TickCache`) and on the first pass after a start.
  The stamp lives in the loop's memory, not the store, so a new process walks at once; the growth check divides by the
  time since the last walk. The delays: no comment is missed, a runaway file is found up to 1 h later.
