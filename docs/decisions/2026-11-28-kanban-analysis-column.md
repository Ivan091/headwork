# 2026-11-28: the kanban Analysis column is derived, with no migration

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Superseded by `2026-11-29-board-columns.md`: the derived Analysis column and `needs_analysis` are gone.

Backlog #228, phase K4. The first column, Analysis, holds the Backlog items no agent has analyzed yet. "Analyzed" is not
stored: an item waits there while it is a plain Backlog item owned by an agent with no epic parent, no task and no note
starting with `analyzed` (`core::kanban::needs_analysis`). Splitting it (the epic explorer turns it into an epic whose
children have a parent), starting a task on it, or an agent's note `analyzed: no split needed` takes it out. An item owned by
the user never lands there. The store records who added an item no more than it does today, so the orchestrator's own items
also wait for the marker; the note is the cheap way out. The board stays read only. No migration, so P6's 0035 is free.
