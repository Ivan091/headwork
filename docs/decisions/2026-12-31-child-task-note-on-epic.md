# 2026-12-31: a child's task may store a note on its epic

A task whose live item is an epic's child may store a `note` with a `body` and no `path` on that epic with
`item_output_add` (backlog #1144). The user accepted this on 2026-12-30.

- The link to the epic grants it, not a line in the brief: a line has to be known by every brief author and needs a parser.
- Notes only: reports, plans and decisions on an epic are its own, and a child could replace its plan.
- It replaces only the same task's earlier note of that title (`Replaces::Own`); anyone else's stays current beside it.
- Siblings, reviewer parts and `headwork backlog output add` stay refused, and the refusal says the epic takes a note.

Rejected: never allowing it and writing briefs that do not ask, which rests on every author following a written rule; and
changing only the refusal text.
