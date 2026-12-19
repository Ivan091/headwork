# 2026-11-29: the dashboard's write API (idea flow F3)

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Phase F3 of the idea flow (`S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, section 5; `docs/history/dashboard.md`,
section 8a) opens the first writes on the dashboard: backlog acts only, as the user, through the CLI's ops. Choices the
proposal left open:

- **Audit by event, not by a `via` on the move.** The proposal said `via: "dash"` in the event. `MoveVia` tells the guard why
  a move is made (plain, spawn, analyze, analysis); a dashboard write is a plain user act to the guard, so it is not a
  `MoveVia`. Each admitted write logs its own `dash-write` event (`{action, items, status, error?, warning?, refused?}`, actor user) after the ops' own
  events, which keeps the store and guard untouched (no migration) and records the ops' refusals too. A request refused
  before admission (origin, type, token, size, body) is not logged: an unauthenticated page must not be able to write to
  the store at all. An admitted write that cannot open the home, config, store or host answers 500 without an event: the
  store it would log to may be the thing that failed.
- **Token source.** 32 bytes from two version-4 UUIDs (`uuid` already uses the system's random source), 244 random bits,
  rather than a new dependency. Compared in constant time once it parses as 64 hex digits.
- **Token hand-over: the server opens its own page; a file per port, not the environment.** (Superseded in part by
  `2026-12-04-dashboard-token-persists.md`: a server now takes the saved token, and `--keep-token` is ignored.) Each server makes its token,
  binds the port, saves the token in `<home>/dash-token-<port>`, and only then, with `--open`, opens its page with that
  token, so no page races a server still starting and no stale file from an earlier run is opened. `ops::dash::ensure`
  makes and saves nothing; it starts `headwork dash --port <port>` (plus `--open` when `[dash] open`). The hidden
  `--keep-token` is passed only to the replacement an update starts, and only when the old server's save succeeded, so an
  open page keeps writing across the update exactly when the saved token is its own. An environment variable would be
  inherited by every child the server spawns. `headwork dash --open` on a running server opens that port's page with its
  saved token; when none is saved it opens the read-only page and says why and how to get a writable one (stop that
  server, run `headwork dash --open` again), instead of failing to bind.
  The file is written whole and renamed into place, 0600 on Unix; on Windows it inherits the profile folder's access
  list. The user's own processes can read it, and could open the store anyway; the threats are a web page and another
  account, which can read neither.
- **One write at a time, never waited on.** A process-wide lock in `Writes` serializes writes, because `spawn_linked`
  checks, spawns and then links without a store-level claim; two writes on one item could otherwise start two tasks. A
  write takes it with `try_lock`: while another write holds it, the write is answered 503 ("another write is running; try
  again") at once, after admission and parsing and without an event, so no request worker waits on a slow spawn and reads
  stay served. The answer and the guard travel together as a `HeldAnswer`, whose only way out sends the response and then
  drops the guard; the restart after an update takes the same lock (blocking) before it exits, so it never cuts a write
  between its spawn and its link, nor a finished write's response.
- **Status codes, fail safe.** 409 for a refusal; 500 for broken infrastructure, decided by the first typed cause in the
  error's chain: a `StoreError` by an exhaustive match with no wildcard arm (a new variant forces a choice), an I/O, JSON,
  config or adapter error (terminal host, process, git host, notes, trust, worktree, gate, release, timed run) 500. An
  error with no typed cause is 409: the ops raise their refusals with `bail!` as plain messages, and keep every
  infrastructure failure as the typed cause under their context (a respawn's undo notes are added as context, not
  folded into a new message). A write that moved its item answers 500 when its spawn failed, its task runs unlinked, or
  its own task's pane could not be opened; another queued task's failed pane, an uncounted retry and a lost note are a
  `warning`. A cancel answers 500 when any item failed with 500, else 200 when one was cancelled, else 409.
- **Known limit.** A worker session can read the token file and `POST` as the user; the guard's `worker-backlog-cli` covers
  the CLI only. Since 2026-11-29 the guard rule `worker-dash-write` (shadow first) refuses a worker's or explorer's Bash
  command that names a `dash-token-*` file or sends a write to a loopback `/api/items` route, with a hint to the backlog
  tools; it misses runtime-built URLs, script files, the Read tool and PowerShell calls.
- **Origin absent is admitted.** A browser always sends `Origin` on a cross-site `POST`, so a missing one is a non-browser
  client, which needs the token anyway. `Sec-Fetch-Site` is checked when sent as a second layer.
- **Start of an idea never analyzed is refused** (the user's Q1 answer (b)): the start route unblocks an analysis under
  review and otherwise runs `backlog start`, whose guard refuses an item never analyzed.
- **Retry** is `ops::resume_backlog::retry`, the resume's own respawn (brief from the stored plan, "Before the restart"
  handoff, undo of a half-spawned task, `count_respawn`), so there is one respawn path. Who may be retried is the pure
  core guard `backlog::retry_refusal` over `RetryFacts`: an analyzed plain top-level item blocked `task_lost` or
  `partial`; an epic child (its runner respawns it), an epic, an item never analyzed and an item whose lost task was its
  analyzer (re-analyze it) are refused with 409. The resume's respawn cap and its rule for a dropped task do not apply: a
  retry is the user's own act, which overrides a drop, and it is counted. There is no CLI verb for it yet; F5's Retry button is its first caller.
- **Reanalyze answers** are folded into the one note `backlog analyze` takes (`Answer <n>: <text>`, joined by `; `), so the
  analyzer's brief quotes them and the item keeps them as a note line.
