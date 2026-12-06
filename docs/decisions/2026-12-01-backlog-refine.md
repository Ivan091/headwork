# 2026-12-01: backlog refine applies only what the item's own words decide

Backlog #319 (epic #315). `headwork backlog refine` lists open items that need cleanup in eight kinds; `--apply` and the
daily tick change only a date written in the text (into `not_before`) and a wait written in the text (into a block for a
decision or an event). Everything that needs reading code or judging value (done, cancel, group, move project, rewrite)
stays a proposal for the user, because a wrong guess there loses work, while a wrong date or block costs one `backlog edit` or
`backlog unblock`.

The block needed a new `MoveVia::Refine`: the guard lets headwork block only for `depends`, `task_lost` and `partial`, and
only that move lets it block an item in the backlog for `decision` or `event`. The text matching is plain phrase search, with
no model, whole words only, and a date in a file name or after `before`, `by`, `until`, `due` is not read: a false hit on a safe kind is undone with one verb and was listed in the digest as `refined for you`.

Also taken: `[backlog] stale_days` is 14 days (the brief's number); the daily run is on by default (`[backlog] refine = true`),
keyed to `[digest] push_hour` so its changes are in that day's digest; the detector reads the newest 30 merged pull requests,
only in the plain `refine`, never in the apply (the safe kinds need none, and a slow `gh` must not hold the tick); an item is
refined at most once per kind, so a change the user undid stays undone.

Added 2026-12-06: the weekly explorer also does the judgement work of deduplicating, merging and grouping, which no detector
can do. It is report only, one proposal per accept-or-reject, and the orchestrator applies what the user approves.
