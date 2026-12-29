# A fetch that lost a ref is run again

The release run of `e84507e0` failed the eval case `epic`: the third stage's `git fetch origin` overlapped the fetch
`headwork` runs in the main checkout as it closes the second stage's task (`delete_empty_branch`, `fetch_upstream`).
Worktrees share `refs/remotes/`, so the slower one ends with `cannot lock ref ... is at X but expected Y`.

- Both sides run such a fetch again, at most three times: the fake claude's `run` step, as a worker would, and
  `fetch_upstream`, where a lost race kept a merged branch. Any other failure ends at once.
- Only that message counts. A `.lock` file that exists is not retried: it may be a stale one.
- `fetch_origin` (the review base) and the notes fetch are not retried: the first ignores its error and the other
  fetch has written the ref; the second reports it and reads again next time.
