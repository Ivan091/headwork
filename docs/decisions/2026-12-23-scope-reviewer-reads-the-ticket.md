# 2026-12-23: the scope reviewer reads the ticket, from level 1

`challenge-scope` in the `code` flow runs from level 1 (Sonnet at 1 and 2, Opus at 3) and its prompt holds the ticket
(`ticket = true`). No review node was told what was asked, and an audit of merged items found criteria missed silently,
also in reviewed changes. The user accepted the extra reviewer at levels 1 and 2 although review is frozen except for
fixes (`docs/charter.md`).

Only this node and the checks of its findings see the ticket, so the other reviewers do not anchor on it. A missing
criterion is `important`; extra scope stays `doubt` and is not asked at level 1, by the prompt's own words rather than a
second prompt file. A ticket node with `each` is allowed. The `plan` flow is unchanged.

Level 2 now has seven plain reviewers against the default `[reviews] parallel` of 6, so one waits for a free slot.
The default stays.
