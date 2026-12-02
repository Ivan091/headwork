# 2026-12-02: Reopen takes a done review back to delivered; a merged pull request gets a backlog item

`headwork review reopen` reuses `user-kept` and `user-dropped` for the user's reversal, so the finding table needs no
migration; `FindingBy::User` and the `review-finding` event already say who decided.

A finished review is the usual case, since the user reads the digest in the morning, so `done` gets one new trigger,
`reopen`, to `delivered`, guarded on a finding waiting on the lead. It is allowed only while the lead task is live, has no
other open review, its pull request is not merged and no merge is under way (the task is on `merge auto`, or one of its asks
was answered `Good, merge...`); the review's `finished_at`, `outcome` and `summary` are cleared so a later finish records
them again. Where that does not hold, the finding is still marked `user-kept` and an agent-owned backlog item in the
project carries the fix, linked after the reviewed item (the link is dropped, with a note, when the dependency guard
refuses it). A drop on a finished review is refused: the fix is already in.

An open review takes the change in place (no new transition); only the user and the orchestrator may reopen. Whether a merge
is under way is read from the task's merge mode and from asks answered with a merge after the review finished: free text,
so a structured approval fact would be firmer, and is left for later.

The mover of the item is the actor of the call, so a worker session cannot reopen; the MCP tool for the orchestrator is left
out, since the CLI serves it.
