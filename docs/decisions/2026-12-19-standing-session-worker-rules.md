# Standing session worker rules

Date: 2026-12-19. Epic #827, item #829.

A `keep` task's rules gain `## Standing session` in `rules/worker.md`; the section is removed for every other task, and
`## Closing yourself` stays removed for keep. The tick's merged nudge for a keep task says to store the report, write a
recap and wait instead of calling `done`.

Planned review: a planned review is consumed by the first `report` with status `review`. When a keep task's pull
request merges, the tick plans again at the level of the task's latest review, unless a plan stands; a keep task with no
earlier review gets none. Other tasks are unchanged.

Choice: the level is taken from the latest review row, as the plan itself is cleared when its review is requested and
the store keeps no other copy.
