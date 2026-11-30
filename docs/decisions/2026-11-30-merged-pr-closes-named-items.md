# A merged pull request finishes the items it names (backlog #317)

The tick finishes an open item when a merged pull request of the item's project names it as `backlog #N` in its title, body
or a commit message. Work merged under one linked item left the others open (#274, #288, #291).

- Safe by construction: not an epic, no live task linked, status open (backlog, in progress, blocked); anything else stays.
- The done note is `named by merged pull request <url>`; `backlog reopen` undoes a wrong close.
- Each pull request is read once (event `pr-names-read`, with the url and the ids closed); a failed read is a tick-error and
  is tried again next tick.
- The guard row is `MoveVia::NamedByPr`, headwork only; the git host gained `pr_text_by_url` (`gh pr view --json
  title,body,commits`).
- Not decided here: a "closed for you" digest line and the detector (#319).
- Name syntax: the word `backlog` (any case), optionally `item` or `items` and a colon, then `#N` joined by commas, `and`,
  `&`, `+` or `/`. No verb is required: any such mention finishes the item, so a pull request that only refers to an item
  (`depends on backlog #312`) finishes it too. The done note names the pull request and `backlog reopen` undoes it; a
  verb requirement can follow if this misfires.
- Only items of the task's own project are considered, so a name in a me-sim pull request never touches a headwork item.
- Both ways a task merges reach it: the tick when it sees the merge (and for tasks in `closing`), and `begin_own_close`
  when the worker closes first. A failed read of the text is a store-neutral tick-error and is read again on the next
  tick while the task is working, in review, merged or closing; a task already closed is not revisited.
- A store error other than a guard refusal stops the pass before `pr-names-read` is written, so the pull request is read
  again.
