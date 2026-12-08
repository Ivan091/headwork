# headwork operations

How headwork runs on this machine, moved out of `CLAUDE.md` unchanged: scheduling the tick, panes and titles, folder
trust, park and resume around a restart, and the step-0 migration with its undo and rename notes.

## Scheduling the tick

`headwork tick` is idempotent and takes `tick.lock`, so a scheduler may call it every few minutes. `headwork tick
--install` creates (or replaces) the one Windows scheduled task "headwork tick": every 5 minutes, the current user,
no admin, running the installed `~/.local/bin/headwork.exe tick`; `headwork tick --uninstall` removes it
(`ops/schedule.rs`). On macOS the same commands write and load, or unload and delete, the user launch agent
`~/Library/LaunchAgents/com.headwork.tick.plist` (`launchctl bootstrap`/`bootout gui/<uid>`, every 5 minutes, output in
`<home>/tick.log`, `ops/launchd.rs`); cmux's socket must be in `automation` mode for it (`docs/cmux.md`, "Outside a cmux
terminal"), and `headwork doctor` (check `tick-agent`) says whether it is loaded. Sessions run either only after the
user's `Allow` tap naming that command; nothing installs it silently.

A tick that fails in one stage records a `tick-error` finding and goes on with the next (`Run::stage`). `gh`, wmux and
cmux calls end after 60 s. While a tick runs, `<home>/tick.started` holds its pid and start time; a run that finds the
lock held for over 15 minutes exits 1 with `tick-hung` (a standing finding, and `doctor` check `tick-hung`) and never
takes the lock from the live process.

It only reports until `[hooks] enforce = true`.

On Windows the task runs no console window (`ops/windowless.rs`): `tick --install` writes `headworkw.exe` beside the
program, a copy of it whose PE header names the GUI subsystem, and the task runs `headworkw.exe tick`. A program named
`headworkw` only forwards: it runs the `headwork` beside it with the same arguments under `CREATE_NO_WINDOW`, so the
tick and every console program it starts (git, gh, bash, wmux) share one console that has no window, and appends their
output to `<home>/tick.log`. It forwards to whatever `headwork` sits beside it, so hot reload and `update` need no new
launcher. A task installed before this runs `headwork.exe tick` directly and flashes a window; `doctor` (check
`tick-task`) says so, and `headwork tick --install` (after the user's `Allow` tap) replaces it.

## Panes

`[layout]` in `config.toml` decides where a worker opens in its project's workspace. The default, `mode = "panes"` with
`panes = 4`, gives each worker its own pane, at most a grid of four equal quarters, two rows of two, and never a pane
smaller than a quarter: the first worker holds the whole workspace, the second takes the bottom half, the third the top
right quarter, the fourth the bottom right; a fifth and later stack as tabs on the pane with the fewest sessions (then
the largest, then the later one). Rows, not columns, because wmux splits only the first pane top and bottom; any other
pane it splits only side by side (`layout agents --anchor-pane`). A worker takes a free pane when there is one, and no
empty pane is cut ahead of time. A worker that closes takes its pane away and the pane beside it takes the space; the
next worker splits that half back into quarters. When both workers of a row close, the other row grows into two
columns; then the next worker splits the left column, and the right one is never cut into narrow strips, so further
workers stack until the workspace empties. The workspace closes with its last worker. A pane that still holds a session
(a stacked worker, the orchestrator) stays. `mode = "tabs"` keeps every worker a tab. Workers already open are never
moved (wmux cannot move a surface). The pure choice is `core/src/layout.rs`. `headwork board` prints each session's
pane, or that it is a tab. Why it works this way is in `docs/decisions.md` (2026-11-14, split panes; 2026-11-16, panes
close with their worker; 2026-11-19, a grid of quarters). Run the real check with
`headwork gate run cpu -- cargo test -p headwork --test live -- --ignored`; it opens and closes `headwork-test` workspaces.

With `panes = 2` (or 1) the one split is side by side instead: the second worker takes the right half, left and right
with a vertical divider, later workers stack as tabs, and a closed worker's pane gives the whole workspace to the other.
A larger limit stays rows first because only rows first reaches the grid (`docs/decisions.md`, 2026-11-19, two panes
side by side).

`mode = "workspaces"` gives every worker a workspace of its own, titled with the task name (`<project>-<slug>`) and
holding one full-screen pane: no splits, no stacked tabs, and the workspace closes with its worker. Workers opened
earlier in a project workspace stay where they are. A worker opens a short-lived helper session of its own (a separate
program in wmux, not an `Agent` subagent) with the `helper_tab` MCP tool: always a new tab in its own workspace, labelled
`headwork:helper`, which does not keep the workspace open when the worker closes. See `docs/decisions.md` (2026-11-19, one workspace per worker).

## Notification policy

`[notify] push` says which tick findings reach the phone as a host notification:

```toml
[notify]
push = "failures"
```

- `all` (the default): every finding that carries a notice pushes, as before.
- `failures`: only failures push (`FindingId::is_failure`): spawn timeout, pane lost, a worktree that cannot be removed,
  disk stop, runaway file, dead dependency, trust prompt, failed review, tick error or hang, failed update, starved gate,
  and epic or item runner trouble. Every other finding (`stuck`, `idle-slot`, `merged-idle`, `rules-stale`,
  ...) is digest-only: it still stands, still shows on the board and in the "Needs you" digest after
  `finding_hours`, but pushes nothing.
- Under both, asks and their reminders, the daily digest push (`push`), the stall push for a chain, the
  push outbox and the update-failed notice are unchanged. A stuck session that needs action still wakes the orchestrator.

The policy comes from the flow audit of 2026-12-02 (section 5, backlog #393).

## Pane titles

Each worker's pane or tab is titled `<task name>`, from `title` (default `{name}`; `{role}` (`lead`, `part`, `reviewer` or `worker`), `{model}` and `{effort}` also work), set
when the pane opens, re-asserted by every tick, and by `headwork retitle [<name>]` on demand. The effort is the stored
one, else the level Claude's settings give the model (`ops/effort.rs`), else `medium`; spawn stores it. `?` shows only when
it cannot be told. See `docs/decisions.md` (2026-11-14, pane titles).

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
See `docs/decisions.md` (2026-11-18, folder trust).

## Running with no orchestrator

`[orchestrator] enabled = false` in `config.toml` runs headwork with no orchestrator session
(`docs/decisions/2026-12-08-orchestrator-off.md`, which maps each standing orchestrator rule to the code that replaced it).
The dashboard is where tickets are made, analyzed, started and answered, from the PC or the phone over the tailnet
(`docs/dashboard.md`, sections 8a to 8c); the tick's notifications are how failures reach the user.

- `headwork orchestrator` refuses and points at the dashboard.
- The tick starts `headwork dash` on the dashboard port when nothing serves it, without opening a browser (event
  `dash-started`; a server that will not start is a `tick-error` finding). A `headwork restart` ends the dashboard, and the
  first tick after it starts it again.
- What the tick told the orchestrator (a spawn that timed out, a launch it retried, a lost session, a close after the
  merge grace, a failed review respawn, a stall) goes to the notifier under its finding, so `[notify] push` decides what
  pushes; the me-studio push outbox goes out as the host notification alone.
- Park and resume leave the orchestrator out; the graph draws no orchestrator node.
- Workers' rules name `headwork` where they named the orchestrator and gain a "No orchestrator" section: the report on
  the ticket counts, and a `SendMessage` to `orchestrator`, `root` or `headwork` is refused (event `message-unsent`, the
  message kept in it).
- `headwork doctor` checks `notifier` (the terminal host answers) and `dash` (a dashboard serves the port and accepts the
  saved write token); either failing fails doctor.

Set `enabled = true` to go back: the next tick and session start render the rules with the orchestrator's address again,
`headwork orchestrator` starts, and park and resume take it in. Nothing is stored differently while it is off.

## Restart: park, then resume

`headwork restart` (below) does all of this in one go. Before restarting the computer, tell the orchestrator "park" (its MCP tool starts it), press Park in the dashboard's Machine panel (`docs/dashboard.md`, section 8c; Resume there after the restart), or run `headwork park` by hand; none needs an orchestrator session, and a finished park sends a notification saying whether it is safe to restart. It waits
up to `--deadline` seconds (default 300) for each session's recap and each `checkpoint` job's next checkpoint, asks
every worker to exit in one pass of the outside exit ladder (so the park takes one ladder however many workers run),
then closes the panes, ends what stayed and prints "safe to restart". After the restart start wmux and run `headwork resume`; the panes come
back as new Claude sessions with an empty context (resume never continues the old conversation; the recap carries what
the session knew: its own, or a mechanical one from the store, and after a crash the handoff file is built at resume),
with the same names and Remote Control, the permission mode each was last in (its transcript's last `permissionMode`,
else the one its hooks reported), registered jobs restart, and
`<home>/recaps/park-<id>.md` is the summary for the orchestrator. Nothing installs a logon task: creating it is the user's
step (migration note `migrations/2026-11-29-resume-logon-task.toml`), and `headwork park` prints the exact command at the end of
its summary. Run once, it resumes at every logon:

```bash
schtasks /Create /SC ONLOGON /DELAY 0001:00 /RU "%USERNAME%" /TN "headwork resume" /TR "\"<path to headwork.exe>\" resume --logon --wait 180" /F
```

`resume --logon` acts only when a park is left unresumed, a task is parked or interrupted (crash-interrupted ones are left to the orchestrator, which asks) or an orchestrator needs to come back: with nothing parked, or after a
resume has run, it exits at once without waiting for the host, so the task is safe at every logon and safe to run twice. Closed
and cancelled tasks are never parked, so it never brings them back.

The park process holds `<home>/park.lock` for its whole run. It waits up to 3 s to take it, and when it cannot it refuses ("a park is
already running"). A machine that is `parking` with the lock free is a stalled park (its process died): `headwork park` or the
dashboard's Park carries it on with a new deadline. A detached start (the dashboard's Park, the orchestrator's `park` tool) first writes
`<home>/park.starting`; for 30 s after it a free lock still counts as a park starting, not a stalled one, so a second click or tool call
is refused, in any mode, instead of starting a second process. The park process removes the marker once it holds the lock. The detached runs append their output to `<home>/park.log` and `<home>/resume.log`.

`--logon` leaves sessions a crash interrupted to the orchestrator; by hand they are resumed too.

Automatic resume, at any hour: while the machine mode is normal (checked again before each task, so a park stops it), the tick resumes an
`interrupted` task whose newest interrupt came from `process-lost`, not from a session the user ended, 10 minutes after it became
interrupted and at most once per 12 h (event `auto-resume`). The retired `machine.resume_after_crash` no longer changes it: `ask` does not stop the resume, because the user asked for unattended
recovery and nobody may be there to answer. A task with no free room (no slot, full overflow, project or part cap, busy main-only kind) is left silently and tried on a
later tick. Launch retry: a task that failed at its first start on a host timeout is requeued once, 60 s to 1 h later
(`docs/internals.md`).

The orchestrator (started with `headwork orchestrator`, which records the pane it runs in) is parked and resumed too:
park takes the recap it wrote in the turn that started the park, else asks it for one in its pane and waits (event
`orchestrator-asked`, or `orchestrator-unasked` with the reason), and closes it as its very last step, after every worker:
the own exit ladder in its pane (plainly, then after Escape, then Ctrl+C twice), up to `exit_grace_s` each, then
its processes ended and its pane closed, so Claude Code archives its Remote Control session (`ParkedOrchestrator.end`, events `exit-asked`,
`orchestrator-closed`). A park that runs inside the orchestrator (in its pane, or under its `claude`, as the `park` tool's
run does) hands that step to a detached `headwork park --close-orchestrator <id> --after <pid>` that waits for the park to
exit first; `park --keep-orchestrator` (tool argument `keep_orchestrator`) leaves it for the restart. Resume opens a new orchestrator session in an `orchestrator` workspace in the folder it ran in, with
its recorded name and the recap in the summary (a mechanical one from the board and the log when it wrote none), at logon too and after a crash. An orchestrator that still runs is left
alone. An orchestrator conversation the store knows that runs outside headwork (wmux reopens Claude panes after a reboot
with a plain `claude --resume <id>`, so the store saw it end) is found by its session id in the host's surface states:
park records it with a mechanical recap (it has no `recap` tool), and resume, after a park or a crash, closes that pane
and opens a new session under headwork from the mechanical recap. A `headwork resume` started inside a pane it is about to close (such an
orchestrator running it through Bash) goes on as a detached process. See `docs/decisions.md` (2026-11-14, the root
parks and resumes; 2026-11-21, an orchestrator running outside headwork) and `docs/decisions/2026-11-27-park-closes-orchestrator.md`.

## Restart in one command

`headwork restart [--deadline 300] [--wait 120]` is park, stop, resume in one run (decision
`docs/decisions/2026-12-03-restart-command.md`). It parks every session and job (the orchestrator last, from its recap),
ends the `headwork tick` and `headwork dash` processes of this home (never itself or its ancestors; MCP servers and
launchers went with the park) and a running scheduled tick (`schtasks /End`), so no `headwork.exe` and no tick lock stays
held, names what still holds the folder of a parked or interrupted task, starts the tick again (`schtasks /Run`, only when
the task exists; the macOS launch agent comes back on its own interval) and resumes what was parked. The dashboard is
ended and not started again: it runs in a terminal. Ending the scheduled tick can cut it mid-action; the next tick
reconciles the store with the panes, and the event `restart-stopped-processes` records what was ended.

Run in a terminal pane, or under the orchestrator's `claude`, it goes on detached, because the park closes that pane:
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
headwork wait --review 12              # the review is no longer requested, running or rechecking
headwork wait --job 4                  # the job is over, or its process no longer runs as itself
headwork wait --task <name> --merged   # every recorded pull request of the task is merged
```

Exactly one target; `--merged` goes with `--pr` and `--task` only. `--timeout` takes `90s`, `30m`, `6h` (default) or `1d`.
Exit 0: it happened, one line on stdout says what. Exit 1: the timeout ran out. Exit 2: it cannot tell, and stderr says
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

Run from a session (`HEADWORK_TASK` set), it logs `wait-started` (pid, process identity, the target as kind, number or
URL, and the arguments as typed) and, on every way out (merged, timeout, cannot tell, an error), `wait-ended` (pid,
code) in the event log. `Store::live_wait_records` lists the starts without an end with their targets, and the `Stop`
hook keeps those whose pid still names the recorded process (`recorded_liveness`), so a killed wait does not count. A
registration that fails is not fatal: with `HEADWORK_SESSION` set but `HEADWORK_TASK` missing, unparsable or not a task
in the store, or a session id the store does not know (the session is then left out of the event), the command prints
`headwork wait: not registered (<why>): the Stop guard will not see this wait` on stderr and runs on; a failed
`wait-started` or `wait-ended` write warns the same way and the exit code stands.

The rule `stop-wait-unwatched` denies a worker's stop while its task is working, in review or merged and it has a target
nothing watches: an open recorded pull request, a running or rechecking review it leads, a running job, in that order,
with no ask this turn and no user at the pane. A target is watched by a live `headwork wait` that names it: `--pr` or
`--checks` on that pull request by its URL (a bare number may resolve in another repository), `--review N` for the review, `--job N` for the job
(`core::wait::first_unwatched`, `WaitedOn::matches`); a wait on something else, and `--task`, watch no target. The
reason names the first unwatched target and the commands for it: for a pull request `headwork wait --checks <url>` while
CI runs, or `headwork wait --pr <url> --merged` for a merge by someone else. Any live wait still excuses
`stop-unfinished`. Other background work does not excuse it; a lead's live part wakes it by message, so a part is no
target. A pull request recorded merged or closed is no target. It starts
as a `Log` rule in `RuleId::mode`; promoting it is a reviewed change
(`docs/decisions/2026-11-30-headwork-wait.md`).

## An integration epic on this machine

An epic of a project that takes it (`docs/backlog.md`, section 16) leaves branches on origin named `epic-<id>-<words>`, one per
epic, that nobody commits on. Its parts open pull requests into that branch, so master and the release workflow do not move
while the parts merge. The epic's last child opens one pull request into master; its merge runs the full CI and ships one
release. If that release misbehaves, roll back with `headwork update --to <tag>` (the tag of the release before it). After the
epic is done its branch can be deleted on origin. A park keeps the branches and the store rows (`epic_branches`, `task_bases`).

## Migration on this machine (step 0)

Milestone 7 installed headwork for real, with `hooks.enforce = false` (shadow mode). `headwork doctor` checks all of it
(binary, PATH, config, store, wmux, gh, claude, plugin entry, hooks file, enforce switch, disk, deprecated config keys,
orchestrator session, claude processes) and exits 1 on a problem; `headwork shadow-report` lists the would-deny events by rule id.

What changed in the live setup:

| What | Where |
|---|---|
| The binary, copied from `target/release/headwork.exe` | `~/.local/bin/headwork.exe` (on PATH) |
| Config and store | `~/.headwork/config.toml`, `state.db` (`config.toml.import` is what `headwork import` wrote) |
| The plugin, as a local marketplace pointing at `S:/Code/headwork/headwork` | `extraKnownMarketplaces.headwork` and `enabledPlugins."headwork@headwork"` in `~/.claude/settings.json` |

The plugin does nothing in a session headwork did not start: its hooks run `${HEADWORK_EXE:-true}`, and only the
launcher sets `HEADWORK_EXE`. Its MCP server connects with no tools in such a session. A hook that fails (missing
binary: exit 127, broken config: exit 1) never blocks a call, and a hook takes about 30 ms.

A release is made by hand (`gh workflow run release.yml --ref master`, then `gh run watch`; no merge starts it,
`docs/decisions/2026-12-03-release-by-hand.md`), refused unless the commit has a green full gate run (below), built by Actions (`release.yml`) and installed by `headwork update` (`ops/update.rs`,
`docs/autoupdate.md`), safely while sessions run the old build (docs/hot-reload.md). With `[update] enabled`, three
things start it, each as a detached process logged `update-triggered`: the close of any task of `project`
(`finish` starts `headwork update --wait 30`, which waits for that merge's release), the tick when its poll is due
(every `poll_min` minutes, when the tick is scheduled; the decision is `poll_due` in `core/src/update.rs`),
and by hand: `headwork update`, or the orchestrator's MCP tool `update`. `--to <tag>` installs a given release, newer
or older (a rollback), and is the orchestrator's and the user's only. Workers no longer build or install after a merge.
A failure worth telling (deterministic at once, transient from its third attempt) raises the standing finding
`update-failed` until a later release installs, sends a host notification and leaves a line for the orchestrator's next
prompt (`update.json` `notices`, taken by the `UserPromptSubmit` hook), which pushes it to the user; an install that
changed plugin files or migrated the store leaves a line too. Each is told once.

The release's first job, `full-gate`, lists the `gate.yml` runs of the commit being released (`gh run list --workflow gate.yml
--commit <sha>`) and fails the release unless one with event `push` or `schedule` (any but `pull_request`; both run `check.sh --tier full`, on Windows and
macOS; pull requests run the `pr` tier, which does not count) concluded `success`. Every job of the run must pass for that
conclusion. Right after a merge the push run is still going, so wait for `gh run watch` on it, or rerun a failed one, before
starting the release.

### Master red

`master-red.yml` runs when a `gate` run of `push` or `schedule` on master ends in failure (per-SHA concurrency, no cancel).
The first failure re-runs the failed jobs once (`gh run rerun --failed`), which absorbs a flake. If the re-run (attempt 2) fails
too, `scripts/master-red.sh` opens one `master-red` issue naming the commit, the failing jobs and tests, and the culprit pull
request (`gh api repos/<repo>/commits/<sha>/pulls`), and comments on that pull request. A later failing run of the same
commit adds nothing.

Rule: merge nothing else into master until the issue is closed by a fix or a revert. To revert, branch from master and run
`git revert -m 1 <merge sha>`, then ship it through a pull request like any change.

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
`projects.conf` stays; `headwork import` still reads it. See `docs/decisions.md` (2026-11-16, legacy scripts retired).

**Undo, step 0 (plugin and hooks):** delete the keys `extraKnownMarketplaces.headwork` and
`enabledPlugins."headwork@headwork"` from `~/.claude/settings.json` (then `sync-config`). New sessions load no plugin.
The binary, `~/.headwork` and the PATH copy can stay; remove them with `rm -r ~/.headwork ~/.local/bin/headwork.exe`.

**The orchestrator as a store session:** `headwork orchestrator` starts `claude --agent <agent> --remote-control
orchestrator -n orchestrator` here, records it as the store's orchestrator session and gives it its identity. `--name`
changes the name; the agent is `orchestrator` (user or launch-folder `.claude/agents`), `root` only when just `~/.claude/agents/root.md` exists, and
`--agent` overrides both.

**Root and children became orchestrator and workers (2026-11-14).** The coordinating session was called the root and the
sessions it spawns children; `docs/decisions.md` (2026-11-14, orchestrator and workers) lists every renamed name. What
still takes the old names:

| Old | New | The old one |
|---|---|---|
| session name `root` | `orchestrator` | an address: a worker's `SendMessage` to `root` or `orchestrator` goes to the live orchestrator's name (`PreToolUse` hook) |
| `HEADWORK_ROLE=root`, `child` | `orchestrator`, `worker` | no longer read: the role comes from the store's row of `HEADWORK_SESSION` (`docs/decisions/2026-12-04-role-from-the-store.md`) |
| roles, actors, rule ids (`root-git`, `child-edit-outside`, ...) in the store | `orchestrator-git`, `worker-edit-outside`, ... | migration 0009 rewrites them; the old spellings still parse |
| `hooks.root_writable` | `orchestrator_writable` | a retired key, still read; `headwork doctor` warns (check `config-keys`) |
| rules files `root.md`, `child.md` in the rules folder | `orchestrator.md`, `worker.md` | read when the new file is missing |
| rule scopes `root`, `child` (`rule_add`) | `orchestrator`, `worker` | accepted and stored as the new word |

The rules a worker gets name the orchestrator's live address: the store's live orchestrator session (`rc_name`), else
the `-n` name of an unmanaged `claude -n orchestrator` or `-n root` that wmux runs, else `orchestrator`. The address is
part of the rules hash, so when it changes every running worker is told the new one at its next prompt.

Moving the running root (a store session named `root`, launched by a hot-reload build) to the new name:

1. Install this build (`target/release/headwork.exe install`). Migration 0009 runs at the first store open. Nothing
   changes for the running sessions: the root stays `root`, the rules keep naming `root`, and `headwork doctor` shows
   check `orchestrator` as ok.
2. When the root is idle, end it and start it again under the new name from `S:/Code`: `headwork orchestrator`. Until the config task adds `~/.claude/agents/orchestrator.md`
   it runs the `root` agent, and with that file the `orchestrator` agent, with no change here. Its earlier
   conversation does not come along; give it a recap first or let it read `HANDOFF.md`.
3. From then on the rules name `orchestrator`; every running worker gets them at its next prompt. A worker started
   with this build (plugin `hooks.json` with `SendMessage` in the `PreToolUse` matcher) that still writes to `root`
   is sent on to `orchestrator` by its hook. A worker started before this build has no such hook: a `SendMessage` to
   `root` it sends before its next prompt fails, and it reaches `orchestrator` after that prompt. Restart the root when
   few workers run, or tell those workers the new name.

**The shadow week** runs from 2026-11-14 to 2026-11-21. Managed sessions (workers spawned through the wrappers, and
the orchestrator once it starts with `headwork orchestrator`) log every would-deny in the store. On 2026-11-21 read
`headwork shadow-report`; step 2 (`[hooks] enforce = true`, tick scheduled) waits for the user to review it. Do not
turn enforcement on before that.

`headwork shadow-report --since <when>` reads only events at or after `<when>` (an RFC 3339 time, a date `YYYY-MM-DD`
as midnight UTC, or a span back from now such as `24h`, `7d`); text and `--json` both carry the window. Each rule's
mode (`Log` or `Enforce`) is a constant in code, `RuleId::mode`, listed in `docs/headwork-guard-rules.md`; the retired
`[hooks] enforce_rules` and `enforce` still win where set, and the config warning lists them as droppable
(unknown ids are a config error; the tick's closing and removing still wait for `enforce`; settling a review an older build left in `asking` does not,
since it is policy, not a deny, `docs/review-flows.md` section 16);
`doctor` and `shadow-report` show the rules that block. A worker that started background work (a background
`Bash`, `Monitor`, `Agent` or `Workflow`) since its last prompt may stop: it waits for the notification.

## The MCP probe

A worker, lead, part or reviewer session whose plugin cannot start `headwork mcp` runs without the headwork tools and idles
(reviews 103 and 104). The `SessionStart` hook of a task's session (never the orchestrator's) therefore starts the command
the plugin's `.mcp.json` runs, `$HEADWORK_EXE` else `headwork`, with `mcp`, on the hook's own environment, sends
`initialize`, `notifications/initialized` and `tools/list`, waits for the answer and ends the child
(`ops/mcp_probe.rs`): its stdin is closed first so the relay closes its inner server, it gets about a second to exit, then it
is killed. The whole probe has 8 seconds (`BUDGET`), its retry and the ending of its children included, well inside the
15 seconds the plugin gives the hook: the first try gets the budget less a second, and only a try that failed fast (within
half the budget: a start failure, an early exit, no tools) is tried once more with what is left. A timeout is not retried.
Reachable means at least one tool came back. Only a `SessionStart` whose `source` is `startup`, `resume` or absent is
probed: `compact` and `clear` keep the process and its MCP connection. A store failure while recording is noted (`note`
event) and never fails the hook.

- The result is an `mcp-probe` event on the task and session, `{ "ok": bool, "tools": n, "error": "..." }`, and one section
  of the injected context: "headwork MCP server: reachable (N tools)." or, when not, the error, a warning that the headwork
  tools will be missing, the order to `SendMessage` the lead (for a part) and `orchestrator` one line, "<task>: the headwork
  MCP server is unreachable at start (<error>)", and then end its turn.
- The switch is `mcp_probe` (default true); `mcp_probe_command` names the program instead of `$HEADWORK_EXE`.
  The test harnesses of the hook and epic tests set `mcp_probe = false` so no test starts a real `headwork`.
- The hidden CLI fallback `headwork mcp-missing` is for a session whose headwork tools are missing at any time: it reads
  `HEADWORK_SESSION`, as the hooks and the MCP server do, and logs the same `mcp-probe` event with `ok` false and the error
  "reported missing by the session". The injected text and the reviewer part's brief name it, both with the program's
  full path (`ops/mcp_probe.rs` `missing_instruction`).
- `headwork report --status S --summary T [--link U]... [--pr U]` and `headwork recap --write <text|->` are the CLI
  fallback of the `report` and `recap` tools: they run the same code as the MCP server for the session `HEADWORK_SESSION`
  names (role from the store, own task only), and the unreachable-server section lists them (`done` has no CLI form, `docs/decisions/2026-12-07-cli-fallback-report-recap.md`).
  The Bash guard needs no row for them: neither word is an admin command.
- For a reviewer part a failed `mcp-probe` makes the tick respawn the part once and fail the review the second time
  (`docs/review-flows.md`, section 15.1).

## Retired config keys

`RETIRED_KEYS` in `crates/core/src/config.rs` lists every config key that is no longer read (`project.*.heavy_slots`,
`project.*.heavy_gate`, the session caps `machine.max_workers`, `machine.max_children`, `machine.idle_overflow`,
`project.*.max_workers`, `project.*.max_children` and `leads.max_parts`, `machine.notify_ntfy`, `backlog.file`, `backlog.leave_pointer`, `hooks.orchestrator_repos`, `reviews.unsettled_timeout_min`
and `reviews.unsettled_fallback`) or has a new spelling (`hooks.root_writable`, the `[todo]` section), each with the date it
was retired. `Config::parse` strips them from the merged table before
checking it, so a config that still holds one keeps loading; a
renamed key moves its value to the new key unless that is set. A list entry stays for one release window, then goes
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

**How the home is told.** `Home::at` takes `HEADWORK_HOME` (or a command's `--home`) as written and as it resolves through
symbolic links. Either one being a sandbox path makes a sandbox, and the home is then the resolved path; a path written as
a sandbox that resolves to a folder that is not one (`target/headwork-dev/evil -> ~/.headwork`) is refused for every
command. Over a sandbox Claude Code's state file and the user's Claude folder are `<home>/.claude.json` and
`<home>/claude`, and the config is confined (`Home::confine`): a project whose main checkout lies outside the home is
refused, and the notes folder exports write to (`[hooks] brief_writable`), the gate slots and the store
copies are `<home>/notes`, `<home>/gates` and `<home>/backups`, whatever the config says; no push
outbox is read.

**What runs there.** `main.rs` asks `sandboxed::outside` before any command runs, a match with no catch-all over every
command and subcommand, so a new one has to be placed. Allowed, because they stay inside the store:

| Command | Over a sandbox |
|---|---|
| `board`, `status`, `graph` | do not reconcile lost sessions (that reads the process table by the store's pids) |
| `log`, `digest`, `recap`, `shadow-report`, `review show`, `flow check`, `config show`, `config reference` | as usual |
| `jobs` | lists; does not refresh the jobs' liveness by their pids |
| `review reopen` | as usual; a reopen tells the lead through the fake host |
| `usage` | reports what is stored; reads no transcripts (`--backfill` is refused) |
| `restore` | lists the copies only |
| `rule test` | decides with no git facts (`OfflineGit`: no branch, remotes or checks) |
| `backlog` list, show, output list/add/backfill, add, depend, undepend, relate, done, later, cancel, block, refine, reopen, edit, import, export | as usual; a cancel of an item a live task works on is refused (it closes the task) |
| `dash --port P` | serves the sandbox store; its writes that act outside the store (analyze, start, unblock, retry, cancel task, and every task and machine action of `docs/dashboard.md` section 8c: answer, close, force-close, drop, clean, reap, park, resume) are refused; it does not restart itself for a new build |
| `tick`, `tick --json` | reconciles the sandbox store on fakes, with the stages that reach outside it left out (below); `--install` and `--uninstall` are refused |
| `mcp --serve` | serves the MCP tools over the sandbox store, on the fake hosts; the caller's role comes from `HEADWORK_SESSION` (below) |
| `dev` | as everywhere |

Refused, with an error naming the command and saying it acts outside the store: `spawn`, `queue`, `close`, `answer`,
`import`, `tick --install` and `tick --uninstall` (each by its own name), `park`, `restart`, `resume`, `retitle`, `finish`, `self-exit`, `exited`, `launch`,
`orchestrator`, `hook`, `mcp` without `--serve` (the relay), `mcp-missing`, `install`, `update`, `migrate`, `gate`, `wait`, `release-notes`, `doctor`,
`clean`, `reap`, `leftovers`, `job forget`, `config check` (it loads the project overlays), `restore <copy>`, `usage --backfill`, `backlog start`, `unblock`, `analyze`, `retry` and
`integrate` (they spawn, or ask git in a project's checkout), `backlog import --file` and `export --file`, and `dash` on
the default port, with `--open` or with `--takeover`.

**What the sandbox fakes.** `host_for` returns the fake terminal host and `git_host` the fake git host
(`headwork_adapters::git::FakeGit`, no pull requests), so no pane is touched and nothing asks GitHub. The actor is the
user: `Identity::resolve` and `Identity::at` skip `HEADWORK_SESSION`, since the store's sessions are made up, so a session
row naming itself orchestrator grants nothing. As a second line, starting queued tasks, spawning and closing refuse over a
sandbox (`ops/sandbox.rs` `refuse_outside`), for any path to them the allowlist missed.

**The MCP server over a sandbox** (`docs/decisions/2026-12-06-sandbox-mcp.md`). `headwork mcp --serve` runs there so the
tools can be tried live. It is the one exception to "the actor is the user": the server takes the caller's role from
`HEADWORK_SESSION`, looked up in the sandbox store (`Identity::resolve_serving`), so a seeded worker (`demo-login`),
orchestrator (`demo-orchestrator`) or analyzer session can try `report`, `done`, `plan_*` and `analysis_*`. `HEADWORK_ROLE`
is never read, and no session, or one the store does not know, sees no tools. Every other command keeps the user as the
actor. The tools sort into three classes (`SANDBOX_REFUSED_TOOLS`, `SANDBOX_HOST_TOOLS` and the store tools), kept apart by
a test that walks the tool table, so a new tool has to be placed:

- Store tools run as usual: `board`, `status`, `usage`, `inbox`, `item_*` but `item_unblock`, `backlog_*` but the refused
  ones, `plan_*`, `analysis_*`, `rules`, `rule_add`, `rule_retire`, `report`, `done`, `recap`, and `job_status`,
  which does not refresh liveness by pid.
- Host tools reach the fake terminal host, which runs nothing: `helper_tab`.
- Refused with the sandbox message before they run, whatever the role: `spawn`, `part_spawn`, `part_drop`, `queue`, `close`,
  `drop`, `answer`, `clean`, `reap`, `update`, `migrate_list`, `migrate_mark`, `park`, `resume`,
  `job_register`, `job_start`, `job_stop`, `job_forget`, `worktree_add`, `backlog_start`, `backlog_analyze`,
  `backlog_unblock`, `backlog_retry`, `backlog_integrate`, `item_unblock` and every `review_*` tool (they run `git worktree` in the project's checkout, which a sandbox's project folder resolves to the enclosing repository). `done` runs its checks and then stops at the
  close it would start, which refuses, as does the done check's command.
- `git_host` gives the server `FakeGit`, so nothing asks GitHub.

**The tick over a sandbox** (`docs/decisions/2026-12-06-sandbox-tick.md`). `headwork tick` runs there so the reconciliation
can be tried on a throwaway store. `tick_command` picks the fakes `tests/tick.rs` uses: `git_host` (`FakeGit`, no pull
requests), `FakeSlots` (no process of a session's tree), `FakeBranchDiff`, `NoUpdates` (the update poll runs and is recorded,
and no program starts) and `RoomyDisks` (every volume has room, nothing is asked of the machine's disks). The process table
is the one seam in the library, and it is chosen by the home's path, never by a flag: `ops/session_procs.rs` `table(home)`
gives `SystemProcesses` for an ordinary home and `NoProcesses` over a sandbox, where every recorded pid is gone and nothing
is ever signalled, so a seeded pid that names a real process is never ended. Every check and kill of a session's processes
(`runs`, `any_runs`, `end`, `end_all`, and with them `lost_sessions`, `closing`, `merged_grace`, the exit ladder, `park` and
`close`) goes through it, so over a sandbox `lost_sessions` marks a seeded session with a pid lost, and `closing` runs on the
store. Left out over a sandbox, because they read or act outside the store: worktree removal and the worktree commands
(`remove_worktree` leaves a worktree as present, `settle_worktree` decides nothing, and `Env::worktrees` refuses every
other git call in a project's checkout, so a review that needs git reports an error), the `gates` stage (`$HEADWORK_GATE_DIR`
can point it at the machine's slots), the `usage` ingest of transcripts, the `config` and `migrations` stages (the synced
repository and the migration repositories), the `reap` stage (it reads and ends machine processes), the `dash` stage (it
starts a server), `queue` and `auto_resumes` (they start sessions). The stages that write files
(`store_backup`, `push_outbox`, the notices) resolve inside the home through `Home::confine`.
