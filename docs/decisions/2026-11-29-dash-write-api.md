# 2026-11-29: the dashboard's write API (idea flow F3)

Phase F3 of the idea flow (`S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, section 5; `docs/dashboard.md`,
section 8a) opens the first writes on the dashboard: backlog acts only, as the user, through the CLI's ops. Choices the
proposal left open:

- **Audit by event, not by a `via` on the move.** The proposal said `via: "dash"` in the event. `MoveVia` tells the guard why
  a move is made (plain, spawn, analyze, analysis); a dashboard write is a plain user act to the guard, so it is not a
  `MoveVia`. Each write logs its own `dash-write` event (`{action, items, status, error?}`, actor user) after the ops' own
  events, which keeps the store and guard untouched (no migration) and records the ops' refusals too. A request refused
  before admission (origin, type, token, size, body) is not logged: an unauthenticated page must not be able to write to
  the store at all. An admitted write that cannot open the home, config, store or host answers 500 without an event: the
  store it would log to may be the thing that failed.
- **Token source.** 32 bytes from two version-4 UUIDs (`uuid` already uses the system's random source), 244 random bits,
  rather than a new dependency. Compared in constant time once it parses as 64 hex digits.
- **Token hand-over through a file per port, not the environment.** `ops::dash::ensure` saves the token in
  `<home>/dash-token-<port>` and starts the server with the hidden `--keep-token`, so it can open the page with the
  fragment; the server an update replaces starts its successor the same way, so an open page keeps writing across the
  update. An environment variable would be inherited by every child the server spawns. `headwork dash --open` on a running
  server opens that port's page with its saved token (the read-only page when none is saved) instead of failing to bind.
  The file is written whole and renamed into place, 0600 on Unix; on Windows it inherits the profile folder's access
  list. The user's own processes can read it, and could open the store anyway; the threats are a web page and another
  account, which can read neither.
- **One write at a time.** A process-wide lock in `Writes` serializes writes, because `spawn_linked` checks, spawns and
  then links without a store-level claim; two writes on one item could otherwise start two tasks. The server sends the
  response before it drops the lock, and the restart after an update takes the same lock before it exits, so it never cuts
  a write between its spawn and its link, nor a finished write's response. Writes waiting on the lock hold a worker
  thread each, so a slow spawn can delay reads too; acceptable for one user's clicks.
- **Status codes.** 409 for a refusal; 500 when an `io`, SQLite, schema, config or terminal-host error is in the chain, and when a write moved its item
  but the spawn failed or the task runs unlinked (`spawn_failed`, `unlinked`, a retry's notes).
- **Known limit.** A worker session can read the token file and `POST` as the user; the guard's `worker-backlog-cli` covers
  the CLI only. A guard rule for loopback writes belongs with the guard rules (F2's area).
- **Origin absent is admitted.** A browser always sends `Origin` on a cross-site `POST`, so a missing one is a non-browser
  client, which needs the token anyway. `Sec-Fetch-Site` is checked when sent as a second layer.
- **Start of an idea never analyzed is refused** (the user's Q1 answer (b)): the start route unblocks an analysis under
  review and otherwise runs `backlog start`, whose guard refuses an item never analyzed.
- **Retry** is `ops::resume_backlog::retry`, the resume's own respawn (brief from the stored plan, "Before the restart"
  handoff, undo of a half-spawned task, `count_respawn`), so there is one respawn path. It takes an analyzed plain
  top-level item blocked `task_lost` or `partial`; an epic child (its runner respawns it), an epic, an item never analyzed
  and an item whose lost task was its analyzer (re-analyze it) are refused. The resume's respawn cap does not apply: a
  retry is the user's own act, and it is counted. There is no CLI verb for it yet; F5's Retry button is its first caller.
- **Reanalyze answers** are folded into the one note `backlog analyze` takes (`Answer <n>: <text>`, joined by `; `), so the
  analyzer's brief quotes them and the item keeps them as a note line.
