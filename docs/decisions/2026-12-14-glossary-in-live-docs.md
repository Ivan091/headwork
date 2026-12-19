# 2026-12-14: The glossary lives in `docs/glossary.md`

Backlog #93. The glossary in `docs/history/design.md` is the root and child era, so the current one is `docs/glossary.md`, linked from the
README and CLAUDE.md; design.md keeps its own as history with a pointer. Choices taken while compiling it: the effective merge
default is the flag table's (`auto`, except `done_check` kinds and `human` projects), not `MergeMode::default()`, which is only
the enum's fallback; "slot" in `takes_slot`, `SlotClaim` and old texts is the retired worker slot (session caps went on 2026-12-03)
and is documented, not renamed; `task_drop` and `task_cancel` stay two tools that differ in the recorded reason; the board
has six columns, so `board --items` says so.
