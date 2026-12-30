# A fetch that lost a ref is run again

The release run of `e84507e0` failed the eval case `epic`: the third stage's `git fetch origin` overlapped the fetch
`headwork` runs in the main checkout as it closes the second stage's task (`delete_empty_branch`, `fetch_upstream`).
Worktrees share `refs/remotes/`, so the slower one ends with `cannot lock ref ... is at X but expected Y`.

- Such a fetch runs again, three times at most: the fake claude's `run` step, as a worker would; `fetch_upstream`,
  where a lost race kept a merged branch; and the self-update's fetch, where it left the checkout behind the release.
  Any other failure ends at once.
- Only that message counts. A `.lock` file that exists is not retried: it may be a stale one.
- `fetch_origin` (the review base) and the notes fetch are not retried: the first ignores its error and the other
  fetch has written the ref; the second reports it and reads again next time.
