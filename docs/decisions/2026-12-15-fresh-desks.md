# 2026-12-15: Fresh, independent desks and consoles on demand

Date: 2026-12-15. Backlog #766. Amends `docs/decisions/2026-12-10-several-consoles.md` and `docs/decisions/2026-12-11-desk-session.md`.

## Decision

The user's choices at the analysis:

- **Independent sessions.** Each desk and console stays its own conversation, sharing only the store. No coordination.
- **The desk starts by default.** Plain `headwork desk` starts a new desk every time; `--focus` focuses the newest live one
  (with `--project P`, the one in P's checkout) and starts one only when none runs. `--new` stays accepted and does nothing.
- **The console focuses.** `headwork console` keeps focusing the newest live console; `--new` starts another.
- **`/clear` is the refresh.** It already keeps the row live, adopts the new conversation and injects the rules again; hook
  tests for both roles and a line in the rules and `docs/operations.md` say so.
- **Open tools.** The console tier gains `desk_open` and `console_open` (optional `project`), each starting a new session
  through `ops::console::open`, so from the phone a console or desk opens another on the PC.
- **Two guards.** An ask is answered once (`Store::answer_ask` updates only a waiting ask and fails with `AskNotWaiting`;
  `ops::answer` refuses with the first answer and runs no follow-up). The desk and console settings files are written to a
  temporary file and renamed, so desks launched at once never tear them.

## Dropped

Session names, logging which session acted, a double-start guard, a change to `leftovers clear`, a board line, and a
claim about what `--continue` does.
