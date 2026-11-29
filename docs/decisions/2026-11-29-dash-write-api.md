# 2026-11-29: the dashboard's write API (idea flow F3)

Phase F3 of the idea flow (`S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, section 5; `docs/dashboard.md`,
section 8a) opens the first writes on the dashboard: backlog acts only, as the user, through the CLI's ops. Choices the
proposal left open:

- **Audit by event, not by a `via` on the move.** The proposal said `via: "dash"` in the event. `MoveVia` tells the guard why
  a move is made (plain, spawn, analyze, analysis); a dashboard write is a plain user act to the guard, so it is not a
  `MoveVia`. Each write logs its own `dash-write` event (`{action, items, status, error?}`, actor user) after the ops' own
  events, which keeps the store and guard untouched (no migration) and records refusals too.
- **Token source.** 32 bytes from two version-4 UUIDs (`uuid` already uses the system's random source), 244 random bits,
  rather than a new dependency. Compared in constant time once it parses as 64 hex digits.
- **Token hand-over.** `ops::dash::ensure` makes the token and passes it in `HEADWORK_DASH_TOKEN` to the detached server, so
  it can open the page with the fragment; the server an update replaces passes its token on, so an open page keeps
  writing across the update. The server saves it in `<home>/dash-token` so `headwork dash --open` on a running server opens
  a writable page instead of failing to bind. Only the user's own processes read that file, and they could open the store
  anyway; the threat is a web page, which can read neither.
- **Origin absent is admitted.** A browser always sends `Origin` on a cross-site `POST`, so a missing one is a non-browser
  client, which needs the token anyway. `Sec-Fetch-Site` is checked when sent as a second layer.
- **Start of an idea never analyzed is refused** (the user's Q1 answer (b)): the start route unblocks an analysis under
  review and otherwise runs `backlog start`, whose guard refuses an item never analyzed.
- **Retry** is a new `ops::backlog::retry`: a plain top-level item blocked `task_lost` or `partial` gets a new task from
  its stored plan through `spawn_planned` (the guard's respawn row). An epic is refused: its runner respawns lost
  children, and a lost analyzer is re-analyzed. There is no CLI verb for it yet.
- **Reanalyze answers** are folded into the one note `backlog analyze` takes (`Answer <n>: <text>`, joined by `; `), so the
  analyzer's brief quotes them and the item keeps them as a note line.
