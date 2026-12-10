# 2026-12-10: Several consoles at once, and `--project` for a main checkout

Backlog #569. The console (`2026-12-09-console-session.md`) ran one at a time, always in `<home>/console/`. The user chose
several consoles, each in its own tab, and a way to run one in a project's main checkout; the console's rules and guard stay
exactly as they are, by the user's choice.

- **Several.** `headwork console --new` starts another console while one runs; plain `headwork console` focuses the newest
  live one, or starts one when none runs. Each opens as a tab of the `headwork console` workspace titled `console`,
  `console-2`, ... (the lowest number no live console holds). The title is the session's `rc_name`, so it is also its Remote
  Control name. The pane runs `headwork console --here --new --name <title>`; the console keeps the title unless a live console took it in the meantime, then it takes the lowest free one, so two quick opens never share a tab or Remote Control name.
  `--continue` resumes the newest ended console conversation, whichever other consoles run, in the folder that row ran in (transcripts are per folder; `--project` naming another folder is refused), under the opener's title when free, else the lowest free one. No migration: role `console` was
  already allowed and nothing made it unique. `Store::live_console_session` became `live_console_sessions` (newest first),
  `Board.console` a list, and `ops::console::live_only` drops each row whose launcher is gone.
- **`--project P`.** The console runs in P's configured main checkout, so P's `CLAUDE.md` is its context for analysis. The guard
  does not move: the console's writable roots are the scratchpad and `config.toml`, so edits there are refused, as are git
  writes and builds. An unknown project is an error that names the known ones, also while a console runs. Without `--new`, `--project P` focuses the console already running in P's checkout and otherwise starts one, so it is never silently ignored. The project is not stored on the row: a
  console's folder is recorded (`sessions.dir`) and the Machine panel names the project whose main checkout it is.
- **Project hooks.** me-sim's and me-studio's `.claude/settings.json` hold permission lists only, no hooks, and headwork's and
  me-sim-site's checkouts hold none, so no project hook refuses a session with no task; `--project` is allowed for every
  configured project. A project that adds a hook expecting a task later is the place to refuse it in `ops::console::run_dir`.
- **Dashboard.** The Machine panel lists every live console (title, project or none, age) with a Focus button each, and a New
  console button with an optional project pick. `POST /api/console` takes `{new?, project?, session?}`: `session` focuses that
  live console (the Focus button), `new` starts another, `project` picks the folder; `new` with `session` is a 400.
  `GET /api/machine` answers `console` as a list and `projects` for the pick.
- **Cost.** Each console counts as a live session (`[watch] many_sessions`, the room for go-starts); that is intended.
