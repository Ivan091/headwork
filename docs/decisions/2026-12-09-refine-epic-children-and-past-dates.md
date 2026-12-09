# Refine: epic children and past dates (2026-12-09)

Backlog #500. `headwork backlog refine` raised two false findings.

- `project-mismatch` skips an item whose epic (`parent`) is filed in the item's own project, the epic being found among
  the open and done items. A child naming another project in the text of an epic of its own project, such as #381 and
  #483 under #223, is about that project's contact with its own, not misfiled. A child whose epic is in neither list, or
  in another project, is still checked. No "named as the subject" heuristic: it would guess where the user's words do
  not say.
- `date-in-text` proposes the first date later than the item's `added` date. A date on or before the day the item was
  added is a record of when something happened (`User request, 2026-12-08: ...`), not a day to wait for. With no `added`
  date the first date is taken as before.
