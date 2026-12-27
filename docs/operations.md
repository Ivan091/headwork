# headwork operations

How headwork runs on this machine, moved out of `CLAUDE.md` unchanged: scheduling the tick, panes and titles, folder
trust, park and resume around a restart, and the step-0 migration with its undo and rename notes.
The words themselves are in `docs/glossary.md`.

## Scheduling the tick

`headwork tick` is idempotent and takes `tick.lock`, so a scheduler may also call it every few minutes by hand. The machine
runs the tick as one long-lived `headwork tick --loop` (`docs/decisions/2026-12-10-tick-loop-scheduling.md`). `headwork tick
--install` creates (or replaces) the one Windows scheduled task "headwork tick" from a task XML (`ops/schedule.rs`): a logon
trigger, a time trigger every 5 minutes as a watchdog (`IgnoreNew`, so it does nothing while the loop runs), no time limit, no
stop on battery, the current user, no admin, running `headworkw.exe tick --loop` beside the installed `~/.local/bin/headwork.exe`;
`headwork tick --uninstall` removes it. On macOS the same commands write and load, or unload and delete, the user launch agent
`~/Library/LaunchAgents/com.headwork.tick.plist` (`launchctl bootstrap`/`bootout gui/<uid>`, `tick --loop` with `RunAtLoad`,
`KeepAlive` and `ThrottleInterval` 30, output in `<home>/tick.log`, `ops/launchd.rs`), and `headwork doctor` (check `tick-agent`) says whether it is loaded. Sessions run either only after the
user's `Allow` tap naming that command; nothing installs it silently.

`headwork tick --loop` runs the same tick over and over in one long-lived process (`ops/tick_loop.rs`,
`docs/decisions/2026-12-09-tick-loop.md`); the scheduler starts it. It holds `<home>/tick-loop.lock`
for its life (a second `--loop` prints "a tick loop is running" and exits 0), takes `tick.lock` and writes `tick.started` for each
run like a single tick, runs every `[tick] every_s` seconds (300) counted from the end of the last run, sleeps in slices of at most
10 s against the wall clock so a suspend ends the wait (a gap over twice the interval records `tick-woke` and runs at once), reads
`config.toml` again before each run, keeps one store open (opened again after an error) and empties `tick.log` past 1 MiB. Each
run is a `tick-loop-run` event in `headwork log`. When the installed program is not the build the loop started from, or the store's
schema is newer than this build knows, it records `tick-loop-restart` and exits 75; whoever started it starts the new build: the Windows launcher, at once, and launchd.

The loop runs two kinds of pass. A full pass (every stage) runs every `[tick] every_s`; a fast pass runs only the stages that start no
child process when nothing is due (`asks`, `waiting`, `queue`, `digest`, `push_outbox`, `starts`) every `[tick] fast_s` seconds (60). Touching `<home>/tick.wake` makes the loop run a fast pass within one 10 s slice:
`headwork tick --nudge` does it, and so do the stop and session-end hooks and a console write that starts a task or answers an ask.
Each pass prints `<hh:mm:ss> tick-pass: full|fast <n> spawns <ms> ms; slowest <stage> <spawns>/<ms> ms, ...` to `tick.log` (a full pass line always ends with `; github pull_requests <spawns>/<ms> ms, pr_comments <spawns>/<ms> ms`), and the `tick` line of a pass starts with the time it began; the spawns of an hour are those of the full passes, a fast
pass starts none in a quiet state.

A tick that fails in one stage records a `tick-error` finding and goes on with the next (`Run::stage`), and inside a stage one task's failure does not stop the other tasks (`docs/internals.md`, "The tick loop"). `gh` and Zellij
calls end after 60 s. While a tick runs, `<home>/tick.started` holds its pid and start time; a run that finds the
lock held for over 15 minutes exits 1 with `tick-hung` (a standing finding, and `doctor` check `tick-hung`) and never
takes the lock from the live process.

Each stage that acts on the machine has a mode in code (`TickStage::acts` in `crates/core/src/watch.rs`); a stage in shadow mode reports a `shadow` finding and changes nothing. Four stages act. Three are the same checked close `done` makes and touching only the task's own session and worktree: the merged-grace close, the close of a reported-done task and the ending of a closing task's own session and processes (`docs/decisions/2026-12-09-tick-stage-modes-in-code.md`). The fourth, `quiet`, types one line into an idle prompt and tells the user (`docs/quiet-workers.md`). Only the closing of dropped tasks stays in shadow mode (`docs/decisions/2026-12-11-retire-hooks-enforce.md`). A merged task that never reported gets a `report` output written by the tick from its merged pull request before the close; if the pull request cannot be read the task stays open with a `tick-error`.

On Windows the task runs no console window (`ops/windowless.rs`): `tick --install` writes `headworkw.exe` beside the
program, a copy of it whose PE header names the GUI subsystem, and the task runs `headworkw.exe tick`. A program named
`headworkw` only forwards: it runs the `headwork` beside it with the same arguments under `CREATE_NO_WINDOW`, so the
tick and every console program it starts (git, gh, bash, zellij) share one console that has no window, and appends their
output to `<home>/tick.log`. It forwards to whatever `headwork` sits beside it, so hot reload and `update` need no new
launcher. A launcher started as `headworkw tick --loop` stays and supervises the loop: after exit code 75 it starts the `headwork`
again at once; after a crash with a wait of 5 s doubling to 5 min while no loop holds `tick-loop.lock`; and when `tick.started` has
held the loop's own pid past 15 minutes it ends the loop's process tree and starts it again, recorded as a `tick-loop-restart` event
with reason `tick-hung`. A plain `headworkw tick` forwards once. A task installed before this runs a single tick (or
`headwork.exe` directly and flashes a window); `doctor` (checks `tick-task`, `tick-agent`, `tick-loop`) says so, and
`headwork tick --install` (after the user's `Allow` tap, migration note `2026-12-10-tick-loop-task`) replaces it. `headwork
restart` ends the launcher first, then the loop, and starts the task again.

## macOS privacy grants

macOS keys a privacy grant (TCC) on the binary's designated requirement. An ad hoc signature, which the arm64 linker gives
every build, has the requirement `cdhash H"..."`, so each update looks like a new app and asks again. The tick, and the
Claude sessions it starts, touch Documents, Desktop, Photos, MediaLibrary and NetworkVolumes (found on 2026-12-17), so
those prompts came back on every update.

Release builds are signed by `scripts/sign-macos.sh` (the `sign the macOS binary` step of `release.yml`) with the fixed
identifier `headwork` and the certificate in the secret `MACOS_SIGNING_P12`. The requirement becomes
`identifier headwork and certificate leaf = H"<certificate hash>"`, the same for every build, so a grant given once
stays. A Developer ID is not needed: a self-signed code-signing certificate gives the same stable requirement. A Developer ID
Application certificate in the same secret works unchanged (notarization is not required for a binary `curl` fetched, as
it carries no quarantine attribute). Without the secret the script signs ad hoc with the identifier `headwork`, which still
changes the requirement per build. Local `cargo build` output stays linker-signed ad hoc and runs as before.

Secrets to add to the repository: `MACOS_SIGNING_P12` (base64 of a `.p12` holding the certificate and its private key) and
`MACOS_SIGNING_P12_PASSWORD`. Make a self-signed one once and keep the `.p12`; a new certificate means one new prompt round:

```bash
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out c.pem -days 3650 -subj "/CN=headwork-release" \
  -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -inkey k.pem -in c.pem -out headwork.p12 -passout pass:<password>
base64 < headwork.p12 | gh secret set MACOS_SIGNING_P12 --repo Ivan091/headwork
gh secret set MACOS_SIGNING_P12_PASSWORD --repo Ivan091/headwork
```

Check an installed build with `codesign -d -r- ~/.local/bin/headwork`: the requirement must name `identifier headwork` and a
certificate, not a `cdhash`.

What the tick needs on macOS, granted once to `~/.local/bin/headwork` (the launch agent's program): Full Disk Access covers
Documents, Desktop, Photos, MediaLibrary and NetworkVolumes in one grant. System Settings, Privacy & Security, Full Disk
Access, `+`, press Cmd+Shift+G, enter `~/.local/bin`, pick `headwork`, switch it on, then restart the tick
(`headwork restart`). Only a signed release build keeps the grant; the first release after this change asks one last time.

## Panes

`[layout]` in `config.toml` decides where a worker opens in its project's workspace. The default, `mode = "panes"` with
`panes = 4`, gives each worker its own pane, at most a grid of four equal quarters, two rows of two, and never a pane
smaller than a quarter: the first worker holds the whole workspace, the second takes the bottom half, the third the top
right quarter, the fourth the bottom right; a fifth and later stack as tabs on the pane with the fewest sessions (then
the largest, then the later one). Rows, not columns, because the host adapter splits only the first pane top and bottom and any other pane only side by side (Zellij places panes by its own `run`, `docs/zellij.md`). A worker takes a free pane when there is one, and no
empty pane is cut ahead of time. A worker that closes takes its pane away and the pane beside it takes the space; the
next worker splits that half back into quarters. When both workers of a row close, the other row grows into two
columns; then the next worker splits the left column, and the right one is never cut into narrow strips, so further
workers stack until the workspace empties. The workspace closes with its last worker. A pane that still holds a session
(a stacked worker) stays. `mode = "tabs"` keeps every worker a tab. Workers already open are never
moved (the host cannot move a surface). A worker's tab is titled by `[layout] title`, default `{shown}`, the name the Claude app lists (`{slug}`, `{name}`, `{role}`, `{model}`, `{effort}` and `{title}` also fill in; `docs/decisions/2026-12-19-short-session-names.md`). The pure choice is `core/src/layout.rs`. `headwork board` prints each session's
pane, or that it is a tab. Why it works this way is in `docs/history/decisions.md` (2026-11-14, split panes; 2026-11-16, panes
close with their worker; 2026-11-19, a grid of quarters). Run the real check with
`headwork gate run cpu -- cargo test -p headwork --test live -- --ignored`; it opens and closes `headwork-test` workspaces.

With `panes = 2` (or 1) the one split is side by side instead: the second worker takes the right half, left and right
with a vertical divider, later workers stack as tabs, and a closed worker's pane gives the whole workspace to the other.
A larger limit stays rows first because only rows first reaches the grid (`docs/history/decisions.md`, 2026-11-19, two panes
side by side).

`mode = "workspaces"` gives every worker a workspace of its own, titled with the task's shown name (the slug; `<project>-<slug>` when a live task of another project has the same slug) and
holding one full-screen pane: no splits, no stacked tabs, and the workspace closes with its worker. Workers opened
earlier in a project workspace stay where they are. A worker opens a short-lived helper session of its own (a separate
program in the terminal host, not an `Agent` subagent) with the `helper_tab` MCP tool: always a new tab in its own workspace, labelled
`headwork:helper`, which does not keep the workspace open when the worker closes. See `docs/history/decisions.md` (2026-11-19, one workspace per worker).
With `zellij_sessions = "one"` every workspace is a tab of the session `headwork-all`, which nothing headwork does ends
(`docs/zellij.md`, "One session"); if it ends, the desk and every worker end with it.
On the Zellij host a workspace is a session of its own unless `[machine] zellij_sessions = "project"`: then a project's
leads and tasks are tabs of one session named after the project, and the console and the desk keep sessions of their own
(`docs/zellij.md`, "Tabs"). There a closing workspace closes only its tab; the session ends with its last tab. A bare
project session or `headwork-control` is never killed by a close: only a task's own fallback session is
(`docs/decisions/2026-12-17-tests-never-end-real-processes.md`).

## A hidden Zellij session

The finding `hidden-session` and the doctor check `zellij-hidden` mean a Zellij session was started from an administrator
console, so headwork and your ordinary terminal cannot reach it (`docs/zellij.md`, "Administrator consoles"). While it
holds the name headwork wants, the desk, a console or a task start stops with a message and no second session is made.

1. Open a terminal as administrator.
2. Run the command the finding names, `zellij delete-session --force <name or id>`. Everything running in that session
   ends with it; `zellij attach <name or id>` from the same terminal shows what that is first.
3. From an ordinary terminal, run the command that was refused again (`headwork control`, `headwork desk`). A task that ran
   there comes back with `headwork resume`.

Never start headwork from an administrator terminal: it refuses to create a session there.

## Items with no task

A plain item of an agent that is `in_progress` with no live task and no open pull request for more than an hour raises the
standing finding `item-stranded:<item>` (tick stage `items`, `Store::stranded_items`). The hour counts from the newer of the
item's last status move and its linked task's last change. Epics and the user's own items (owner `user`) are left out. The
finding moves nothing. It shows at once on the board and in the "Needs you" digest, carries a notice, and is swept when a
task starts, a pull request is open or the item leaves `in_progress`.

The way out is in its line: `headwork backlog retry <id>` respawns the item. When that is refused (never analyzed and no
brief left, or its analyzer was lost), `headwork backlog block <id> --reason decision --note <why>` and then
`headwork backlog later <id>` put it back in `backlog`.

## Notification policy

`[notify] push` says which tick conditions reach the phone as a host notification:

```toml
[notify]
push = "failures"
```

- `all` (the default): every finding that carries a notice pushes, as before.
- `failures`: only failures push (`FindingId::is_failure`): a worktree that cannot be removed,
  disk stop, dead dependency, trust prompt, failed review, tick error or hang, failed update, starved gate,
  and epic or item runner trouble. Every other finding (`merged-idle`, `rules-stale`,
  ...) is digest-only: it still stands, still shows on the board and in the "Needs you" digest after
  `finding_hours`, but pushes nothing.
- Under both, asks and their reminders, the daily digest push (`push`), the stall push for a chain, the
  push outbox, the update-failed notice and the push about a quiet worker (`docs/quiet-workers.md`) are unchanged.

The policy comes from the flow audit of 2026-12-02 (section 5, backlog #393).

## Pane titles

Each worker's pane or tab is titled with its shown name (the slug, `docs/decisions/2026-12-19-short-session-names.md`), from `title` (default `{shown}`; `{name}` (`<project>-<slug>`), `{slug}`, `{role}` (`lead`, `part`, `reviewer` or `worker`), `{model}` and `{effort}` also work), set
when the pane opens, re-asserted by every tick, and by `headwork retitle [<name>]` on demand. The effort is the stored
one, else the level Claude's settings give the model (`ops/effort.rs`), else `medium`; spawn stores it. `?` shows only when
it cannot be told. See `docs/history/decisions.md` (2026-11-14, pane titles).

## Folder trust

Claude Code keeps folder trust per repository in its state file (`~/.claude.json`, `projects["<path>"].hasTrustDialogAccepted`);
a task worktree inherits its main repository's trust, a parent folder's does not reach a repository inside it. So before a
task's session starts (spawn and resume) and in `headwork doctor` (check `trust`), headwork sets that one field for the
`main` folder of the task's project, keyed the way Claude Code writes it (forward slashes, upper-case drive letter), and
logs `trust-granted` (or `trust-error`, which never stops the spawn). Only configured `main` folders, never another key or
setting. The write is atomic (a temp file renamed over it), the previous version goes to `~/.claude.json.headwork-backup`,
and nothing prints the file's contents. The file is `$HEADWORK_CLAUDE_JSON`, else `$CLAUDE_CONFIG_DIR/.claude.json`, else
`~/.claude.json`; tests point `HEADWORK_CLAUDE_JSON` (or `Home::with_claude_json`) at a temporary file. If a starting
worker still shows the trust dialog, the tick raises a `trust` ask, a blocked state on the pane whose buttons answer the
dialog (`1` yes, `2` no), a notification and a `trust-prompt` finding, and holds the spawn timeout until the dialog is gone.
See `docs/history/decisions.md` (2026-11-18, folder trust).

## No orchestrator

The orchestrator session was removed on 2026-12-08 (`docs/decisions/2026-12-08-remove-orchestrator.md`; the switch that
preceded it is `docs/decisions/2026-12-08-orchestrator-off.md`, which maps each standing orchestrator rule to the code
that replaced it). The console (`headwork console`, from the PC or through the Claude app with Remote Control on the phone) and the CLI are where tickets are made, analyzed, started and answered; the tick's notifications are how failures reach the user. The web dashboard was removed on 2026-12-12 (`docs/decisions/2026-12-12-dashboard-removed.md`).

- What the tick reports (a failed review, a full disk) goes to the notifier under its finding, so `[notify] push` decides what
  pushes. What it put right itself (a start it retried, a lost session it reopened, a close after the merge grace) is only
  counted in the digest, and what it cannot put right becomes a question ("Questions of headwork's own"), whatever `push`
  says. The me-studio push outbox goes out as the host notification alone.
- Workers' rules name `headwork` where a parent is named and carry a "No orchestrator" section: the report on the ticket
  and the `report` tool are what reach the user.
- `headwork doctor` checks `notifier` (the terminal host answers); a failing notifier fails doctor.
- The retired keys `[orchestrator]`, `hooks.orchestrator_writable` and `hooks.orchestrator_repos` are ignored with one
  warning; migration note `migrations/2026-12-08-remove-orchestrator.toml` asks the user to delete them and the orphaned
  `~/.headwork/rules/orchestrator.md`.

## The console

`headwork console [--model M] [--effort E] [--here] [--continue] [--new] [--project P]` opens a Claude session for steering headwork when a change takes many steps or you are on the phone (`docs/decisions/2026-12-09-console-session.md`). It acts only on
the user's words, through the shared action ops (`ops/actions.rs`), logged as actor `console`; its rules are `rules/console.md` (override
in `<home>/rules/console.md`).

- By default it opens a pane in the host, in the workspace `headwork console`, running `headwork console --here` there;
  `--here` runs it in the current terminal. The session is `claude --remote-control` (the phone reaches it in the Claude
  app), Haiku in auto mode at effort medium unless named, in `<home>/console/`, with the role `console` in its environment.
  The model and effort are the flag, else `[console] model` and `effort` in `config.toml`, else haiku and medium
  (`docs/decisions/2026-12-11-console-haiku-forwarder.md`).
- It forwards and nothing else. `claude` starts with `--tools AskUserQuestion` (no Bash, Read, Edit, Write, Grep, WebFetch or
  Agent), `--strict-mcp-config` with `<home>/console/mcp.json` naming only `headwork mcp` (so no plugin or claude.ai
  connector server), `--allowedTools mcp__headwork__*` (no call prompts) and `ENABLE_TOOL_SEARCH=false` (every tool loads up
  front). Each launch writes `<home>/console/.claude/settings.json` with the model and `permissions.defaultMode: "auto"`, so a
  resume from the Claude app or Remote Control in that folder stays on that model instead of the user's own; a `--project`
  console gets the same through `--settings <home>/console/settings.json`, never a file in the checkout. The guard's five
  console rules stay as a second layer.
- `headwork console --restart [NAME] [--fresh]` and `--close [NAME]` restart a console in place or end it, as the desk's do
  (see "The desk", "Restart and close"); with several open, `NAME` (`console-2`) picks one.
- Several consoles run at once, each in its own tab titled `console`, `console-2`, ... (the lowest free number). Asked again,
  headwork focuses the newest live one (with `--here`, names its session) and starts none; `--new` starts another
  (`docs/decisions/2026-12-10-several-consoles.md`). `--project P` runs it in P's main checkout instead of `<home>/console/`, so
  P's `CLAUDE.md` is its context; without `--new`, `--project P` focuses the console already running in P's checkout and otherwise starts one. The rules and guard are the same there (no edits, git writes or builds), and an unknown
  project is an error naming the known ones.
- `/clear` in a console gives it a fresh context in the same tab, under the same title and Remote Control name: the row stays live, adopts the new conversation and gets the rules again (`docs/decisions/2026-12-15-fresh-desks.md`). The `console_open` tool starts another console from a console or a desk, which shows in the Claude app under its title.
- `--continue` resumes the newest ended console conversation in the folder it ran in (`--project` with a different folder is refused), under the title the opener chose or, when a live console holds it, the lowest free one; without it every console starts fresh. Close it with `/exit`.
- It has read tools (also `recap_show`, a task's newest recap, `review_show`, a review's findings, and `snapshot`, which writes the board and the backlog to `<home>/snapshots/<stamp>.md` and returns the path and text; the console hands the file on with `SendUserFile`), the backlog's tools
  and the task actions (close, drop, cancel, queue, answer, clean, reap), and no spawn: work starts from a
  backlog item. `config_show` gives the text of `config.toml` and its check; `config_edit` (`old_text` to `new_text`, which
  must occur exactly once) copies the file to `config.toml.console-backup`, writes, runs the check and puts the file back
  when it fails, logging `config-edit` as actor `console`; the rules ask the user first. Park, resume, restart, `update --to`, `tick --install`, publishing and
  logins stay the user's; its `update` and `release` tools start `headwork update` and `headwork release` when the user asks for it in their own words: type them in its pane as `! headwork park`.
- Park and resume leave it out; it holds no task folder, so `restart` (which names only what holds a parked task's folder) does not name it, also in a main checkout. A console running in a main checkout is not a task and is never parked or closed by headwork. `reap` treats
  it as any managed session. `headwork doctor` lists every live console (check `console`, information only) and `headwork
  board` shows them under "sessions without a task".

## The desk

After an install, a desk or console on an older build restarts itself in place once it is quiet (`docs/hot-reload.md`, "Desks and
consoles restart after an install"; `docs/internals.md`, "Desks and consoles after an install"); the same holds for the console.

`headwork control --new` opens a desk and a console together (see "Control"); `headwork start` is a hidden alias of it.

`headwork desk [--model M] [--effort E] [--here] [--continue] [--focus] [--project P]` opens a general Claude session with no
task and no worktree, for work across the projects and the machine that is not a ticketed task (`docs/decisions/2026-12-11-desk-session.md`).
It is the console's launcher over another profile (`ops::console::Profile`): a pane in the workspace `headwork desk`, tabs
`desk`, `desk-2`, ..., the folder `<home>/desk/` (or `--project P`'s main checkout), the same `--here` and `--continue`,
and the role `desk` in its environment. Unlike the console, every call starts a new, independent desk (`--new` is still
accepted and does nothing); `--focus` focuses the newest live desk instead (with `--project P`, the one in P's checkout)
and starts one only when none runs (`docs/decisions/2026-12-15-fresh-desks.md`).
- **Fresh context.** `/clear` in a desk gives it an empty context in the same tab, under the same title and Remote Control
  name, with the rules injected again. For another, independent desk, run `headwork desk` or call `desk_open` (from a
  console or a desk, so from the phone too); it shows in the Claude app as `desk-2`, ...

- **Restart and close.** `headwork desk --restart [NAME] [--fresh]` ends one live desk and opens it again in a tab with the
  same title, its conversation continued (`--continue-session <id>` on the new pane; `--fresh` starts a new conversation);
  `headwork desk --close [NAME]` ends it and opens nothing. `NAME` is the tab title (`desk-2`) or the session id, so one of
  many is picked; with none it is the desk the command runs in (`HEADWORK_SESSION`), else the newest live one. The same two
  flags exist on `headwork console`, and the tools are `desk_restart`, `console_restart`, `desk_close`, `console_close`
  (`name`, `fresh`). The work (`ops::control`) climbs the exit ladder (`ops::exit`, mode outside; a plain `/exit` for a row with no `claude`
  recorded), waits up to 45 s for the launcher, kills the launcher of one that stays (never one this process runs under, nor
  one whose pid is reused), and only then marks it ended, closes the pane and opens it again; a session that could not be
  ended keeps running and no second one is opened on its conversation. The model and effort are the configured ones, not
  those the old session was started with; it runs detached with no surface variables (`start_detached`, output in
  `<home>/control.log`, event `detached`), so a session that restarts itself survives its own end. With the host down nothing is
  ended. `headwork control restart` (tool `control_restart`) does it for every live desk and console at once: all are ended,
  the host's control sessions are ended (`TerminalHost::end_control_sessions`: `headwork-control`, and the sessions of the
  workspaces `headwork desk` and `headwork console`, which are the old sessions with project sessions on and the desks' and
  consoles' own sessions with them off), and each comes back oldest first, so desks and consoles left in the old sessions
  move into `headwork-control`; a step that fails is named and the rest still runs; task sessions are never touched. For a broken session or server (stray text, dead panes).
  With `zellij_sessions = "one"` the session `headwork-all` is never ended (it holds the workers too): each desk and console
  closes its own pane through the normal end path and opens again in its tab or a new one, and only the older
  `headwork-control`, `headwork-desk` and `headwork-console` sessions are ended. A broken `headwork-all` has to be ended by hand,
  and every worker ends with it.
  The web dashboard is retired, so there is no button; the tools and the commands are the front end
  (`docs/decisions/2026-12-18-restart-control-sessions.md`).
- **Model.** Opus at effort high unless named: the flag, else `[desk] model` and `effort` in `config.toml`, else opus and high
  Auto mode. Each launch writes `<home>/desk/.claude/settings.json` with
  `model`, `effortLevel` and `permissions.defaultMode: "auto"`, so a resume from the Claude app in that folder stays put; a
  `--project` desk gets the same through `--settings <home>/desk/settings.json`, never a file in the checkout.
- **Tools.** Every built-in tool, the plugin and the user's own MCP servers (no `--tools`, no `--strict-mcp-config`, tool
  search on). headwork's MCP server gives it the console's tool set (`docs/internals.md`, "Console tools"), logged as actor
  `desk`; `config_edit` keeps the same `config.toml.console-backup`.
- **Guard.** `desk-edit` (no Edit or Write in a project's checkout or a worktree, nor `state.db`),
  `desk-git`, `desk-build`, `desk-delivery` and `desk-admin` (`docs/headwork-guard-rules.md`). A project change is a
  backlog item. While the newest prompt is one the user typed, the desk also runs `git pull --ff-only` in a project's main
  checkout and `headwork migrate apply` and `mark` (`docs/decisions/2026-12-23-desk-machine-commands.md`). The stop rule's
  plain-question check applies. Rules: `rules/desk.md` (override `<home>/rules/desk.md`).
- **Park, resume, restart** leave it out, like the console; `restart` does not name it, and `reap` treats it as any managed session.
- **Listings.** `headwork board` shows live desks under "sessions without a task" (and `desk` in its JSON), `headwork doctor`
  has a `desk` check (information only), `headwork usage --by role` shows `desk`.

## Control

`headwork control [--new] [--no-attach] [--json]` is the one entry point over the desk and the console. It focuses the newest live
desk and the newest live console and opens each that does not run (`headwork desk --focus` and `headwork console`, each with its
own `[desk]` and `[console]` defaults), then prints the status block. `--new` always opens a fresh desk and a fresh console, each in
its own tab, as the hidden `headwork start` does (`opened the desk: desk-2`, `opened the console: console`); a failure opening the
console still reports the desk that opened.

The status block lists the live desks and consoles (tab title, role, state `working`, `idle` or `asking`, age), the asks waiting on
the user (count and task names), `In progress n/limit` with the queue length, and how many items the "Needs you" digest holds. A
session is `asking` while an ask or a permission dialog of its own waits, `working` when its last hook event is under two minutes
old, else `idle`. `--json` prints `{"entered": [...], "status": {...}}`.

On Zellij with `[machine] zellij_sessions = "project"` the desk and the consoles are tabs of the session `headwork-control`. When
the calling process is not inside Zellij (`ZELLIJ` unset), `control` ends by running `zellij attach headwork-control` in the
foreground, so the terminal becomes that session; inside Zellij it prints `switch to the Zellij session headwork-control`.
`--no-attach` and `--json` skip it. On Zellij without project sessions there is no single session, so focus is all there is.

`headwork control list [--json]` prints only the status block. `headwork control focus <title>` focuses the live desk or console
with that tab title; an unknown title is an error that lists the live ones. Closing stays `/exit` (and `desk --close`,
`console --close`); `headwork control restart` is unchanged. The choice of a CLI verb over a TUI tab, a Zellij plugin and console
tools is in `docs/decisions/2026-12-17-headwork-control.md`.

## Starting a standing session

A standing session stays open across many pull requests until you release it. To start one, ask the desk or the console for
a "long", "standing" or "keep it open" session: it passes `keep: true` to `backlog_add` or `backlog_start`. From a terminal,
`headwork backlog add <project> <text> --keep` plans it with the item and `headwork backlog start <id> --keep` marks an
analyzed item before it starts. A task already running becomes one when you type `keep` in its tab, or when the desk or
console calls `task_keep` after your go. Each logs `keep-set`. `keep` is refused with `close` `silent`, and only your words
set it: a worker never does (`keep-not-user`). Release it with `headwork close <name>`, `task_close` or `release` typed in
its tab. Decision: `docs/decisions/2026-12-21-user-starts-standing-session.md`.

## Restart: park, then resume

`headwork restart` (below) does all of this in one go. Before restarting the computer, run `headwork park` (or ask the console to; `headwork resume` after the restart); a finished park sends a notification saying whether it is safe to restart. It waits
up to `--deadline` seconds (default 300) for each session's recap and each `checkpoint` job's next checkpoint, asks
every worker to exit in one pass of the outside exit ladder (so the park takes one ladder however many workers run),
then closes the panes, ends what stayed and prints "safe to restart". After the restart start the Zellij app (how the user views sessions on Windows) and run `headwork resume`; the panes come
back as new Claude sessions with an empty context (resume never continues the old conversation; the recap carries what
the session knew: its own, or a mechanical one from the store, and after a crash the handoff file is built at resume),
with the same names and Remote Control, the permission mode each was last in (its transcript's last `permissionMode`,
else the one its hooks reported), registered jobs restart, and
`<home>/recaps/park-<id>.md` is the summary of the park. Nothing installs a logon task: creating it is the user's
step (migration note `migrations/2026-11-29-resume-logon-task.toml`), and `headwork park` prints the exact command at the end of
its summary. Run once, it resumes at every logon:

```bash
schtasks /Create /SC ONLOGON /DELAY 0001:00 /RU "%USERNAME%" /TN "headwork resume" /TR "\"<path to headwork.exe>\" resume --logon --wait 180" /F
```

`resume --logon` acts only when a park is left unresumed, or a task is parked or interrupted (crash-interrupted ones are left to the user): with nothing parked, or after a
resume has run, it exits at once without waiting for the host, so the task is safe at every logon and safe to run twice. Closed
and cancelled tasks are never parked, so it never brings them back.

The park process holds `<home>/park.lock` for its whole run. It waits up to 3 s to take it, and when it cannot it refuses ("a park is
already running"). A machine that is `parking` with the lock free is a stalled park (its process died): `headwork park` carries it on with a new deadline. A detached start (the console's park tool) first writes
`<home>/park.starting`; for 30 s after it a free lock still counts as a park starting, not a stalled one, so a second click or tool call
is refused, in any mode, instead of starting a second process. The park process removes the marker once it holds the lock. The detached runs append their output to `<home>/park.log` and `<home>/resume.log`.

`--logon` leaves sessions a crash interrupted to the user; by hand they are resumed too.

Automatic resume, at any hour: while the machine mode is normal (checked again before each task, so a park stops it), the tick reopens an
`interrupted` task whose session was lost, 60 s after it became interrupted (event `auto-resume`). One that was lost again within an hour of its
last reopening is not reopened: headwork asks you (below). A session that ended by itself is never reopened without your word, except the reviewer
part of an open review, since its lead waits on it. A task with no free room (no slot, full overflow, project or part cap, busy main-only kind) is
left silently and tried on a later tick. A resume that does not start in time gets three tries like any start (`docs/internals.md`).

### Questions of headwork's own

When headwork cannot bring a task back or finish it by itself, it asks you one question with choices it carries out itself, and does nothing
more until you answer:

> demo-sand was lost again within an hour of its last reopening. Last: "tuning friction, run 12 of 20". What should headwork do?
> 1 Reopen it (Recommended), 2 Close it, 3 Leave it

| It asks when | Choices |
|---|---|
| a task could not be started in three tries, which wait 2, 4 and 8 minutes, so about 14 minutes after a start that can never work | start its item again (when it has one), close, leave |
| a lost task cannot be reopened, or was lost again within an hour of its last reopening | reopen, close, leave |
| the session of an open task ended and headwork had not asked it to, your own `/exit` included | reopen, close, leave |
| the session left on headwork's request and the task is still open after an hour | reopen, close, leave |
| a closing task still has a process after 10 minutes, or is not closed after an hour | end what runs and close, leave |
| a finished task needs your go to close, or its session ended and its close is refused | close, reopen (when the session is over), leave |
| the tick has met the same error for an hour, on one task or on one stage for several | leave, ask again tomorrow, close or end and close (one task) |

A merged task, or one that reported `done`, whose session ended is closed with no question. A dead reviewer fails its review and its lead is told.
While a job, a part or a review of a finished task still runs, headwork waits for its end and does not ask.
Nothing is asked while the machine parks, is parked or resumes.

- **Where you see it:** under Needs you on the board and in the digest, in `headwork control`, as a notification, and through the newest desk:
  headwork types one line into it, only when its prompt is empty, no turn runs and it has rested for a minute; the desk then asks you. A notice needs
  an open terminal or a desk. With neither, the question waits and the notice is tried again on every full pass.
- **Answer** in the desk, or with `headwork answer <id> <number>`. When the answer cannot be carried out, the reason is shown and the question stays.
- **It ends by itself** when its situation does. The same situation is never asked about twice, so "Leave it" is final.
- **Reminders,** for every open question, a worker's too: once after `[watch] ask_remind_min` (120), then only in the 09:00 digest.
- What headwork put right by itself is not pushed. The digest counts it in one line: `Solved by headwork in the last day: 2 lost sessions reopened,
  1 start tried again`.
- **How many there were:** `headwork log --limit 100000 | grep ask-opened | grep -c needs-you:` counts the questions, and
  `headwork log --limit 100000 | grep -c quiet-push` the notices about quiet workers. About two a day together is expected.

Decision: `docs/decisions/2026-12-25-headwork-asks-the-user.md`.

A close that seems stuck says what it waits for: `headwork close <task>`, or the task's `close-claimed` event, names the
step of the finisher that holds it and for how long. A close that took over 10 s leaves a `close-slow` event with every
step's time (`headwork log`).

A terminal host that cannot be run at all (`zellij` fails to start, or `ping` finds it not running) is one tick error,
`tick-error:host`, however many stages, tasks and sessions met it. It marks no task lost on the host's word; a session whose
process is gone is still marked lost. Automatic resumes, pull request comment relaunches and desk restarts `ping` the host
first and do nothing while it cannot be run.

Machine-wide loss: the tick logs a `machine-loss` event (its `since_event` is the event id before the loss) when two or more running tasks are lost in one pass. It tells the jobs that they were killed with the host; tasks are reopened by the one rule above, however many were lost. A third source is the launchers: when `claude`'s launcher reports an exit that is not the user's (a non-zero code and no `prompt_input_exit` or `logout` `SessionEnd`, as when the Zellij session is killed) and at least two tasks went `process-lost` within 10 s, `launch::exited` logs a `machine-loss` with cause `launchers-lost` unless one already covers them. Decision: `docs/decisions/2026-12-11-machine-loss-resume.md`.

Jobs and a machine loss: a running job whose process vanished after a `machine-loss` event logged since the job was registered, last started or last seen
alive was killed with the host, so it is not `done`. The tick stage `lost_jobs` (fast; skipped over a sandbox and while the
machine is not normal) first logs `job-survived` for every running job that still lives after a loss, so
its later normal end is `done`, then settles the gone ones: `parked` as lost (with a `lost: ` note) when it has `restart` and policy `rerun` or `checkpoint`, otherwise `failed`
with the same note. Only the tick and a park settle gone jobs; `job_status` and `headwork jobs` show the stored state, at most a minute behind. While dispatch is
paused lost jobs wait. The stage then starts every lost job again from its stored command line, `checkpoint` jobs first (`jobs::restart_parked`, shared with `resume`),
and logs `job-lost-restart`, with a notice only when the job could not start; a job of an interrupted task waits for the task. A job that cannot start becomes `failed`. A `parked` job records why (`jobs.park_cause`):
`park` (a park, or `headwork restart`, stopped it; `resume` starts it), `lost` (above; the tick and `resume` start it) or `stopped` (its session called `job_stop`;
nothing starts it by itself). A stopped job is shown as `stopped on purpose, waiting for a start by hand` in the resume summary, `headwork jobs`, `job_status` and the
recap; it starts only by its id, with `job_start` and `id` (the session's own job) or `headwork job start <id>` (any parked job). `job_stop` on a job headwork
parked makes it `stopped`; on a `done` or `failed` job it is refused. A job that ends with no such event is `done`, and a job that died after it was started again is judged by the events after that
start, so a job that keeps dying does not loop. The command line runs unchanged: a delayed job
(`sleep 14400; ...`) sleeps its whole delay again. To keep the original due time, write an absolute time into the command line (`d=$(( DUE_EPOCH - $(date +%s) )); [ $d -gt 0 ] && sleep $d`,
the epoch computed when the job is registered). A stored `not_before` field is the proper
fix and is not built (`docs/decisions/2026-12-20-host-loss-restarts-jobs.md`).

A job counts as stopped only when every process it started is gone. A park stops each job through its holder
(`headwork job hold` in the process list, the job's recorded pid) and waits for it. When something will not go, the park
is not "safe to restart": its notification and report name the job and the processes. End those processes: headwork then records the job as the stop asked, and a job a park stopped starts again by itself, at the
next resume or tick. While a job's process lives, neither a resume, the tick nor `job_start` starts a second copy
of it; they say so once and leave it `parked` (`docs/internals.md`).

The orchestrator is gone, so park and resume handle workers and jobs only. See `docs/history/decisions.md` (2026-11-14, the root
parks and resumes; 2026-11-21, an orchestrator running outside headwork) and `docs/decisions/2026-11-27-park-closes-orchestrator.md`
for how it once worked. A `headwork resume` started inside a pane it is about to close goes on as a detached process.

## Restart in one command

`headwork restart [--deadline 300] [--wait 120]` is park, stop, resume in one run (decision
`docs/decisions/2026-12-03-restart-command.md`). It parks every session and job (from their recaps),
ends the `headwork tick` process of this home, and the `headworkw` launcher that supervises
`tick --loop` first (never itself or its ancestors; MCP servers and session launchers went with the park), and a running
scheduled tick (`schtasks /End`), so no `headwork.exe` and no tick lock stays
held, names what still holds the folder of a parked or interrupted task, starts the tick again (`schtasks /Run`, only when
the task exists; the macOS launch agent has `KeepAlive`, so launchd starts the loop again within its 30 s throttle) and resumes what was parked. Ending the scheduled tick can cut it mid-action; the next tick
reconciles the store with the panes, and the event `restart-stopped-processes` records what was ended.

Run in a terminal pane, or under a session's `claude`, it goes on detached, because the park closes that pane:
the command returns at once and the report is appended to `<home>/restart.log` (as JSON of the report). A park that is
not safe stops the restart before anything is ended: the machine stays parked and `headwork resume` undoes it. After the
first process is ended every step runs whatever the one before came to: a daemon that would not end, a failed `schtasks`
or a failed resume is a line under `problems`, never a silent skip. The exit code is 0 only when the park was safe,
`problems` is empty and no task failed to come back. A program found holding a task folder (os error 32 on a worktree
removal) is reported with its pid, image and folder and left running: it runs in the folder or has it in its command line
(a whole path component, so a main checkout does not hold its sibling worktrees). Events: `restart-stopped`,
`restart-stopped-processes`, `detached`.

## Waiting in the background

A lead that ends its turn while it waits for CI, a merge, a review or a job is not woken by anything. `headwork wait`
is the thing that wakes it: run it with Claude's `run_in_background`, and its exit starts the session's next turn.

```bash
headwork wait --pr <url> --merged      # the pull request merged (a number, 157, names one in the repository of the current folder)
headwork wait --checks <url>           # every check of it completed (stdout: "checks passed" or "checks failed: <names>")
headwork wait --checks <url> --merge   # every check passed or skipped, then the merge (exit 4: a check failed or a conflict)
headwork wait --review 12              # the review is no longer requested, running or rechecking
headwork wait --job 4                  # the job is over, or its process no longer runs as itself
headwork wait --task <name> --merged   # every recorded pull request of the task is merged
```

Exactly one target; `--merged` goes with `--pr` and `--task` only. `--timeout` takes `90s`, `30m`, `6h` (default) or `1d`.
Exit 0: it happened, one line on stdout says what. Exit 1: the timeout ran out. Exit 4 (`--merge` only): a check failed or the branches conflict. Exit 3: a comment of the user's on the pull request (or on the task's pull requests, for `--task`) arrived that was not delivered yet: stdout lists each comment (author, file:line, body, `pr_reply <id>`), the comments are marked delivered, and the worker answers each with `pr_reply` and runs the wait again; only `--pr`, `--checks` and `--task` check for comments (`docs/decisions/2026-12-09-pr-comment-delivery.md`). Exit 2: it cannot tell, and stderr says
why (a pull request closed unmerged, an unknown id or task, a task that ended without its pull requests merged, a
recorded pull request state that does not read, or looks that failed for 15 minutes). A failed look (a `gh` error or a
store read error) is retried; only failures that last 15 minutes without one success between, or the timeout while
they last, end the wait with exit 2, naming the target and the last error (`core::wait::FailureRun`). It looks at once, then after 10 s, growing by half up to 120 s for `gh` targets and 60 s for
store targets (`core/src/wait.rs`, `ops/wait.rs`). Its facts come from `gh` (`GitHost::pr_by_number`, `pr_by_url`,
`pr_checks`, `pr_checks_by_url`) and the store.

`--pr` and `--checks` take a number or a full pull request URL. A number is read in the repository of the current
folder, so a worker whose folder is another repository (or who waits for a pull request of another task) uses the URL,
which names the repository; the `Stop` guard always names the URL form. When the wait sees the pull request merged or
closed it also writes that state to the task's recorded pull request, so a merge the tick has not yet seen stops the guard
asking.

### Waiting and merging

`headwork wait --checks <N|URL> --merge`, run with `run_in_background`, is the one way to wait for a pull request's
checks and merge it. It merges with a merge commit pinned to the head seen at the start (`gh pr merge --merge
--match-head-commit`) and reads the task's merge mode and the user's unanswered comments at the start and again just
before the merge; for a loop it also reads the pull request's file list from the host. `--merge` goes only with `--checks`.

| Case | Result |
|---|---|
| Every check passed or skipped, the same set for a minute (a job that needs another registers late) | merged, the recorded pull request written as merged, exit 0 |
| A check failed or was cancelled | exit 4 at the first one, with its name and how to read its log; rebase only if the base already has the fix |
| No check registered, the repository has no GitHub workflows | merged |
| No check registered, it has workflows | waits up to 10 minutes from the start, then exit 2 |
| GitHub refuses for a missing or pending required check | keeps waiting (a summary job registers after the jobs it needs), up to 30 minutes of refusals, then exit 2 with GitHub's text |
| GitHub says the base branch moved, or gives no answer (server or connection error) | looks again (no answer for 15 minutes: exit 2) |
| GitHub refuses for a conflict, or no check is registered and it conflicts | exit 4: rebase |
| Any other refusal | exit 2 with GitHub's text |
| The head changed since the start | exit 2, nothing merged: run it again |
| The folder is on the pull request's branch with another HEAD | refused at the start: push first |
| A comment of the user's, new or without a `pr_reply` | exit 3 |
| `merge: ask` without an answered `Merge` ask | refused (exit 2): wait with plain `--checks`, ask `Merge`, run `--merge` |
| The project has a `deliver` script, and the task is no loop | refused (exit 2): run the script |
| A loop's pull request changes a path of `[loop] ask_paths`, or the loop is `merge: ask` | refused (exit 2) until a `Merge` ask naming its URL is answered `Good...` |
| Already merged, or closed unmerged | exit 0, or exit 2 |

With no task (`HEADWORK_TASK` and the session's task both absent) it works on the pull request alone, without comment or
merge mode rules. A fact about the task that cannot be read refuses the merge. The guard treats it as a merge
(`merge-ask-unanswered`, `merge-auto-comment`, `reviewer-write`, `explore-write`, `console-git`, `desk-git`), and a line
that names `HEADWORK_HOME` may not run it (`worker-admin`).

Run from a session (`HEADWORK_TASK` set), it logs `wait-started` (pid, process identity, the target as kind, number or
URL, and the arguments as typed) and, on every way out (merged, timeout, cannot tell, an error), `wait-ended` (pid,
code) in the event log. `Store::live_wait_records` lists the starts without an end with their targets, and the `Stop`
hook keeps those whose pid still names the recorded process (`recorded_liveness`), so a killed wait does not count. A
registration that fails is not fatal: with `HEADWORK_SESSION` set but `HEADWORK_TASK` missing, unparsable or not a task
in the store, or a session id the store does not know (the session is then left out of the event), the command prints
`headwork wait: not registered (<why>): the Stop guard will not see this wait` on stderr and runs on; a failed
`wait-started` or `wait-ended` write warns the same way and the exit code stands.

A refused stop reads in the pane as "Stop hook says: headwork rule ..." on Claude Code 2.1.163 or newer, and as "Stop
hook reported a problem" on an older one or when the transcript names no version (`docs/headwork-guard-rules.md`).

The enforced rule `stop-unfinished` denies a worker's stop while its task is working, in review or merged, nothing will
wake it, no ask is open and it is not done (`docs/headwork-guard-rules.md`). A live `headwork wait`, a running job, background
work, a part that will wake its lead, a review under way, a reviewer waiting on its lead and an open ask of the review part
all let the stop through with no further wait. The refusal of any other stop names the first target nothing watches: an open
recorded pull request, then a running or rechecking review it leads. The review is named only when another cause, such as a
quiet part, refuses the stop. A running job always lets the stop through, so it is never named. A target is watched by a live `headwork wait` that names it: `--pr` or
`--checks` on that pull request by its URL (a bare number may resolve in another repository), `--review N` for the review, `--job N` for the job
(`core::wait::first_unwatched`, `WaitedOn::matches`); a wait on something else, and `--task`, watch no target. The
reason names the first unwatched target and the commands for it: for a pull request `headwork wait --checks <url> --merge`
(plain `--checks` when the task does not merge it itself: `merge: ask` or a `deliver` script), or `headwork wait --pr
<url> --merged` for a merge by someone else. A part is no target. A pull request recorded
merged or closed is no target, and neither is an open one the git host says merged (`GitProbe::pr_merged`); a worker
that stops with a merged pull request and nothing else open is refused as `stop-merged-not-done` ("call `done`"). This
was the `Log` rule `stop-wait-unwatched` until 2026-12-17 (`docs/decisions/2026-11-30-headwork-wait.md`,
`docs/decisions/2026-12-17-stop-gate-three-ways-out.md`).
## A quiet session: one line, then one push

The tick stage `quiet` types one line after 20 quiet minutes and tells the user at 40: `docs/quiet-workers.md` holds the table of
causes, times and lines and every neighbouring clock. Which part wakes its lead is one rule, shared with the Stop gate
(`core::wake`, `docs/decisions/2026-12-24-a-part-that-wakes-its-lead.md`).

`headwork usage --stalls [--since 7d] [--json]` measures the same thing from the outside: each quiet gap of 30 minutes or
more of a worker session with the task's state, what let the stop through and what ended it, and the gaps and hours per
cause. The causes, the first that applies: `lead, part open` (a part of the task was not closed when the gap began),
`turn died` (no Stop let the turn end after the last prompt; only for gaps after the first Stop the store recorded),
`3 refusals` (the Stop gate had refused three times in the turn) and `other`. A Stop and a refusal count as activity, so a
long running turn is not quiet. Gaps with an ask open, a live `headwork wait`, a running job or background work with no
notification yet are left out, and so are review parts and standing sessions, which the Stop gate exempts.

## Migration on this machine (step 0)

Milestone 7 installed headwork for real, with every rule and tick stage at its mode in code. `headwork doctor` checks all of it
(binary, PATH, config, store, the terminal host and, on Zellij, its version, exited sessions and attached client, gh, claude, plugin entry, hooks file, rule modes, disk, deprecated config keys,
claude processes) and exits 1 on a problem; `headwork shadow-report` lists the would-deny events by rule id.

First run: a machine with no `~/.headwork/config.toml` runs on the defaults with no projects. `board`, `doctor` (which
warns `no config file, using defaults`), `config check`, `config show` and `tick` (which finds no project to watch) all work.
`console --project` says `no projects: register one with `headwork project add [path]``;
`spawn` and `queue` still report an unknown project. An empty file parses the same way. A long-running process (the MCP
server, `tick --loop`) keeps its last config when the file goes missing under it.

Registering a project is one command: `headwork project add [path] [--name N]` writes `[project.N]` with `main` (the git toplevel of
`path`, default the current folder) and nothing else, since every other key is detected; it creates `config.toml` when missing. The
name is `--name`, else the `origin` repository name, else the folder name. It refuses a duplicate name, a path already
registered, a worktree of a known project and a folder that is not a git repository. `headwork project remove N` drops the table
and refuses while a task of the project is live; `headwork project list [--json]` shows each project's name, main and detected keys.
Both edits go through `config_file::rewrite` (backup `config.toml.console-backup`, check, rollback). Each prints a reminder that a
config versioned elsewhere must be updated (here: claude-config's `sync-config`). There is no MCP tool: this is the user's step
(`docs/decisions/2026-12-20-project-add-remove-list.md`).

What changed in the live setup:

| What | Where |
|---|---|
| The binary, copied from `target/release/headwork.exe` | `~/.local/bin/headwork.exe` (on PATH) |
| Config and store | `~/.headwork/config.toml`, `state.db` |
| The plugin, written by the binary before every `claude` start and loaded with `--plugin-dir` (the machine-wide marketplace install of 2026-11-14 is retired) | `~/.headwork/plugin/` |

The plugin is loaded only by sessions headwork starts (`--plugin-dir`, with `HEADWORK_PLUGIN_DIR` set; the guard rule
`claude-plugin-dir` requires the flag of a nested `claude`), and its hooks and MCP command name the program that wrote
it, so an unmanaged session runs none of it. Its MCP server connects with no tools in such a session. A hook that fails (missing
binary: exit 127, broken config: exit 1) never blocks a call, and a hook takes about 30 ms.

A release is made on the user's word (`headwork release`, or the `release` tool of the desk, the console and headwork's
workers; `docs/autoupdate.md`, "Releasing: `headwork release`"; no merge starts it,
`docs/decisions/2026-12-03-release-by-hand.md`), refused unless the commit has a green gate run on master, tested in full on Windows and macOS (below) and built by Actions (`release.yml`) and installed by `headwork update` (`ops/update.rs`,
`docs/autoupdate.md`), safely while sessions run the old build (docs/hot-reload.md). Nothing installs it by itself
(`docs/decisions/2026-12-21-update-reminder.md`): the close of a task starts no update, and the tick's poll (every `poll_min`
minutes, when the tick is scheduled; the decision is `poll_due` in `core/src/update.rs`) only asks GitHub for the newest release,
and with `[update] enabled = true` raises the standing finding `update-available` when it is newer than the installed build,
told once per release and shown in the digest. An update starts on the user's word: `headwork update` by hand, by asking the
desk or the console, whose `update` tool starts the same detached process logged `update-triggered` (`by: desk|console`), or
as the last step of a `headwork release` (a worker's after its `Allow` ask included) unless it ran with `--no-update`.
`--to <tag>` installs a given release, newer or older (a rollback), and is the user's only. Workers no longer build or install after a merge.
A failure worth telling (deterministic at once, transient from its third attempt) raises the standing finding
`update-failed` until a later release installs, and sends a host notification; the notifier carries it (no `update.json` notice is written any more). Each is told once.

`gate.yml` tests on Linux only, on pull requests and pushes to master: every test that builds there, plus clippy for the
Windows target, which checks `#[cfg(windows)]` code and tests but runs none of them. Those tests run only in `full.yml`.
`full.yml` runs every test on Windows (three partitions) and macOS: every night (06:00 UTC, on master), by hand, and
inside a release (`docs/decisions/2026-12-23-linux-gate-full-runs.md`).

```bash
gh workflow run full.yml --ref master                      # the tip of master
gh workflow run full.yml --ref <branch>                    # the tip of a branch, before its merge
gh workflow run full.yml --ref master -f commit=<full sha> # any other commit, to find the one that broke something
```

GitHub records a run by hand under the tip of its branch, not under the commit it checked out, so the run's title names
that commit and `scripts/full-runs.jq` counts only runs of the tip itself. A run with another `commit` clears no release,
raises nothing and closes nothing.

The release's first job, `full-gate`, looks for a green `full.yml` run of the exact commit
(`scripts/require-green-full.sh <sha>`). Without one, or when GitHub cannot be read, the release calls `full.yml` itself
(job `full-tests`) and builds only when both systems passed every test. A green Linux run never counts. `headwork release`
waits for the gate of master before it starts the release.

### Runner shortages

GitHub cancels a hosted job no runner took after 15 minutes. `scripts/unacquired-jobs.jq` finds such jobs and
`scripts/run-class.jq` sorts a run's failed or cancelled jobs, leaving out the summary job (`gate`, `full`) when it had a runner:
`unacquired` (no runner took any of them), `mixed`, `real` or `none`. `rerun-unacquired`, `master-red` and `headwork release`
use it (`docs/decisions/2026-12-22-outlast-runner-shortages.md`). `rerun-unacquired` acts only on `unacquired`:

- Attempts 1 and 2 are re-run at once, for `gate`, `full` and `release` runs alike.
- From attempt 3, only the scheduled `full` run of master: the job `retry-later` waits in the environment
  `unacquired-retry` (no runner is held), checks everything again and re-runs. The nightly is retried on its own commit,
  however far master has moved.
- At attempt 12 the watcher run ends red with the run and `gh run rerun <id> --failed`; re-run it by hand.
- Every other run that misses three times is re-run by hand. Pull requests need no Mac, so a shortage never delays a merge.

The environment needs its 45 minute wait timer, set once:

```bash
gh api -X PUT repos/Ivan091/headwork/environments/unacquired-retry -F wait_timer=45
```

Without it `retry-later` fails and re-runs nothing (fewer than 40 minutes passed since the attempt ended). Each wait adds an
entry to the repository's Deployments list. A release whose other build was cancelled by fail-fast counts as `mixed` and
needs a hand re-run.

### Master red

`master-red.yml` runs when a `gate` run of a push or a `full` run ends on master, in failure or in success.
`scripts/master-red.sh` does the work:

- A run of class `unacquired` (above) is left to `rerun-unacquired` at any attempt: no issue, comment or blamed pull request.
- The first failure re-runs the failed jobs once (`gh run rerun --failed`), which absorbs a flake.
- If the re-run (attempt 2) fails too, there is one rolling issue labelled `master-red` per workflow: the first red commit
  opens `master red since <short>`; later red runs comment on it with the sha, run and failing tests (nextest `FAIL`,
  `SIGABRT`, `SIGSEGV`, `TIMEOUT` lines of the failed log, one per `bin test`; `scripts/failing-tests.sh`, tested by
  `scripts/test-master-red.sh`).
- A red gate names a culprit: the first pull request merged after the last master commit with a green gate, not the
  newest one; it gets a comment linking the issue.
- A red nightly blames nobody. Its issue also carries the label `full-red` and lists the pull requests merged since the
  last green full run. The session that fixes it finds the guilty one by running `full.yml` on chosen merge commits. A red
  full run by hand raises nothing.
- A red run raises nothing when the same workflow is already green on a newer commit. A lookup GitHub does not answer
  leaves a gap in the issue, never the issue out.
- Each workflow closes only its own issue: a green gate never closes one labelled `full-red`; a green full run of master
  (the nightly, or by hand on the tip) does, when its commit holds the red one.
- The `master-green` job of `gate.yml` fails a pull request while any `master-red` issue is open, unless the pull request
  has the label `fixes-master-red`. It is a required check once it is in the `gate required` ruleset.

To unblock: label the fixing or reverting pull request `fixes-master-red`; its merge turns the gate green and that issue
closes itself. An issue labelled `full-red` needs a green full run: try the fix with `gh workflow run full.yml --ref <branch>`
before the merge, and run `gh workflow run full.yml --ref master` after it. To revert, branch from master and run `git revert -m 1 <merge sha>`, then ship it through a pull request like any
change.

A hand build plus `install` stays for trying a build before it merges (a later release replaces it only once one is
published after it was installed):

```bash
headwork gate run cpu -- cargo build --release -p headwork
target/release/headwork.exe install    # renames the running copy aside, puts the build in ~/.local/bin, cleans old copies
```

Hooks, the CLI and finishers use the new build from their next call. Sessions launched by a hot-reload build switch
their MCP server at the next tool call and hand their exit to the new build. Sessions launched before hot reload
(`headwork doctor`, check `builds`, "pinned") keep their old MCP server until `/mcp` → headwork → Reconnect in that
session, or park and resume. Plugin files (`hooks.json`, `.mcp.json`) need a new session. A pinned launcher cannot
record its exit once a newer migration ran; `headwork close <name>` finishes such a session (docs/hot-reload.md).

**Legacy orchestrate scripts retired (2026-11-16).** The scripts in `~/.claude/skills/orchestrate/scripts` that headwork
replaced (the spawn, close, list and root scripts, with their `*.legacy.sh` twins and the `engine` switch) are gone, and so is
the undo path back to them. Spawning, closing and listing go through `headwork spawn`, `close` and `board` only.
`projects.conf` is gone. See `docs/history/decisions.md` (2026-11-16, legacy scripts retired).

**Plugin and hooks (2026-12-18).** headwork loads its plugin itself, from `<home>/plugin/` (`docs/decisions/2026-12-18-plugin-per-session.md`).
While `~/.claude/settings.json` still has `extraKnownMarketplaces.headwork` and `enabledPlugins."headwork@headwork"`, sessions
skip `--plugin-dir` and doctor warns `plugin-machine-wide`; delete both keys (then `sync-config`) once this release is installed.
To stop hooks for good, run an older release. The binary, `~/.headwork` and the PATH copy can stay; remove them with `rm -r ~/.headwork ~/.local/bin/headwork.exe`.

**The orchestrator is gone (2026-12-08).** It started with `headwork orchestrator` and was a store session; the command, the
role and the agent file are removed (`docs/decisions/2026-12-08-remove-orchestrator.md`). In older stores the words
`orchestrator` and `root` still parse (as the user for actors, `worker` for roles). The rename from root and children (2026-11-14) is in
`docs/history/decisions.md`.

**The shadow week** runs from 2026-11-14 to 2026-11-21. Managed sessions (workers spawned through the wrappers, and
the old orchestrator session) log every would-deny in the store. On 2026-11-21 read
`headwork shadow-report`; step 2 (`[hooks] enforce = true`, tick scheduled) waits for the user to review it. Do not
turn enforcement on before that.

`headwork shadow-report --since <when>` reads only events at or after `<when>` (an RFC 3339 time, a date `YYYY-MM-DD`
as midnight UTC, or a span back from now such as `24h`, `7d`); text and `--json` both carry the window. Each rule's
mode (`Log` or `Enforce`) is a constant in code, `RuleId::mode`, listed in `docs/headwork-guard-rules.md`; the retired
`[hooks] enforce` still wins where set and the config warning lists it as droppable; `enforce_rules` is retired (2026-12-10) and ignored
(the tick's closing of dropped tasks and removing still wait for `enforce`, while the merged-grace close and the ending of a closing task's own session do not; settling a review an older build left in `asking` does not,
since it is policy, not a deny, `docs/review-flows.md` section 16);
`doctor` and `shadow-report` show the rules that block. A worker with background work running (a background `Bash`,
`Monitor`, `Agent` or `Workflow`) may stop: it waits for the notification. The work counts from its start, across the
user's prompts, keyed by the task id Claude Code answered with, until a notification ends that id (a `Monitor`'s event
notifications end nothing), a `TaskStop` or `KillShell` names it (the plugin hooks both at `PostToolUse` for this), the
session logs a `session-end`, or it is 24 h old (`Store::background_live`, shared with the tick). A shell `claude` runs
besides the hook's also counts (`ops::waiting::claude_runs_shell`).

## The MCP tool hint

A worker, lead, part or reviewer session whose plugin cannot start `headwork mcp` runs without the headwork tools and idles
(reviews 103 and 104). The `SessionStart` hook of a task's session names the tools in its start context, built in-process
and starting no child: `ToolView` (`ops/mcp.rs`) is the one filter over the store and the session's identity that both the
MCP server's `tools/list` and the hook use, so the hint names exactly what the server lists. Only a `SessionStart` whose
`source` is `startup`, `resume` or absent gets it: `compact` and `clear` keep the process and its MCP connection.

- The hint line (`ops/mcp_missing.rs` `hint_line`) gives the tool count, the one `ToolSearch` query
  `select:mcp__plugin_headwork_headwork__...` that loads them, and a clause: if the select finds no headwork tools, run
  `<exe> mcp-missing` (full path, `missing_instruction`) and use the CLI fallbacks below.
- The hook records no event. The retired keys `[hooks] mcp_probe` and `mcp_probe_command` still load and are ignored.
  `docs/decisions/2026-12-18-drop-mcp-probe.md` gives the reasons and the accepted risk.
- The hidden CLI fallback `headwork mcp-missing` is for a session whose headwork tools are missing at any time: it reads
  `HEADWORK_SESSION`, as the hooks and the MCP server do, and logs an `mcp-probe` event with `ok` false and the error
  "reported missing by the session". The hint line and the reviewer part's brief name it, both with the program's
  full path (`ops/mcp_missing.rs` `missing_instruction`).
- `headwork report --status S --summary T [--link U]... [--pr U]` and `headwork recap --write <text|->` are the CLI
  fallback of the `report` and `recap` tools: they run the same code as the MCP server for the session `HEADWORK_SESSION`
  names (role from the store, own task only), and the hint line lists them (`done` has no CLI form, `docs/decisions/2026-12-07-cli-fallback-report-recap.md`).
  The Bash guard needs no row for them: neither word is an admin command.
- A reviewer part that runs `headwork mcp-missing` is ended by the tick and counts as lost, so it is reopened once
  (`docs/review-flows.md`, section 15.1).

## Retired config keys

`RETIRED_KEYS` in `crates/core/src/config.rs` lists every config key that is no longer read (the session caps `machine.max_workers`, `machine.idle_overflow`,
`project.*.max_workers` and `leads.max_parts`, `machine.notify_ntfy`, `backlog.file`, `backlog.leave_pointer`, `hooks.orchestrator_repos`, `hooks.orchestrator_writable`, `[orchestrator]`, `reviews.unsettled_timeout_min`
and `reviews.unsettled_fallback`), each with the date it
was retired. The 2026-11-25 entries (`project.*.heavy_slots`, `project.*.heavy_gate`, `hooks.root_writable`, the `max_children` caps, the `[todo]` section) are dropped: those keys are plain unknown-key errors again. `Config::parse` strips them from the merged table before
checking it, so a config that still holds one keeps loading; a
renamed key (none today) moves its value to the new key unless that is set. A list entry stays for one release window, then goes
(backlog B15), after which the key is a plain unknown-key error.

Each use is reported once per config hash: one `config-retired-key` event per key, one line on stderr for the command
that loaded the config (the hash is kept in `config-retired.seen` in the headwork home), and `headwork doctor` under
`config-keys` every time. The session caps are retired too: sessions are not capped, and the many-sessions finding is the only limit.

Project keys are detected from the main checkout (`docs/decisions/2026-12-04-project-keys-detected.md`): only `project.<name>.main` is required. A key the config sets and the repository shows the same is reported once per config hash as one stderr line (hash in `config-droppable.seen`), so it can be removed.

## Sandbox homes

A sandbox home is a throwaway headwork home a worker runs a dev build against, live, without the user's `Allow`
(`docs/decisions/2026-12-06-sandbox-homes.md`). It is a sandbox by its path alone: `<checkout>/target/headwork-dev/<name>`
(`headwork_core::sandbox::is_sandbox_home`), the build output of a checkout, which git ignores. Nothing inside the home
switches the sandbox off, since whoever made it wrote its config and store.

```bash
headwork dev init demo                  # <checkout>/target/headwork-dev/demo with the demo data; prints the two lines below
export HEADWORK_HOME=<checkout>/target/headwork-dev/demo
cargo run -p headwork -- board
headwork dev init demo --force --empty  # replace it with an empty store; --json prints {"home": ...}
```

`dev init` takes a kebab-case name, finds the checkout with `git rev-parse --show-toplevel` from the current folder,
refuses a home that holds anything unless `--force` (and then removes only that folder, never through a symbolic link),
writes a `config.toml` with two projects, `demo-app` and `demo-docs`, whose main folders are empty folders under
`<home>/projects/`, and migrates the store. Unless `--empty` it writes the demo data (`ops/dev_seed.rs`) through the store
and backlog operations the real flows use: a lead with two parts, tasks working, waiting on an ask, in review with a pull
request, queued and failed, sessions, an open ask, a review with two findings, a recap, an epic with three children (one
waiting on another), a blocked item, an item for the user and a few events.

**Why a dev build needs one.** Only the installed headwork (`~/.local/bin/headwork`, from `headwork update` or from
`target/release/headwork.exe install`) migrates the default home's store, `~/.headwork/state.db`
(`docs/decisions/2026-12-10-installed-only-migrates.md`). Any other build, a cargo build or a release run from another
folder, that opens a store behind its schema is refused before it copies or writes anything, with a message naming the
installed program; a store at its schema still opens, and a newer one still fails with `SchemaTooNew`. There is no
override: a build that needs a newer store runs over a sandbox home (`headwork dev init`) or is installed first. Homes
that are not the default one (a sandbox, a home under `target/tmp`, any other `HEADWORK_HOME`) are migrated by any build;
`install` migrates the store as the installed copy when it installs into the default folder.
`headwork doctor` never migrates: on a store behind it fails the `store` check and names the program that can open it. The one
exception is the smoke run `headwork update` makes over a scratch copy of the home, which migrates that copy to test the new build.

**How the home is told.** `Home::at` takes `HEADWORK_HOME` (or a command's `--home`) as written and as it resolves through
symbolic links. Either one being a sandbox path makes a sandbox, and the home is then the resolved path; a path written as
a sandbox that resolves to a folder that is not one (`target/headwork-dev/evil -> ~/.headwork`) is refused for every
command. Over a sandbox Claude Code's state file and the user's Claude folder are `<home>/claude/.claude.json` and
`<home>/claude`, and the config is confined (`Home::confine`): a project whose main checkout lies outside the home is
refused, and the notes folder exports write to (`[hooks] brief_writable`), the gate slots and the store
copies are `<home>/notes`, `<home>/gates` and `<home>/backups`, whatever the config says; no push
outbox is read.

**What runs there.** `main.rs` asks `sandboxed::outside` before any command runs, a match with no catch-all over every
command and subcommand, so a new one has to be placed. Allowed, because they stay inside the store:

| Command | Over a sandbox |
|---|---|
| `board`, `status` | do not reconcile lost sessions (that reads the process table by the store's pids) |
| `log`, `digest`, `recap`, `shadow-report`, `review show`, `flow check`, `config show`, `config reference` | as usual |
| `jobs` | lists; does not refresh the jobs' liveness by their pids |
| `review drop`, `review end` | as usual; the lead and the reviewer are told through the fake host |
| `usage` | reports what is stored; reads no transcripts (`--backfill` is refused) |
| `restore` | lists the copies only |
| `rule test` | decides with no git facts (`OfflineGit`: no branch, remotes or checks) |
| `backlog` list, show, output list/add/backfill, add, depend, undepend, relate, done, later, cancel, block, reopen, edit, import, export | as usual; a cancel of an item a live task works on is refused (it closes the task) |
| `tick`, `tick --json` | reconciles the sandbox store on fakes, with the stages that reach outside it left out (below); `--install` and `--uninstall` are refused |
| `mcp --serve` | serves the MCP tools over the sandbox store, on the fake hosts; the caller's role comes from `HEADWORK_SESSION` (below) |
| `dev`, `eval` | as everywhere |

Refused, with an error naming the command and saying it acts outside the store: `spawn`, `queue`, `close`, `answer`,
`tick --install` and `tick --uninstall` (each by its own name), `park`, `restart`, `resume`, `retitle`, `finish`, `self-exit`, `exited`, `launch`,
`hook`, `mcp` without `--serve` (the relay), `mcp-missing`, `install`, `update`, `release`, `migrate`, `gate`, `wait`, `release-notes`, `doctor`,
`clean`, `reap`, `job start`, `job forget`, `config check` (it loads the config), `restore <copy>`, `usage --backfill`, `backlog start`, `unblock`, `analyze`, `retry` (they spawn, or ask git in a project's checkout).

**What the sandbox fakes.** `host_for` returns the fake terminal host and `git_host` the fake git host
(`headwork_adapters::git::FakeGit`, no pull requests), so no pane is touched and nothing asks GitHub. The actor is the
user: `Identity::resolve` and `Identity::at` skip `HEADWORK_SESSION`, since the store's sessions are made up, so a session
row naming itself anything grants nothing. As a second line, starting queued tasks, spawning and closing refuse over a
sandbox (`ops/sandbox.rs` `refuse_outside`), for any path to them the allowlist missed.

**The MCP server over a sandbox** (`docs/decisions/2026-12-06-sandbox-mcp.md`). `headwork mcp --serve` runs there so the
tools can be tried live. It is the one exception to "the actor is the user": the server takes the caller's role from
`HEADWORK_SESSION`, looked up in the sandbox store (`Identity::resolve_serving`), so a seeded worker (`demo-login`)
or analyzer session can try `report`, `done`, `plan_*` and `analysis_*`. `HEADWORK_ROLE`
is never read, and no session, or one the store does not know, sees no tools. Every other command keeps the user as the
actor. The tools sort into three classes (`SANDBOX_REFUSED_TOOLS`, `SANDBOX_HOST_TOOLS` and the store tools), kept apart by
a test that walks the tool table, so a new tool has to be placed:

- Store tools run as usual: `board`, `status`, `usage`, `inbox`, `item_*` but `item_unblock`, `backlog_*` but the refused
  ones, `plan_*`, `analysis_*`, `loop_cycle` (over a made-up git host), `report`, `done`, `recap`, and `job_status`,
  which does not refresh liveness by pid.
- Host tools reach the fake terminal host, which runs nothing: `helper_tab` and `await_input`.
- Refused with the sandbox message before they run, whatever the role: `spawn`, `part_spawn`, `part_drop`, `queue`, `close`,
  `drop`, `answer`, `clean`, `reap`, `update`, `release`, `migrate_list`, `migrate_mark`, `park`, `resume`,
  `job_register`, `job_start`, `job_stop`, `job_forget`, `worktree_add`, `backlog_start`, `backlog_analyze`,
  `backlog_unblock`, `backlog_retry`, `item_unblock` and every `review_*` tool (they run `git worktree` in the project's checkout, which a sandbox's project folder resolves to the enclosing repository). `done` runs its checks and then stops at the
  close it would start, which refuses, as does the done check's command.
- `git_host` gives the server `FakeGit`, so nothing asks GitHub.

**The tick over a sandbox** (`docs/decisions/2026-12-06-sandbox-tick.md`). `headwork tick` runs there so the reconciliation
can be tried on a throwaway store. `tick_command` picks the fakes `tests/tick.rs` uses: `git_host` (`FakeGit`, no pull
requests), `FakeSlots` (no process of a session's tree), `FakeBranchDiff`, `NoUpdates` and `NoWatch` (the update reminder sees no installed build,
and no program starts) and `RoomyDisks` (every volume has room, nothing is asked of the machine's disks). The process table
is the one seam in the library, and it is chosen by the home's path, never by a flag: `ops/session_procs.rs` `table(home)`
gives `SystemProcesses` for an ordinary home and `NoProcesses` over a sandbox, where every recorded pid is gone and nothing
is ever signalled, so a seeded pid that names a real process is never ended. Every check and kill of a session's processes
(`runs`, `any_runs`, `end`, `end_all`, and with them `lost_sessions`, `closing`, `merged_grace`, the exit ladder, `park` and
`close`) goes through it, so over a sandbox `lost_sessions` marks a seeded session with a pid lost, and `closing` runs on the
store. Left out over a sandbox, because they read or act outside the store: worktree removal and the worktree commands
(`remove_worktree` leaves a worktree as present, `settle_worktree` decides nothing, and `Env::worktrees` refuses every
other git call in a project's checkout, so a review that needs git reports an error), the `gates` stage (`$HEADWORK_GATE_DIR`
can point it at the machine's slots), the `usage` ingest of transcripts, the `config` stage and the daily `migration_check` stage (the synced
repository and the migration repositories), `queue` and `auto_resumes` (they start sessions). The stages that write files
(`store_backup`, `push_outbox`, the notices) resolve inside the home through `Home::confine`.

## Eval homes

An eval home is where the evaluation suite (#899) runs the real lifecycle without reaching the user's store, panes or
repositories (`docs/decisions/2026-12-26-eval-homes.md`). Like a sandbox home it is told by its path alone,
`<checkout>/target/headwork-eval/<name>` with a kebab-case name, and nothing in its config or store widens it.

```bash
headwork eval init case-1            # an empty home, its store and projects/; prints the home and its terminal session
headwork eval init case-1 --force    # replace it, ending the processes its store recorded
export HEADWORK_HOME=<checkout>/target/headwork-eval/case-1
```

| What | Over an eval home |
|---|---|
| Commands | what a sandbox runs (`dev` and `eval` run anywhere), and `spawn`, `launch`, `hook`, `mcp`, `mcp-missing`, `close`, `answer`, `reap`, `wait`, `backlog start`, `finish`, `self-exit`, `exited`; the rest is refused (`sandboxed::runs_over_eval`) |
| Paths | arguments, and the paths of `spawn`, `item_output_add` and `helper_tab`, lie inside the home; `--home` may name only an eval home |
| Projects | main checkout with a repository of its own, worktrees, remotes and `extra_writable` inside the home; built-in or `scripts/worktree.sh` worktree commands; no `done_check`. Checked each time the config loads (`confine.rs`); a refusal names the way out |
| Recorded worktrees | inside the home, checked each time the store opens. One a worker makes outside is logged (`worktree-outside-home`) and never recorded |
| Hooks | a tool call that cannot be judged, also because the home is refused, is blocked (exit 2) |
| Terminal host | Zellij in the one session `hw-eval-<name>`, whatever `zellij_sessions` says; a command naming another session is refused (`OnlySession`). A home under `target/tmp` with no `host_bin` gets the fake host. With `[machine] host = "process"` it gets the process host instead |
| Ending processes | only a pid the store recorded with its start time; `reap` also what such a process started. The rest it lists as left running and logs (`reap-out-of-reach`) |
| Git host | the home's own forge (below); GitHub is never asked |
| Tick | leaves out `tick::MACHINE_STAGES`: gate slots, updates, desks, migration notes, installed builds (a sandbox too). Disks read as roomy, so a small volume pauses no queue (a sandbox too) |
| MCP tools | only `ops::sandbox::EVAL_TOOLS`, for workers and the console alike; tests hold it to the commands |
| Claude's files | `<home>/claude`, which `launch` names in `CLAUDE_CONFIG_DIR`, with the state file `.claude.json` (folder trust) and the transcripts in it |
| Sessions | no `--remote-control`; the user's logins for Claude and `gh` are taken out of the environment, and Claude updates nothing and clones no marketplace |

The caller's role is read from the home's store, as in an ordinary home. A worker session may not point `HEADWORK_HOME` at an
eval home from Bash: the guard opens only sandbox homes.

### The local forge

`<home>/forge/<name>/` holds one repository: a bare `origin.git` (default branch `master`), `ci.json` (the CI command),
`pulls/<number>/pr.json` and `comments.json`, `checks/<commit>.json` and its log, `refused.log`, and `conflicts.log` (a merge refused because it is conflicting, and a branch that took in a moved `master` it conflicted with; an amend, a clean rebase or a behind-only fast-forward refusal does not count). The runner makes one
with `Forge::create` (`headwork_adapters::forge`) and clones it into `projects/`; `Repo::fail_next_ci` makes the next CI
run fail, and `Repo::comment` adds a comment.

- **`gh`.** `eval init` copies `headwork` to `<home>/bin/gh`; started under that name it knows only `pr create`, `view`,
  `list`, `checks`, `merge`, `comment` and `run view <commit> --log-failed`, with `--json` shaped like gh's and `--jq`
  field paths. Any other command, flag, field or `--jq` form fails and is noted in the repository's `refused.log`, or in
  `<home>/forge/refused.log` outside a checkout. `launch` puts `bin` first on a session's `PATH`.
- **CI.** The origin's `post-receive` hook runs the command in a checkout of each pushed branch but `master`. Checks are
  pending while it runs and the push returns when it ends (at most 10 minutes). A commit CI has not reached is pending,
  and one whose run was killed has failed; push a new commit to run it again.
- **Merging.** `--merge` makes a merge commit, `--rebase` only fast-forwards. A draft, a conflict and checks that are
  pending or failing are refused, as a protected branch refuses them.
- **Reading.** headwork reads the same files (`LocalGit`); pull requests are `https://eval.invalid/eval/<name>/pull/<n>`
  and every one and every comment belongs to `eval-user`.

### The fake claude

`fake-claude` (`crates/eval`, `cargo build -p headwork-eval`) stands in for Claude Code. Installed as `<home>/bin/claude`
(`claude.exe` on Windows), it is what `launch` starts over that home, since `launch` puts `bin` first on the session's
`PATH`; no other home gets that prefix. It runs over an eval home only, and nothing installs it there by itself (`eval
init` installs only `gh`): without it a spawn over the home starts the real `claude` found later on `PATH`, with the home's own
empty Claude folder and no login.

It reads `<home>/scripts/<session name>.toml`, the `-n` name it was started with, else `<home>/scripts/default.toml`. Each
`[[session]]` is one launch of that name, in order, counted in `<name>.launches`; a launch past the last plays the last.

```toml
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "run", argv = ["git", "status"] },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "answered" } },
    { do = "mcp", tool = "done", arguments = { summary = "answered" } },
    { do = "exit" },
]
```

| `do` | What it does | Fields |
|---|---|---|
| `hook` | `headwork hook <event>` with Claude's JSON on stdin | `event`, `input` (added to the JSON), `blocked` |
| `mcp` | a tool call over `headwork mcp` | `tool`, `arguments`, `fails` |
| `run` | a program as a `Bash` call, between `PreToolUse` and `PostToolUse` | `argv`, `blocked`, `fails` |
| `write` | a file as a `Write` call, under `PreToolUse` | `path`, `content`, `blocked` |
| `ask` | `PushNotification`, then `AskUserQuestion`; with `save`, the answer is then written to that file as a `write` step does | `question`, `header`, `options`, `save`, `answer` (else a line typed into the pane, or the text of `<home>/answers/<session name>`, which it reads and deletes; an older such file is dropped when the ask opens) |
| `say` | a message in the transcript | `text` |
| `wait` | a line typed into the pane, submitted as a prompt | `seconds` (fails past it), `contains` (a line without these words is submitted and the step waits on) |
| `sleep` | nothing for a while | `seconds` |
| `quiet` | nothing for good, typed input included | |
| `crash` | exit with no hook | `code` (1) |
| `exit` | the `SessionEnd` hook, then exit | `code` (0) |

A script that ends without `exit` or `crash` leaves the session idle until `/exit` is typed, as headwork does to close
one; while it waits at a `wait` or idle it draws Claude's empty input line, `❯`, by which headwork types to it; a typed `/exit` ends a session at a `wait`, an open `ask` or a running `mcp` call too. The fake fires `UserPromptSubmit` for each typed
prompt and `Stop` before it waits at a `wait` or idle, ignoring what `Stop` answers; `SessionStart`, and a
`UserPromptSubmit` for the first prompt, only when a `hook` step does. A `PreToolUse` hook that rewrites a call fails the
step. Files a script writes must be committed or removed before `done`, else the close keeps the worktree. `blocked` and `fails` say what is meant to happen; anything else than the step says ends the program with code 70 and
the reason in the pane's log (`<home>/host/process/logs/`). The transcript is `<home>/claude/projects/<folder>/<session>.jsonl`
with a fixed token count per response, so usage and cost are counted.

## Eval runner

`headwork eval run` plays the checkout's cases through the real lifecycle over fresh eval homes and scores them
(`docs/decisions/2026-12-26-eval-runner.md`). The sessions are the fake claude, so no model is paid.

```bash
cargo build -p headwork -p headwork-eval
headwork eval run                                    # every case, once
headwork eval run --cases a,b -k 3 --save-baseline b.json
headwork eval run --baseline b.json --json
```

| Flag | Meaning |
|---|---|
| `--cases` | only these cases, comma-separated; default all, by name |
| `--binary` | the headwork under test (default this program); every command over an eval home is a subprocess of it |
| `--fake-claude` | default `fake-claude` beside this program |
| `--tier` | `fake` (default), or `live`: the real `claude`, which costs money ("The live tier") |
| `-k` | runs of each case, default 1 |
| `--baseline`, `--save-baseline` | compare with, or write, a baseline |

It exits 0 only when every run passes and nothing regressed. A run passes when the item ended done, the hidden test
passed, the scripted user marked nothing and every hygiene check holds.

A case is `evals/cases/<case>/` (kebab-case):

| File | Holds |
|---|---|
| `case.toml` | `[live]` (below; a case without the table is refused in the live tier), `[faults]`, `conflict`, `check` (the hidden test's argv, required), `ci` (default `["git", "--version"]`), `timeout_s` (default 1200), `ask_timeout_s` (default 600), `review` (the items' review level, default 0), `epic`, `[[item]]`, `[[comment]]`, `restarts` (below); no other field |
| `seed/` | the repository's files |
| `ticket.md` | the brief; its first non-empty line, without `#`, is the item's text and title |
| `answers.toml` | optional `[[answer]]` entries: `question` (a substring, any case), `answer` (an option; else the first option that starts with it, else that holds it, any case), `unexpected` |
| `script.toml` | the fake claude's script, required in the fake tier: what a session with no script of its own plays |
| `scripts/<session name>.toml` | optional scripts of single sessions, by the `-n` name |
| `hidden/` | copied over a fresh clone of the origin before `check` |

| Field | Meaning |
|---|---|
| `[[item]]` | one more item: `text` (its title), `brief` when the text does not say what to do, and in an epic `after`, the earlier `[[item]]` entries it waits for, numbered from 1 |
| `epic` | the ticket is an epic and the items are its children. It is added as the user's own (`--owner user`), so `backlog start` moves it on with no analysis, and the epic runner starts the children. Children and epic done, the runner plans a re-plan child, whose session plays `script.toml` and calls `plan_finish` |
| `[[comment]]` | `pr`, `body`: the runner posts it on the forge once that pull request exists and every running pane shows the input line on two looks in a row, so the session has ended its turn |
| `[live]` | the live tier only: `timeout_s` (required, replaces the case's) and the two faults, `kill_after_commit` and `fail_first_ci` |
| `[faults]` | the same two faults in the fake tier, `false` by default. No shipped case sets them, since a script causes its own; the runner's tests do |
| `kill_after_commit` | once a branch of the project holds a commit of its own, the runner ends a task's recorded `claude` (its pid and start time, never a name), once per run |
| `fail_first_ci` | the forge fails the first CI run of a pushed branch without running the command; its log says a new push runs CI again |
| `conflict` | the items are meant to conflict: the run's `conflicts` lists each merge refused because it is conflicting and each branch that took in a moved base it conflicted with (an amend, a clean rebase or a behind-only fast-forward refusal does not count), and `summary.md` says whether one happened. A run without one does not fail |
| `restarts` | the sessions after a task's first the run is to have, over all its tasks; another number is a mark. Any number passes when absent |

A fresh home numbers its items from 1, the ticket first, so a session's name (`i<id>-<words>`, or `e<epic>-<id>-<words>` for
a child) is known when the case is written.

Each run makes the home `eval-<case>-<n>`, seeds and pushes the project `app` into the home's forge, adds the items and
starts them (`backlog start --now`, `backlog start` for an epic), then ticks and answers about every second until the items
(the epic alone) are done, one is cancelled, all the unfinished ones are blocked with no ask and no running pane, or
`timeout_s` passes. It goes on until every task is closed and no pane runs: after done
or cancelled up to `timeout_s`, and at least 30 s after any end. The home is kept afterwards; the processes its store
recorded are ended, and a store that cannot be read is the run's error. The runner's git calls and the hidden test run
without the `GIT_DIR` family of variables.

**The scripted user** answers every waiting ask: the sheet's `answer`, else the option marked `(Recommended)`, else the
first. It uses `headwork answer`; a session's own dialog refuses that, so the answer goes to `<home>/answers/<session
name>`, which the fake claude reads; in the live tier the dialog hook reads it, in another form ("The live tier"). The scripted
user types nothing into a pane. It marks an ask the sheet calls unexpected, an ask for
free text, an ask still waiting after `ask_timeout_s` or when the run ends, a failed `headwork tick` (once per exit status
and message) and an answer that could not be handed over. A run is also marked when a session ended on a failed script step
(exit 70), which a resumed session could otherwise make good, when `restarts` differs, when a `[[comment]]` was never
posted and when a fault never happened.

**Figures**: `hidden_passed`, `marks`, the sums of `headwork numbers` over the home (`merged`, `untouched`, `touches`,
`asks`, `quiet_gaps`, `quiet_hours`, `lost_tasks`, `lost_sessions`, `cost_micros`), `restarts` (sessions of each task
after its first, summed), `hygiene_failures`, `wall_s`. A week or a project of `numbers` without one of those figures is an
error. **Hygiene**: `worktree` (only the main checkout), `processes` (`reap --dry-run --just-ended` would end nothing
and spares nothing of the home's sessions as out of reach, and nothing recorded runs; `--just-ended` drops the 60 s settle
window and exists only for a dry run), `host` (no pane runs), `recap` and `report`, required only on items that had a task
(when no item had one, both fail).

**Report.** `target/headwork-eval-results/<UTC stamp>/` holds `<case>-<n>.json` (with the headwork and claude versions, the
models and the config hash) and `summary.md`; `--json` prints the whole report. A baseline holds the smallest and largest value of each figure per case, with the headwork and claude versions, the
models and a hash of the Claude configuration (`AGENTS.md`, `CLAUDE.md`, `machine.md`, `settings.json`, `skills/`,
`agents/` in `$CLAUDE_CONFIG_DIR`, else `~/.claude`). A regression is a figure outside its range on the worse side: more
marks, touches, asks, quiet gaps, lost tasks or sessions, restarts or hygiene failures, or less passed, hidden passed,
merged or untouched. Wall time, quiet hours and cost are only reported. A case the baseline lacks, and other versions,
models or configuration, are noted.

### The live tier

`headwork eval run --tier live` starts the `claude` found on `PATH` in the home's own Zellij session `hw-eval-eval-<case>-<n>`
(`docs/decisions/2026-12-27-live-eval-sessions.md`). Every run is paid usage: an agent asks the user first, with an `Allow`
question that names the command and the expected cost.

**Login.** Run `claude setup-token` in a terminal and save the token it prints as the only line of
`~/.headwork/claude-eval-token`. Without the file the tier is refused. Do not set `CLAUDE_CODE_OAUTH_TOKEN` for the whole user:
it comes before the normal login and switches Remote Control off in every session. Only the runner reads the file. It hands the
token on as `HEADWORK_EVAL_TOKEN`, which only the terminal session of an eval home keeps, and `launch` gives it to `claude`
as `CLAUDE_CODE_OAUTH_TOKEN`. A tool the session starts inherits it.

**The home.** A file `<home>/live` marks it. `<home>/claude` holds a copy, made for each run, of the files the config hash covers;
the copied `settings.json` has Remote Control off, `claudeMdExcludes` for the instructions in the folders above the home, and
no `apiKeyHelper`, `statusLine`, plugins or login variables. `<home>/bin/headwork` is the headwork under test.

**Dialogs.** The plugin of a live home has a second `PreToolUse` hook for `AskUserQuestion`, `headwork eval answer-dialog`. It
waits for headwork's own hook to open the ask (15 s, else it says nothing: the call was refused), writes the call's questions to
`<home>/answers/<session name>.asked.json`, and waits for `<home>/answers/<session name>`, where the runner puts the sheet's answer
to each question. It returns the call allowed with the answers in it, so no dialog shows and nothing is typed. A hook that fails or
finds no ask leaves the reason in `<home>/answers/<session name>.error`; a dialog still unanswered when the run ends is a mark
that names it.

**Also checked:** `session` (the run ended its terminal session) and `token` (no file of the home outside `bin/` and `projects/`
holds the token; a file that cannot be read fails it too). `gh` commands the forge refused are listed in the run's JSON (`refused`) and in `summary.md`; they are gaps in
the suite and fail nothing. A real claude would just do the work, so the live tier causes the faults the scripts
cause: `ci-retry` sets `fail_first_ci`, `crash` sets `kill_after_commit` and its ticket asks for a pause between its two
commits, `review-comment`'s ticket has the worker wait for the comment with `headwork wait --pr <url> --merged` in the
background, and `overlap` can only invite its conflict, which `conflict` reports.

### The cases

The gate runs headwork's lifecycle end to end on every pull request through eight cases, each aimed at one mechanism, so a
failure points at headwork (`docs/decisions/2026-12-26-eval-cases.md`).

| Case | Mechanism |
|---|---|
| `greenfield` | ticket to merged pull request |
| `bug-fix` | a hidden test that fails on the seed passes after the fix |
| `epic` | three children in `after` order, started by the epic runner, then the re-plan child, whose session finishes the epic with `plan_finish` |
| `ambiguous` | an ask, answered from `answers.toml`; the answer ends up in the committed file |
| `ci-retry` | failing checks refuse the merge; the fix is pushed and merges |
| `review-comment` | an `agent:` comment is typed into the waiting session, which answers with `pr_reply` |
| `crash` | a session dies mid-way; the tick marks it lost and starts a new session in the same worktree, whose first prompt names the handoff with the dead session's recap (takes over a minute: the settle time) |
| `overlap` | two items change the same file; the second is refused the merge, rebases and pushes with `--force-with-lease` (the real claude may avoid the conflict; the hidden test takes the lines in either order) |

`crates/headwork/tests/eval_cases.rs` plays each through `headwork eval run --tier fake`, one test per case, in a checkout of
its own, so they run side by side; it also checks that every folder of `evals/cases` has a test and that every hidden test
fails on its seed. Every case's `answers.toml` ends with an entry for `""`, which any question holds, so an ask the sheet
does not list is marked unexpected. No quiet or lost-session timer is shortened: the quiet timers are constants
(`crates/core/src/quiet.rs`) with no config key and no case reaches them, and the settle time of a lost session is a
constant `crash` waits out. The test program is the fake claude. Check commands run through git's own shell
(`git -c "alias.check=!sh ./hidden.sh" check`), so they need nothing but git on Windows, macOS and Linux.

```bash
cargo test -p headwork --test eval_cases -- crash
```

## PR comments with no live session

Start a PR comment with `agent:` to send it to the task's agent; any other comment is stored and skipped as `unaddressed`. An edit that adds `agent:` is seen when the pull request is next read: at once when GitHub moves its `updatedAt` on a comment edit, else on the daily pass over the whole window (up to a day).

When the user comments on a task's pull request and the task has no session, the tick reacts (`docs/internals.md`, "Comments with no live session"):

- A parked task keeps the comment until `headwork resume`; the resumed session's first prompt names it.
- A task whose session the user ended while it was in review is resumed by the tick as `launch --fresh` once a comment arrives and its pull request is still open. At most one relaunch per burst of comments and `[pr_comments] relaunch_per_day` (3) per task per day; each is logged as `pr-comment-relaunch`. Set `relaunch_per_day = 0` to turn it off. A parked, dropped or closed task is never relaunched.
- A comment on a merged or closed pull request of a closed task files a follow-up backlog item and starts it (`pr-comment-followup`); look for it on the board.
- A comment that has gone undelivered for more than a tick (for example on a parked task) is listed under "Needs you" by `headwork digest`.
