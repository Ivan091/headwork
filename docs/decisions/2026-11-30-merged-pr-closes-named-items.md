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
