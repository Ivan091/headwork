# 2026-12-03: a merged lead whose planned review never started is clean (backlog #433)

`ops::close::is_clean` returned false for a merged task with a planned review (`tasks.review_plan`) and no review row.
A planned review is requested at the lead's first `report` with status `review` or at its `done`; a lead that merged
under `merge: auto` without either never had one, so `close_go` stayed `Awaiting` and neither the lead's `done` nor the
tick's merged-grace close could finish it (tasks 698 to 701 idled 5 to 7 hours).

Choice: the merge was the gate. A merged task with no review row is clean; the newest review, when one exists, must
still be done or cancelled, and an open review, ask, job, live part, `keep` or `close-kept` still make it unclean.
`done` on a task already `merged` no longer starts the planned review (it would review merged code and block the close).
`confirm` mode and `merge: ask` tasks are unchanged: `confirm` still waits for the user's go.

Follow-up to `2026-11-29` close-auto-when-clean: its "a planned review has run" condition now reads "a review that ran
has finished".
